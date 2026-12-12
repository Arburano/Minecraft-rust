//! The developer launcher window (ADR-0022): Check for updates, Download and
//! build, Play; since T1-65 also Run tests and Push reports, with every
//! action logged. See `launcher` (the library) for what each step does.
//!
//! Command line (for scripts and CI; the window is the default):
//!
//! ```text
//! launcher [--repo <dir>] [--branch <name>] [--check | --update | --play | --test | --push]
//! ```
//!
//! `--check` exits with 0 when nothing is due and 10 when an update or a build
//! is; `--update` pulls, builds and installs; `--play` starts the game;
//! `--test` runs the workspace tests and files a report (pushed when
//! automatic pushing is on); `--push` pushes the saved reports and logs.

// Release builds on Windows open no console behind the window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use launcher::logbook::{Kind, Logbook};
use launcher::reports::{self, Report};
use launcher::testrun::{self, TestRun};
use launcher::{Config, Game, Status};

const REPO_URL: &str = "https://github.com/arburano/Minecraft-rust.git";
const MAX_LOG: usize = 5_000;
/// Lines of a failed build or a crashed game in the report's summary (the
/// whole log is attached next to it, up to [`MAX_ATTACHED`]).
const TAIL_LINES: usize = 300;
const MAX_ATTACHED: usize = 4 << 20;
/// Action logs (one per day) and game logs (one per run) kept on disk.
const KEEP_LOGS: usize = 10;

enum Msg {
    Log(String),
    /// A line for the action log as well as the window.
    Act(Kind, String),
    Checked(launcher::Result<Status>),
    Built(launcher::Result<PathBuf>, bool),
    Cloned(launcher::Result<()>),
    Tested(launcher::Result<TestRun>),
    Done,
}

struct App {
    cfg: Config,
    book: Logbook,
    gpus: Vec<String>,
    repo_text: String,
    branch_text: String,
    machine_text: String,
    status: Option<Status>,
    error: Option<String>,
    missing: Vec<String>,
    log: Vec<String>,
    busy: Option<&'static str>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    game: Option<Game>,
    last_tests: Option<String>,
    /// The scenario the "Benchmark" button runs (T1-66).
    scenario: String,
}

impl App {
    fn new(cfg: Config, gpus: Vec<String>) -> Self {
        let (tx, rx) = channel();
        let book = Logbook::new(&cfg.home);
        book.prune(KEEP_LOGS);
        book.line(Kind::Info, "launcher opened");
        let mut app = Self {
            repo_text: cfg.repo.display().to_string(),
            branch_text: cfg.branch.clone(),
            machine_text: cfg.machine.clone(),
            book,
            gpus,
            cfg,
            status: None,
            error: None,
            missing: launcher::missing_tools(),
            log: Vec::new(),
            busy: None,
            tx,
            rx,
            game: None,
            last_tests: None,
            scenario: "fly-default".to_owned(),
        };
        for m in app.missing.clone() {
            app.act(Kind::Error, m);
        }
        if app.missing.is_empty() && app.cfg.repo.join(".git").exists() {
            app.check();
        }
        app
    }

    fn spawn(&mut self, what: &'static str, job: impl FnOnce(&Sender<Msg>) + Send + 'static) {
        self.busy = Some(what);
        self.error = None;
        self.book.line(Kind::Action, what);
        let tx = self.tx.clone();
        std::thread::spawn(move || job(&tx));
    }

    fn check(&mut self) {
        let cfg = self.cfg.clone();
        self.push(format!("Checking origin/{} ...", cfg.branch));
        self.spawn("Checking for updates", move |tx| {
            let _ = tx.send(Msg::Checked(launcher::check(&cfg)));
        });
    }

    fn download_and_build(&mut self) {
        let Some(status) = self.status.clone() else {
            return;
        };
        let cfg = self.cfg.clone();
        let gpus = self.gpus.clone();
        self.spawn("Downloading and building", move |tx| {
            let mut output = String::new();
            let mut log = |l: String| {
                output.push_str(&l);
                output.push('\n');
                let _ = tx.send(Msg::Log(l));
            };
            let r = launcher::update_and_build(&cfg, &status, &mut log);
            // The whole output of every build, next to the action log.
            let file_name = format!(
                "build-{}.log",
                launcher::logbook::stamp(launcher::logbook::now())
            );
            let saved = launcher::logbook::logs_dir(&cfg.home).join(file_name);
            if std::fs::write(&saved, &output).is_ok() {
                let _ = tx.send(Msg::Act(
                    Kind::Info,
                    format!("build output saved: {}", saved.display()),
                ));
            }
            let changed =
                r.is_ok() && launcher::launcher_changed(&cfg, &status.local, &status.remote);
            if let Err(e) = &r {
                file(tx, &cfg, build_failure(&cfg, &gpus, &e.0, &output));
            }
            let _ = tx.send(Msg::Built(r, changed));
        });
    }

    fn clone_repo(&mut self) {
        let cfg = self.cfg.clone();
        self.spawn("Cloning", move |tx| {
            let mut log = |l: String| {
                let _ = tx.send(Msg::Log(l));
            };
            let r = launcher::clone_if_missing(&cfg, REPO_URL, &mut log);
            let _ = tx.send(Msg::Cloned(r));
        });
    }

    fn run_tests(&mut self) {
        let cfg = self.cfg.clone();
        let gpus = self.gpus.clone();
        self.push("Running the tests (the first run builds them: several minutes)...".to_owned());
        self.spawn("Running tests", move |tx| {
            let mut log = |l: String| {
                let _ = tx.send(Msg::Log(l));
            };
            match testrun::run(&cfg, &mut log) {
                Ok((run, raw)) => {
                    file(tx, &cfg, test_report(&cfg, &gpus, &run, &raw));
                    let _ = tx.send(Msg::Tested(Ok(run)));
                }
                Err(e) => {
                    let _ = tx.send(Msg::Tested(Err(e)));
                }
            }
        });
    }

    fn push_reports(&mut self) {
        let cfg = self.cfg.clone();
        self.spawn("Pushing reports", move |tx| {
            let mut log = |l: String| {
                let _ = tx.send(Msg::Log(l));
            };
            let r = reports::push_all(&cfg, &mut log);
            let _ = tx.send(match r {
                Ok(m) => Msg::Act(Kind::Ok, m),
                Err(e) => Msg::Act(Kind::Error, format!("push failed: {e}")),
            });
            let _ = tx.send(Msg::Done);
        });
    }

    fn play(&mut self) {
        self.book.line(Kind::Action, "play");
        match launcher::play(&self.cfg) {
            Ok(game) => {
                self.push("The game is starting.".to_owned());
                self.game = Some(game);
            }
            Err(e) => self.fail(e.0),
        }
    }

    /// Runs the chosen test scenario in the installed game (T1-66); its
    /// folder is filed as a `bench` report when the game exits.
    fn benchmark(&mut self) {
        let name = self.scenario.clone();
        self.book.line(Kind::Action, &format!("benchmark {name}"));
        match launcher::play_scenario(&self.cfg, &name) {
            Ok(game) => {
                self.push(format!(
                    "Benchmark {name} is running: do not touch the game window; Esc stops it and keeps what was recorded."
                ));
                self.game = Some(game);
            }
            Err(e) => self.fail(e.0),
        }
    }

    fn apply_settings(&mut self) {
        self.cfg.repo = PathBuf::from(self.repo_text.trim());
        self.cfg.branch = self.branch_text.trim().to_owned();
        self.cfg.machine = reports::sanitize(&self.machine_text);
        self.machine_text = self.cfg.machine.clone();
        self.save();
        self.status = None;
        if self.cfg.repo.join(".git").exists() {
            self.check();
        }
    }

    fn save(&mut self) {
        match self.cfg.save() {
            Ok(()) => self.book.line(
                Kind::Info,
                &format!(
                    "settings saved: branch {}, machine {}, automatic push {}",
                    self.cfg.branch, self.cfg.machine, self.cfg.auto_push
                ),
            ),
            Err(e) => self.fail(e.0),
        }
    }

    fn push(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > MAX_LOG {
            self.log.drain(..self.log.len() - MAX_LOG);
        }
    }

    /// A line for the window and the action log.
    fn act(&mut self, kind: Kind, line: String) {
        self.book.line(kind, &line);
        let shown = if kind == Kind::Error {
            format!("Error: {line}")
        } else {
            line
        };
        self.push(shown);
    }

    fn fail(&mut self, e: String) {
        self.act(Kind::Error, e.clone());
        self.error = Some(e);
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Log(l) => self.push(l),
                Msg::Act(k, l) => self.act(k, l),
                Msg::Done => self.busy = None,
                Msg::Checked(r) => {
                    self.busy = None;
                    match r {
                        Ok(s) => {
                            self.act(Kind::Ok, summary(&s));
                            self.status = Some(s);
                        }
                        Err(e) => self.fail(e.0),
                    }
                }
                Msg::Built(r, launcher_changed) => {
                    self.busy = None;
                    match r {
                        Ok(dir) => {
                            self.act(
                                Kind::Ok,
                                format!(
                                    "built and installed {}: press Play",
                                    dir.file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default()
                                ),
                            );
                            if launcher_changed {
                                self.act(
                                    Kind::Info,
                                    "The launcher itself changed: reinstall it with \
                                     `cargo install --path crates/launcher` when it is closed."
                                        .to_owned(),
                                );
                            }
                            self.check();
                        }
                        Err(e) => self.fail(format!("build failed: {e}")),
                    }
                }
                Msg::Cloned(r) => {
                    self.busy = None;
                    match r {
                        Ok(()) => self.check(),
                        Err(e) => self.fail(e.0),
                    }
                }
                Msg::Tested(r) => {
                    self.busy = None;
                    match r {
                        Ok(run) => {
                            let kind = if run.ok && run.failed == 0 {
                                Kind::Ok
                            } else {
                                Kind::Error
                            };
                            self.last_tests = Some(run.headline());
                            self.act(kind, format!("tests: {}", run.headline()));
                        }
                        Err(e) => self.fail(format!("tests could not run: {e}")),
                    }
                }
            }
        }
        let exited = self
            .game
            .as_mut()
            .and_then(|g| g.child.try_wait().ok().flatten());
        if let Some(code) = exited
            && let Some(game) = self.game.take()
        {
            if let Some(name) = game.scenario.clone() {
                // A benchmark leaves its folder even when it was stopped or
                // given up; a crash also gets its own report below.
                let run = launcher::latest_bench_run(&launcher::data_dir(), &name, game.started);
                match run {
                    Some(run) => {
                        self.act(
                            Kind::Info,
                            format!("benchmark {name} finished: {}", run.display()),
                        );
                        let cfg = self.cfg.clone();
                        self.spawn("Reporting the benchmark", move |tx| {
                            match reports::bench_report(&run, &name) {
                                Ok(r) => file(tx, &cfg, r),
                                Err(e) => {
                                    let _ = tx.send(Msg::Act(Kind::Error, format!("report: {e}")));
                                }
                            }
                            let _ = tx.send(Msg::Done);
                        });
                    }
                    None => self.act(
                        Kind::Error,
                        format!("benchmark {name} left no run folder (see the game log)"),
                    ),
                }
            }
            if code.success() {
                self.act(Kind::Info, "the game exited normally".to_owned());
            } else if self.busy.is_some() {
                // The benchmark report is being filed; the log says the code.
                self.act(
                    Kind::Error,
                    format!(
                        "the game crashed or failed ({code}); log {}",
                        game.log.display()
                    ),
                );
            } else {
                self.act(Kind::Error, format!("the game crashed or failed ({code})"));
                let (cfg, gpus) = (self.cfg.clone(), self.gpus.clone());
                let text = format!("{code}");
                self.spawn("Reporting the crash", move |tx| {
                    file(tx, &cfg, crash_report(&cfg, &gpus, &text, &game.log));
                    let _ = tx.send(Msg::Done);
                });
            }
        }
    }
}

/// Files a report from a worker thread and says what happened.
fn file(tx: &Sender<Msg>, cfg: &Config, report: Report) {
    let mut log = |l: String| {
        let _ = tx.send(Msg::Log(l));
    };
    let _ = tx.send(
        match reports::submit(cfg, &report, cfg.auto_push, &mut log) {
            Ok(m) => Msg::Act(Kind::Ok, m),
            Err(e) => Msg::Act(Kind::Error, format!("report: {e}")),
        },
    );
}

fn attach(text: &str) -> String {
    if text.len() <= MAX_ATTACHED {
        return text.to_owned();
    }
    let mut cut = text.len() - MAX_ATTACHED;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    format!("[first {cut} bytes cut]\n{}", &text[cut..])
}

fn test_report(cfg: &Config, gpus: &[String], run: &TestRun, raw: &str) -> Report {
    Report {
        kind: "tests".to_owned(),
        binaries: Vec::new(),
        headline: run.headline(),
        files: vec![
            (
                "report.md".to_owned(),
                format!(
                    "{}\n{}",
                    reports::header(cfg, "Test run", gpus),
                    run.markdown()
                ),
            ),
            ("cargo-test.log".to_owned(), attach(raw)),
        ],
    }
}

fn build_failure(cfg: &Config, gpus: &[String], error: &str, output: &str) -> Report {
    Report {
        kind: "build-failed".to_owned(),
        binaries: Vec::new(),
        headline: error.to_owned(),
        files: vec![
            (
                "report.md".to_owned(),
                format!(
                    "{}\n**Error:** {error}\n\n## Last {TAIL_LINES} lines\n\n```text\n{}\n```\n\nThe whole output is in `build.log`.\n",
                    reports::header(cfg, "Build failed", gpus),
                    reports::tail(output, TAIL_LINES)
                ),
            ),
            ("build.log".to_owned(), attach(output)),
        ],
    }
}

fn crash_report(cfg: &Config, gpus: &[String], code: &str, log: &std::path::Path) -> Report {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    Report {
        kind: "crash".to_owned(),
        binaries: Vec::new(),
        headline: format!("the game exited with {code}"),
        files: vec![
            (
                "report.md".to_owned(),
                format!(
                    "{}\n**Exit:** {code}\n\n## Last {TAIL_LINES} lines of the game's output\n\n```text\n{}\n```\n\nThe whole output is in `game.log`.\n",
                    reports::header(cfg, "Game crash", gpus),
                    reports::tail(&text, TAIL_LINES)
                ),
            ),
            ("game.log".to_owned(), attach(&text)),
        ],
    }
}

/// A large button: these are the whole launcher.
fn big(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).size(16.0)).min_size(egui::vec2(120.0, 32.0))
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn summary(s: &Status) -> String {
    if s.behind > 0 {
        format!("{} update(s) available on origin.", s.behind)
    } else if s.needs_build() {
        format!("No new commits, but {} is not built yet.", short(&s.local))
    } else {
        format!("Up to date ({}).", short(&s.local))
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        if self.busy.is_some() || self.game.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        let idle = self.busy.is_none();
        egui::Panel::top("settings").show(ui, |ui| {
            ui.add_space(6.0);
            ui.heading("Voxel engine — developer launcher");
            egui::Grid::new("paths").num_columns(2).show(ui, |ui| {
                ui.label("Repository folder");
                ui.add(egui::TextEdit::singleline(&mut self.repo_text).desired_width(420.0));
                ui.end_row();
                ui.label("Branch");
                ui.add(egui::TextEdit::singleline(&mut self.branch_text).desired_width(160.0));
                ui.end_row();
                ui.label("Machine name in reports");
                ui.add(egui::TextEdit::singleline(&mut self.machine_text).desired_width(160.0));
                ui.end_row();
            });
            ui.horizontal(|ui| {
                if ui
                    .checkbox(
                        &mut self.cfg.auto_push,
                        "Push reports automatically (tests, failed builds, crashes)",
                    )
                    .changed()
                {
                    self.save();
                }
            });
            let changed = self.repo_text.trim() != self.cfg.repo.display().to_string()
                || self.branch_text.trim() != self.cfg.branch
                || self.machine_text.trim() != self.cfg.machine;
            if changed && ui.add_enabled(idle, egui::Button::new("Save")).clicked() {
                self.apply_settings();
            }
            for m in &self.missing {
                ui.colored_label(egui::Color32::LIGHT_RED, m);
            }
            ui.add_space(6.0);
        });
        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(6.0);
            let has_repo = self.cfg.repo.join(".git").exists();
            let tools = self.missing.is_empty();
            ui.horizontal(|ui| {
                if !has_repo {
                    if ui
                        .add_enabled(idle && tools, big("Clone the repository"))
                        .clicked()
                    {
                        self.clone_repo();
                    }
                } else if ui
                    .add_enabled(idle && tools, big("Check for updates"))
                    .clicked()
                {
                    self.check();
                }
                let due = self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.can_update() || (s.behind == 0 && s.needs_build()));
                let label = match &self.status {
                    Some(s) if s.behind == 0 => "Build",
                    _ => "Download and build",
                };
                if ui.add_enabled(idle && tools && due, big(label)).clicked() {
                    self.download_and_build();
                }
                let can_play = launcher::installed(&self.cfg).is_some() && self.game.is_none();
                if ui.add_enabled(can_play, big("Play")).clicked() {
                    self.play();
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(idle && tools && has_repo, egui::Button::new("Run tests"))
                    .clicked()
                {
                    self.run_tests();
                }
                if ui
                    .add_enabled(idle && has_repo, egui::Button::new("Push reports and logs"))
                    .clicked()
                {
                    self.push_reports();
                }
                let can_bench = launcher::installed(&self.cfg).is_some() && self.game.is_none() && idle;
                ui.add_enabled_ui(can_bench, |ui| {
                    egui::ComboBox::from_id_salt("scenario")
                        .selected_text(self.scenario.clone())
                        .show_ui(ui, |ui| {
                            for name in launcher::scenarios(&self.cfg) {
                                ui.selectable_value(&mut self.scenario, name.clone(), name);
                            }
                        });
                    if ui
                        .button("Benchmark")
                        .on_hover_text("Runs the scenario in the installed game (it flies by itself and exits), then files the run's report, chart and screenshots")
                        .clicked()
                    {
                        self.benchmark();
                    }
                });
                if let Some(what) = self.busy {
                    ui.spinner();
                    ui.label(what);
                } else if self.game.is_some() {
                    ui.label("The game is running.");
                } else if let Some(t) = &self.last_tests {
                    ui.label(format!("Last tests: {t}"));
                }
            });
            ui.add_space(6.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(s) = &self.status {
                ui.label(egui::RichText::new(summary(s)).strong());
                ui.label(format!(
                    "Local {}  ·  origin {}  ·  installed {}",
                    short(&s.local),
                    short(&s.remote),
                    s.installed.as_deref().map_or("none", short)
                ));
                if s.ahead > 0 {
                    ui.colored_label(
                        egui::Color32::YELLOW,
                        format!(
                            "{} local commit(s) are not on origin: updating is off.",
                            s.ahead
                        ),
                    );
                }
                if !s.local_edits.is_empty() && s.behind > 0 {
                    ui.colored_label(
                        egui::Color32::YELLOW,
                        format!("Local edits block the update: {}", s.local_edits.join(", ")),
                    );
                }
                if !s.new_commits.is_empty() {
                    ui.separator();
                    ui.label("New commits:");
                    egui::ScrollArea::vertical()
                        .id_salt("commits")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            for c in &s.new_commits {
                                ui.monospace(format!("{}  {}", c.id, c.subject));
                            }
                        });
                }
            } else if let Some(e) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, e);
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("log")
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for l in &self.log {
                        ui.monospace(l);
                    }
                });
        });
    }
}

struct Args {
    repo: Option<PathBuf>,
    branch: Option<String>,
    mode: Option<String>,
}

const USAGE: &str = "usage: launcher [--repo <dir>] [--branch <name>] [--check | --update | --play | --test | --push]";

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        repo: None,
        branch: None,
        mode: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--repo" => a.repo = it.next().map(PathBuf::from),
            "--branch" => a.branch = it.next(),
            "--check" | "--update" | "--play" | "--test" | "--push" => a.mode = Some(arg),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(a)
}

/// Runs a future to completion on this thread (for wgpu's adapter list in
/// command-line mode; no async runtime needed).
fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

fn describe(info: &eframe::wgpu::AdapterInfo) -> String {
    format!(
        "{} ({:?}, {:?}, driver {} {})",
        info.name, info.device_type, info.backend, info.driver, info.driver_info
    )
    .replace(" )", ")")
}

/// Every GPU wgpu sees (command-line mode).
fn list_gpus() -> Vec<String> {
    let instance = eframe::wgpu::Instance::default();
    let mut v: Vec<String> = block_on(instance.enumerate_adapters(eframe::wgpu::Backends::all()))
        .iter()
        .map(|a| describe(&a.get_info()))
        .collect();
    v.dedup();
    v
}

fn cli(cfg: &Config, mode: &str) -> ExitCode {
    let book = Logbook::new(&cfg.home);
    book.line(Kind::Action, &format!("command line {mode}"));
    let mut log = |l: String| println!("{l}");
    let result = match mode {
        "--play" => launcher::play(cfg).map(|g| {
            println!("The game's output goes to {}", g.log.display());
            ExitCode::SUCCESS
        }),
        "--push" => reports::push_all(cfg, &mut log).map(|m| {
            println!("{m}");
            ExitCode::SUCCESS
        }),
        "--test" => testrun::run(cfg, &mut log).and_then(|(run, raw)| {
            println!("{}", run.headline());
            book.line(
                if run.failed == 0 && run.ok {
                    Kind::Ok
                } else {
                    Kind::Error
                },
                &format!("tests: {}", run.headline()),
            );
            let report = test_report(cfg, &list_gpus(), &run, &raw);
            let m = reports::submit(cfg, &report, cfg.auto_push, &mut log)?;
            println!("{m}");
            Ok(ExitCode::from(if run.ok && run.failed == 0 {
                0
            } else {
                1
            }))
        }),
        _ => launcher::check(cfg).and_then(|s| {
            println!("{}", summary(&s));
            for c in &s.new_commits {
                println!("  {}  {}", c.id, c.subject);
            }
            let due = s.behind > 0 || s.needs_build();
            if mode == "--check" {
                return Ok(ExitCode::from(if due { 10 } else { 0 }));
            }
            if due {
                let mut output = String::new();
                let r = launcher::update_and_build(cfg, &s, &mut |l| {
                    output.push_str(&l);
                    output.push('\n');
                    println!("{l}");
                });
                if let Err(e) = &r {
                    let report = build_failure(cfg, &list_gpus(), &e.0, &output);
                    match reports::submit(cfg, &report, cfg.auto_push, &mut log) {
                        Ok(m) => println!("{m}"),
                        Err(e) => eprintln!("report: {e}"),
                    }
                }
                r?;
            }
            Ok(ExitCode::SUCCESS)
        }),
    };
    result.unwrap_or_else(|e| {
        book.line(Kind::Error, &e.0);
        eprintln!("error: {e}");
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let home = launcher::data_dir().join("launcher");
    let mut cfg = Config::load_or_default(&home);
    if let Some(r) = args.repo {
        cfg.repo = r;
    }
    if let Some(b) = args.branch {
        cfg.branch = b;
    }
    if let Some(mode) = args.mode {
        return cli(&cfg, &mode);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Voxel engine launcher")
            .with_inner_size([780.0, 580.0]),
        ..Default::default()
    };
    match eframe::run_native(
        "voxel-engine-launcher",
        options,
        Box::new(|cc| {
            let gpus = cc
                .wgpu_render_state
                .as_ref()
                .map(|r| vec![describe(&r.adapter.get_info())])
                .unwrap_or_default();
            Ok(Box::new(App::new(cfg, gpus)))
        }),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot open the window: {e}");
            ExitCode::FAILURE
        }
    }
}
