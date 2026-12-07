//! The developer launcher window (ADR-0022): Check for updates, Download and
//! build, Play. See `launcher` (the library) for what each step does.
//!
//! Command line (for scripts and CI; the window is the default):
//!
//! ```text
//! launcher [--repo <dir>] [--branch <name>] [--check | --update | --play]
//! ```
//!
//! `--check` exits with 0 when nothing is due and 10 when an update or a build
//! is; `--update` pulls, builds and installs; `--play` starts the game.

// Release builds on Windows open no console behind the window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::{Child, ExitCode};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use launcher::{Config, Status};

const REPO_URL: &str = "https://github.com/arburano/Minecraft-rust.git";
const MAX_LOG: usize = 5_000;

enum Msg {
    Log(String),
    Checked(launcher::Result<Status>),
    Built(launcher::Result<PathBuf>, bool),
    Cloned(launcher::Result<()>),
}

struct App {
    cfg: Config,
    repo_text: String,
    branch_text: String,
    status: Option<Status>,
    error: Option<String>,
    missing: Vec<String>,
    log: Vec<String>,
    busy: Option<&'static str>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    game: Option<Child>,
}

impl App {
    fn new(cfg: Config) -> Self {
        let (tx, rx) = channel();
        let mut app = Self {
            repo_text: cfg.repo.display().to_string(),
            branch_text: cfg.branch.clone(),
            cfg,
            status: None,
            error: None,
            missing: launcher::missing_tools(),
            log: Vec::new(),
            busy: None,
            tx,
            rx,
            game: None,
        };
        if app.missing.is_empty() && app.cfg.repo.join(".git").exists() {
            app.check();
        }
        app
    }

    fn spawn(&mut self, what: &'static str, job: impl FnOnce(&Sender<Msg>) + Send + 'static) {
        self.busy = Some(what);
        self.error = None;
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
        self.spawn("Downloading and building", move |tx| {
            let mut log = |l: String| {
                let _ = tx.send(Msg::Log(l));
            };
            let r = launcher::update_and_build(&cfg, &status, &mut log);
            let changed =
                r.is_ok() && launcher::launcher_changed(&cfg, &status.local, &status.remote);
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

    fn play(&mut self) {
        match launcher::play(&self.cfg) {
            Ok(child) => {
                self.push("The game is starting.".to_owned());
                self.game = Some(child);
            }
            Err(e) => self.fail(e.0),
        }
    }

    fn apply_settings(&mut self) {
        self.cfg.repo = PathBuf::from(self.repo_text.trim());
        self.cfg.branch = self.branch_text.trim().to_owned();
        if let Err(e) = self.cfg.save() {
            self.fail(e.0);
        }
        self.status = None;
        if self.cfg.repo.join(".git").exists() {
            self.check();
        }
    }

    fn push(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > MAX_LOG {
            self.log.drain(..self.log.len() - MAX_LOG);
        }
    }

    fn fail(&mut self, e: String) {
        self.push(format!("Error: {e}"));
        self.error = Some(e);
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Log(l) => self.push(l),
                Msg::Checked(r) => {
                    self.busy = None;
                    match r {
                        Ok(s) => {
                            self.push(summary(&s));
                            self.status = Some(s);
                        }
                        Err(e) => self.fail(e.0),
                    }
                }
                Msg::Built(r, launcher_changed) => {
                    self.busy = None;
                    match r {
                        Ok(_) => {
                            self.push("Done: press Play.".to_owned());
                            if launcher_changed {
                                self.push(
                                    "The launcher itself changed: reinstall it with \
                                     `cargo install --path crates/launcher` when it is closed."
                                        .to_owned(),
                                );
                            }
                            self.check();
                        }
                        Err(e) => self.fail(e.0),
                    }
                }
                Msg::Cloned(r) => {
                    self.busy = None;
                    match r {
                        Ok(()) => self.check(),
                        Err(e) => self.fail(e.0),
                    }
                }
            }
        }
        if let Some(g) = &mut self.game
            && let Ok(Some(code)) = g.try_wait()
        {
            self.game = None;
            self.push(format!("The game exited ({code})."));
        }
    }
}

/// A large button: these three are the whole launcher.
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
            });
            let changed = self.repo_text.trim() != self.cfg.repo.display().to_string()
                || self.branch_text.trim() != self.cfg.branch;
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
            ui.horizontal(|ui| {
                let tools = self.missing.is_empty();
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
                if let Some(what) = self.busy {
                    ui.spinner();
                    ui.label(what);
                } else if self.game.is_some() {
                    ui.label("The game is running.");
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
            "--check" | "--update" | "--play" => a.mode = Some(arg),
            other => {
                return Err(format!(
                    "unknown argument {other}\nusage: launcher [--repo <dir>] [--branch <name>] [--check | --update | --play]"
                ));
            }
        }
    }
    Ok(a)
}

fn cli(cfg: &Config, mode: &str) -> ExitCode {
    let mut log = |l: String| println!("{l}");
    let result = match mode {
        "--play" => launcher::play(cfg).map(|_| ExitCode::SUCCESS),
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
                launcher::update_and_build(cfg, &s, &mut log)?;
            }
            Ok(ExitCode::SUCCESS)
        }),
    };
    result.unwrap_or_else(|e| {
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
            .with_inner_size([760.0, 520.0]),
        ..Default::default()
    };
    match eframe::run_native(
        "voxel-engine-launcher",
        options,
        Box::new(|_cc| Ok(Box::new(App::new(cfg)))),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot open the window: {e}");
            ExitCode::FAILURE
        }
    }
}
