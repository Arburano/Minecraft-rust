//! Reports pushed to the repository (T1-65).
//!
//! A report is a folder `reports/<machine>/<time>-<kind>/` with `report.md`
//! and logs, committed to the branch **`test-reports`** in a clone of its
//! own (`<home>/reports`). It is never committed in the clone the game is
//! built from: that clone must stay fast-forwardable. Each machine has its
//! own `INDEX.md`, so two machines never edit the same file. The launcher's
//! own logs are copied to `reports/<machine>/logs/` with every report.
//!
//! **Privacy.** Every text written is passed through [`Scrubber`]: the
//! clone's path, the launcher's and the game's data folders, the home
//! folder, the user and host names and the git identity become
//! placeholders. A push that fails keeps its commit; the next push sends it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::logbook::{Logbook, iso, now, stamp};
use crate::{Config, Error, Result, command, git};

/// The branch reports go to.
pub const BRANCH: &str = "test-reports";

/// Replaces personal text with placeholders.
#[derive(Clone, Debug, Default)]
pub struct Scrubber {
    /// (text, placeholder, whole words only), longest text first.
    pairs: Vec<(String, String, bool)>,
}

impl Scrubber {
    /// A scrubber for this configuration and this machine.
    #[must_use]
    pub fn for_machine(cfg: &Config) -> Self {
        let mut s = Self::default();
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        s.add_path(&cfg.repo, "<repo>");
        s.add_path(&cfg.home, "<launcher>");
        s.add_path(&crate::data_dir(), "<data>");
        for k in ["HOME", "USERPROFILE"] {
            if let Some(h) = env(k) {
                s.add_path(Path::new(&h), "~");
            }
        }
        for k in ["USER", "USERNAME", "LOGNAME"] {
            if let Some(u) = env(k) {
                s.add_word(&u, "<user>");
            }
        }
        for k in ["HOSTNAME", "COMPUTERNAME"] {
            if let Some(h) = env(k) {
                s.add_word(&h, "<host>");
            }
        }
        if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
            s.add_word(h.trim(), "<host>");
        }
        for (key, placeholder) in [("user.email", "<email>"), ("user.name", "<user>")] {
            if let Ok(v) = git(&cfg.repo, &["config", key]) {
                s.add_word(v.trim(), placeholder);
            }
        }
        s
    }

    /// Replaces `text` (at least 3 characters, so short names do not eat
    /// ordinary words) with `placeholder`.
    pub fn add(&mut self, text: &str, placeholder: &str) {
        self.push(text, placeholder, false);
    }

    /// Like [`Scrubber::add`], but only where `text` stands as a whole word
    /// (a user name `max` must not turn `max_frame` into `<user>_frame`).
    pub fn add_word(&mut self, text: &str, placeholder: &str) {
        self.push(text, placeholder, true);
    }

    fn push(&mut self, text: &str, placeholder: &str, word: bool) {
        if text.chars().count() >= 3 && !self.pairs.iter().any(|(t, _, _)| t == text) {
            self.pairs
                .push((text.to_owned(), placeholder.to_owned(), word));
            self.pairs
                .sort_by_key(|(t, _, _)| std::cmp::Reverse(t.len()));
        }
    }

    /// Replaces a path in both slash styles.
    pub fn add_path(&mut self, path: &Path, placeholder: &str) {
        let p = path
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_owned();
        self.add(&p, placeholder);
        self.add(&p.replace('\\', "/"), placeholder);
        self.add(&p.replace('/', "\\"), placeholder);
        if let Ok(c) = std::fs::canonicalize(path) {
            let c = c.to_string_lossy().trim_end_matches(['/', '\\']).to_owned();
            self.add(&c, placeholder);
        }
    }

    /// `text` with every personal part replaced.
    #[must_use]
    pub fn clean(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (t, p, word) in &self.pairs {
            if !out.contains(t.as_str()) {
                continue;
            }
            out = if *word {
                replace_words(&out, t, p)
            } else {
                out.replace(t.as_str(), p)
            };
        }
        out
    }
}

/// `text` with `from` replaced where it is not part of a longer word.
fn replace_words(text: &str, from: &str, to: &str) -> String {
    let inner = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let before = rest[..i].chars().next_back().or(out.chars().next_back());
        let after = rest[i + from.len()..].chars().next();
        out.push_str(&rest[..i]);
        if before.is_some_and(inner) || after.is_some_and(inner) {
            out.push_str(from);
        } else {
            out.push_str(to);
        }
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

fn first_line(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find(|l| l.starts_with(key))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_owned())
}

fn run_out(program: &str, args: &[&str]) -> Option<String> {
    let out = command(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// The machine, as Markdown lines: OS, CPU, cores, memory, GPUs (given by
/// the caller, from wgpu), Rust.
#[must_use]
pub fn machine_info(gpus: &[String]) -> String {
    let cpu = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|t| first_line(&t, "model name"))
    } else if cfg!(windows) {
        std::env::var("PROCESSOR_IDENTIFIER").ok()
    } else {
        run_out("sysctl", &["-n", "machdep.cpu.brand_string"])
    };
    let memory_gib = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|t| first_line(&t, "MemTotal"))
            .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
            .map(|kib| kib / 1_048_576.0)
    } else if cfg!(windows) {
        run_out(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
            ],
        )
        .and_then(|b| b.parse::<f64>().ok())
        .map(|b| b / 1_073_741_824.0)
    } else {
        run_out("sysctl", &["-n", "hw.memsize"])
            .and_then(|b| b.parse::<f64>().ok())
            .map(|b| b / 1_073_741_824.0)
    };
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZero::get);
    let mut s = String::new();
    let _ = writeln!(
        s,
        "- OS: {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(s, "- CPU: {}", cpu.as_deref().unwrap_or("unknown"));
    let _ = writeln!(s, "- Logical cores: {cores}");
    let _ = writeln!(
        s,
        "- Memory: {}",
        memory_gib.map_or("unknown".to_owned(), |g| format!("{g:.1} GiB"))
    );
    if gpus.is_empty() {
        let _ = writeln!(s, "- GPU: unknown");
    }
    for g in gpus {
        let _ = writeln!(s, "- GPU: {g}");
    }
    let _ = writeln!(
        s,
        "- Rust: {}",
        run_out("rustc", &["--version"]).unwrap_or_else(|| "unknown".to_owned())
    );
    s
}

/// The clone of the `test-reports` branch.
#[derive(Clone, Debug)]
pub struct ReportStore {
    dir: PathBuf,
}

/// A report to add: its kind (`tests`, `build`, `crash`, `bench`, …), a
/// headline, and its files (path in the folder, text; all scrubbed).
pub struct Report {
    /// `tests`, `build-failed`, `crash`, `bench`, `logs`.
    pub kind: String,
    /// One line for the index and the commit.
    pub headline: String,
    /// (file name, contents).
    pub files: Vec<(String, String)>,
    /// (file name, bytes): images (T1-66 screenshots and charts), written
    /// as they are. Only [`BINARY_EXTENSIONS`] are accepted.
    pub binaries: Vec<(String, Vec<u8>)>,
}

/// File types a report may carry as bytes: they hold no text to scrub.
pub const BINARY_EXTENSIONS: [&str; 2] = ["png", "jpg"];

/// The largest binary file a report carries; bigger ones are left out
/// (the report says so).
pub const MAX_BINARY_BYTES: u64 = 4 * 1024 * 1024;

/// A test-mode run's folder (T1-66) as a `bench` report: text files
/// (`report.md`, `chart.svg`, the CSVs, `summary.txt`) are scrubbed,
/// screenshots go as bytes. The headline is the scenario and the summary's
/// first line.
pub fn bench_report(run: &Path, scenario: &str) -> Result<Report> {
    let io = |e: std::io::Error| Error(format!("cannot read the run {}: {e}", run.display()));
    let mut entries: Vec<PathBuf> = std::fs::read_dir(run)
        .map_err(io)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    let mut files = Vec::new();
    let mut binaries = Vec::new();
    let mut left_out = Vec::new();
    for p in entries {
        let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if BINARY_EXTENSIONS.contains(&ext.as_str()) {
            let size = p.metadata().map_err(io)?.len();
            if size > MAX_BINARY_BYTES {
                left_out.push(format!("{name} ({size} bytes)"));
            } else {
                binaries.push((name, std::fs::read(&p).map_err(io)?));
            }
        } else if let Ok(text) = std::fs::read_to_string(&p) {
            files.push((name, text));
        } else {
            left_out.push(format!("{name} (not text)"));
        }
    }
    if !files.iter().any(|(n, _)| n == "report.md") {
        return Err(Error(format!(
            "the run {} has no report.md (the game stopped before writing it)",
            run.display()
        )));
    }
    if !left_out.is_empty() {
        files.push((
            "left-out.txt".to_owned(),
            format!("Files not pushed:\n{}\n", left_out.join("\n")),
        ));
    }
    let first = files
        .iter()
        .find(|(n, _)| n == "summary.txt")
        .and_then(|(_, t)| t.lines().find(|l| !l.trim().is_empty()))
        .unwrap_or("no summary")
        .to_owned();
    Ok(Report {
        kind: "bench".to_owned(),
        headline: format!("{scenario}: {first}"),
        files,
        binaries,
    })
}

impl ReportStore {
    /// The store in `<home>/reports`: cloned from the game clone's `origin`
    /// on first use, or started as a new orphan branch when `origin` has no
    /// `test-reports` yet.
    pub fn open(cfg: &Config, log: &mut dyn FnMut(String)) -> Result<Self> {
        let dir = cfg.home.join("reports");
        if dir.join(".git").exists() {
            return Ok(Self { dir });
        }
        let url = git(&cfg.repo, &["remote", "get-url", "origin"])?;
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&cfg.home).map_err(|e| Error(format!("{e}")))?;
        let cloned = command("git")
            .arg("clone")
            .args(["--quiet", "--single-branch", "--branch", BRANCH])
            .arg(&url)
            .arg(&dir)
            .output()
            .is_ok_and(|o| o.status.success());
        if cloned {
            log(format!("Reports: cloned the {BRANCH} branch"));
            return Ok(Self { dir });
        }
        log(format!(
            "Reports: origin has no {BRANCH} branch yet; starting it"
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| Error(format!("{e}")))?;
        let store = Self { dir };
        store.git(&["init", "--quiet"])?;
        store.git(&["remote", "add", "origin", &url])?;
        store.git(&["checkout", "--quiet", "--orphan", BRANCH])?;
        std::fs::write(
            store.dir.join("README.md"),
            "# Test reports\n\nPushed by the developer launcher (T1-65): `reports/<machine>/<time>-<kind>/` with `report.md` and logs, one `INDEX.md` per machine. Cloud sessions read the new ones at their start (`tasks/autopilot/README.md`).\n",
        )
        .map_err(|e| Error(format!("{e}")))?;
        store.git(&["add", "README.md"])?;
        store.commit("Start the test-reports branch")?;
        Ok(store)
    }

    /// The folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        git(&self.dir, args)
    }

    /// Runs a git command that writes commits (commit, rebase) with the
    /// owner's git identity when it is set; otherwise with a neutral one, so
    /// a fresh PC (or CI) without `user.name` / `user.email` can still report.
    fn git_as_committer(&self, args: &[&str]) -> Result<String> {
        let set = |key: &str| {
            self.git(&["config", key])
                .is_ok_and(|v| !v.trim().is_empty())
        };
        let mut all: Vec<&str> = Vec::new();
        if !set("user.name") {
            all.extend(["-c", "user.name=launcher"]);
        }
        if !set("user.email") {
            all.extend(["-c", "user.email=launcher@localhost.invalid"]);
        }
        all.extend(args);
        self.git(&all)
    }

    fn commit(&self, message: &str) -> Result<()> {
        self.git_as_committer(&["commit", "--quiet", "-m", message])
            .map(|_| ())
    }

    /// Writes and commits a report (and the launcher logs). Returns the
    /// report's folder, relative to the branch root.
    pub fn add(&self, cfg: &Config, report: &Report) -> Result<String> {
        let scrub = Scrubber::for_machine(cfg);
        let machine = sanitize(&cfg.machine);
        let base = format!(
            "reports/{machine}/{}-{}",
            stamp(now()),
            sanitize(&report.kind)
        );
        // Two reports in the same second get their own folders.
        let mut rel = base.clone();
        let mut n = 2;
        while self.dir.join(&rel).exists() {
            rel = format!("{base}-{n}");
            n += 1;
        }
        let dir = self.dir.join(&rel);
        let io = |e: std::io::Error| Error(format!("cannot write the report: {e}"));
        std::fs::create_dir_all(&dir).map_err(io)?;
        for (name, text) in &report.files {
            std::fs::write(dir.join(sanitize(name)), scrub.clean(text)).map_err(io)?;
        }
        for (name, bytes) in &report.binaries {
            let name = sanitize(name);
            let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            if BINARY_EXTENSIONS.contains(&ext.as_str()) && bytes.len() as u64 <= MAX_BINARY_BYTES {
                std::fs::write(dir.join(name), bytes).map_err(io)?;
            }
        }
        // The launcher's logs, whole (they are small: one line per action).
        let logs = self.dir.join(format!("reports/{machine}/logs"));
        std::fs::create_dir_all(&logs).map_err(io)?;
        for f in Logbook::new(&cfg.home).files() {
            if let (Some(name), Ok(text)) = (f.file_name(), std::fs::read_to_string(&f)) {
                std::fs::write(logs.join(name), scrub.clean(&text)).map_err(io)?;
            }
        }
        let index = self.dir.join(format!("reports/{machine}/INDEX.md"));
        let mut text = std::fs::read_to_string(&index)
            .unwrap_or_else(|_| format!("# Reports from {machine}\n\nNewest last.\n\n"));
        let folder = rel.rsplit('/').next().unwrap_or(&rel);
        let _ = writeln!(
            text,
            "- {} · {} · {} → [{folder}]({folder}/report.md)",
            iso(now()),
            report.kind,
            scrub.clean(&report.headline)
        );
        std::fs::write(&index, text).map_err(io)?;
        self.git(&["add", "-A"])?;
        self.commit(&format!(
            "report: {machine} {}: {}",
            report.kind,
            scrub.clean(&report.headline)
        ))?;
        Ok(rel)
    }

    /// Commits not on `origin/test-reports` yet.
    #[must_use]
    pub fn pending(&self) -> usize {
        let _ = self.git(&["fetch", "--quiet", "origin", BRANCH]);
        let range = format!("origin/{BRANCH}..HEAD");
        self.git(&["rev-list", "--count", &range])
            .ok()
            .or_else(|| self.git(&["rev-list", "--count", "HEAD"]).ok())
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Pushes every report not pushed yet: first takes the other machines'
    /// reports (a rebase never conflicts: each machine has its own files).
    pub fn push(&self) -> Result<()> {
        if self.git(&["fetch", "--quiet", "origin", BRANCH]).is_ok() {
            self.git_as_committer(&["rebase", "--quiet", &format!("origin/{BRANCH}")])
                .inspect_err(|_| {
                    let _ = self.git(&["rebase", "--abort"]);
                })?;
        }
        self.git(&[
            "push",
            "--quiet",
            "origin",
            &format!("HEAD:refs/heads/{BRANCH}"),
        ])
        .map(|_| ())
        .map_err(|e| {
            Error(format!(
                "the report is saved but not pushed (it goes with the next push): {}",
                e.0
            ))
        })
    }
}

/// A file or folder name from free text: letters, digits, `-`, `_`, `.`.
#[must_use]
pub fn sanitize(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches('.').to_owned();
    if s.is_empty() {
        "unnamed".to_owned()
    } else {
        s
    }
}

/// The header every report starts with.
#[must_use]
pub fn header(cfg: &Config, title: &str, gpus: &[String]) -> String {
    let commit = git(&cfg.repo, &["rev-parse", "--short=12", "HEAD"]).unwrap_or_default();
    let installed = crate::installed(cfg).unwrap_or_default();
    format!(
        "# {title}\n\n- Time: {}\n- Machine: {}\n- Branch: {} at `{commit}`; installed game `{}`\n{}\n",
        iso(now()),
        cfg.machine,
        cfg.branch,
        installed.get(..12).unwrap_or(&installed),
        machine_info(gpus)
    )
}

/// The last `n` lines of a text.
#[must_use]
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Adds a report and, when `push` is set, pushes it. Returns a line for the
/// log: where it went, or why it was not pushed (the commit is kept and
/// goes with the next push).
pub fn submit(
    cfg: &Config,
    report: &Report,
    push: bool,
    log: &mut dyn FnMut(String),
) -> Result<String> {
    let store = ReportStore::open(cfg, log)?;
    let rel = store.add(cfg, report)?;
    if !push {
        return Ok(format!(
            "Report saved in {BRANCH}: {rel} (not pushed: automatic pushing is off; press Push reports)"
        ));
    }
    match store.push() {
        Ok(()) => Ok(format!("Report pushed to {BRANCH}: {rel}")),
        Err(e) => Err(e),
    }
}

/// Pushes every saved report (the "Push reports" button). Also adds a
/// `logs` entry so the launcher's latest log goes along.
pub fn push_all(cfg: &Config, log: &mut dyn FnMut(String)) -> Result<String> {
    let store = ReportStore::open(cfg, log)?;
    store.add(
        cfg,
        &Report {
            kind: "logs".to_owned(),
            binaries: Vec::new(),
            headline: "launcher logs".to_owned(),
            files: vec![(
                "report.md".to_owned(),
                format!(
                    "# Launcher logs\n\nPushed by hand from the launcher at {}. The logs are in `../logs/`.\n",
                    iso(now())
                ),
            )],
        },
    )?;
    let n = store.pending();
    store.push()?;
    Ok(format!("Pushed {n} report commit(s) to {BRANCH}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubber_replaces_paths_everywhere_and_names_as_words() {
        let mut s = Scrubber::default();
        s.add_path(Path::new("/home/max/game"), "<repo>");
        s.add_path(Path::new("/home/max"), "~");
        s.add_word("max", "<user>");
        let text = "max built /home/max/game at \\home\\max\\game; max_frame=3; /home/max/x";
        assert_eq!(
            s.clean(text),
            "<user> built <repo> at <repo>; max_frame=3; ~/x"
        );
    }

    #[test]
    fn names_are_sanitized_and_tails_cut() {
        assert_eq!(
            sanitize("my laptop/../x"),
            sanitize(&sanitize("my laptop/../x"))
        );
        assert!(!sanitize("a/b\\c").contains(['/', '\\']));
        assert_eq!(tail("1\n2\n3\n4", 2), "3\n4");
    }

    #[test]
    fn a_bench_run_becomes_a_report_with_its_images() {
        let base = std::env::temp_dir().join(format!("launcher-bench-{}", std::process::id()));
        let data = base.join("data");
        let run = data.join("bench").join("20261211-220000Z-fly-default");
        std::fs::create_dir_all(&run).expect("run folder");
        std::fs::write(run.join("report.md"), "# fly-default\n").expect("write");
        std::fs::write(run.join("summary.txt"), "\n60 FPS average\nmore\n").expect("write");
        std::fs::write(run.join("chart.svg"), "<svg/>").expect("write");
        std::fs::write(run.join("shot-0010s.png"), [0x89, b'P', b'N', b'G', 0xff]).expect("write");
        std::fs::write(
            run.join("huge.png"),
            vec![0u8; MAX_BINARY_BYTES as usize + 1],
        )
        .expect("write");
        let r = bench_report(&run, "fly-default").expect("a report");
        assert_eq!(r.kind, "bench");
        assert_eq!(r.headline, "fly-default: 60 FPS average");
        let names: Vec<&str> = r.files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["chart.svg", "report.md", "summary.txt", "left-out.txt"]
        );
        assert!(r.files[3].1.contains("huge.png"));
        assert_eq!(r.binaries.len(), 1);
        assert_eq!(r.binaries[0].0, "shot-0010s.png");
        assert_eq!(r.binaries[0].1, [0x89, b'P', b'N', b'G', 0xff]);

        let since = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        assert_eq!(
            crate::latest_bench_run(&data, "fly-default", since),
            Some(run.clone())
        );
        assert_eq!(
            crate::latest_bench_run(&data, "default", since),
            None,
            "the whole name, not a suffix"
        );
        assert_eq!(crate::latest_bench_run(&data, "weak-pc", since), None);
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(
            crate::latest_bench_run(&data, "fly-default", later),
            None,
            "an older run is not this one"
        );

        std::fs::remove_file(run.join("report.md")).expect("remove");
        assert!(bench_report(&run, "fly-default").is_err(), "no report.md");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scenarios_are_listed_from_every_mod() {
        let mods = std::env::temp_dir().join(format!("launcher-mods-{}", std::process::id()));
        for (m, f) in [
            ("core", "fly-default.toml"),
            ("core", "weak-pc.toml"),
            ("extra", "fly-default.toml"),
            ("extra", "notes.md"),
        ] {
            let d = mods.join(m).join("data").join("bench");
            std::fs::create_dir_all(&d).expect("dir");
            std::fs::write(d.join(f), "").expect("write");
        }
        assert_eq!(crate::scenarios_in(&mods), ["fly-default", "weak-pc"]);
        let _ = std::fs::remove_dir_all(&mods);
    }
}
