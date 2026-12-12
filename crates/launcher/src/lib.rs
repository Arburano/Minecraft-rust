//! The developer launcher (ADR-0022, `docs/architecture/client-menu-and-updater.md`).
//!
//! Until the game has signed releases (ADR-0010's updater), a developer or
//! tester plays what is on a branch of the git repository. This crate does
//! the three steps a person otherwise types by hand:
//!
//! 1. [`check`]: `git fetch`, then the commits the branch has that the local
//!    copy does not.
//! 2. [`update`] and [`build`]: a fast-forward `git merge` (never a merge
//!    commit, never over local edits), then `cargo build --release -p client`,
//!    then [`install`] copies the binary with the `mods` and `builds` folders
//!    into `versions/<commit>` of the launcher's folder. The game therefore
//!    never runs from `target/`: a build while the game is open does not fail
//!    on a locked file (Windows), and a failed build leaves the last good
//!    version in place.
//! 3. [`play`]: starts the current version.
//!
//! Everything here runs `git` and `cargo` as child processes and reports
//! their output line by line through a log callback, so the window and the
//! command line share it, and tests run it against temporary repositories.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

pub mod logbook;
pub mod reports;
pub mod testrun;

/// A failed step, as text for the person (it is shown in the log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Result of the launcher's steps.
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error(msg.into()))
}

/// The game binary's file name.
pub const CLIENT_EXE: &str = if cfg!(windows) {
    "client.exe"
} else {
    "client"
};

/// Where things are.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Config {
    /// The local clone of the repository.
    pub repo: PathBuf,
    /// The branch to follow (on `origin`).
    pub branch: String,
    /// The launcher's own folder: `versions/`, `current.txt`, `launcher.toml`.
    pub home: PathBuf,
    /// The machine's name in pushed reports (`reports/<machine>/…`, T1-65).
    /// Never the host name: the owner chooses it.
    #[serde(default = "default_machine")]
    pub machine: String,
    /// Push reports after a test run, a benchmark, a failed build and a
    /// game crash (T1-65).
    #[serde(default = "yes")]
    pub auto_push: bool,
}

fn default_machine() -> String {
    "laptop".to_owned()
}

fn yes() -> bool {
    true
}

/// The game's data folder (the same rule as the client's
/// `settings::default_data_dir`).
#[must_use]
pub fn data_dir() -> PathBuf {
    // OPEN-QUESTION: 15 — the folder carries the working title until the game has a name.
    const APP: &str = "voxel-engine";
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA").map_or_else(|| PathBuf::from(APP), |p| p.join(APP))
    } else if cfg!(target_os = "macos") {
        env("HOME").map_or_else(
            || PathBuf::from(APP),
            |p| p.join("Library/Application Support").join(APP),
        )
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .map_or_else(|| PathBuf::from(APP), |p| p.join(APP))
    }
}

impl Config {
    /// The saved configuration in `home`, or defaults: the repository this
    /// launcher was built from (when it still exists) and its current branch.
    #[must_use]
    pub fn load_or_default(home: &Path) -> Self {
        let file = home.join("launcher.toml");
        if let Some(c) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|s| toml::from_str::<Config>(&s).ok())
        {
            return Self {
                home: home.to_path_buf(),
                ..c
            };
        }
        let built_from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let repo = if built_from.join(".git").exists() {
            std::fs::canonicalize(&built_from).unwrap_or(built_from)
        } else {
            home.join("repo")
        };
        let branch = current_branch(&repo).unwrap_or_else(|| "main".to_owned());
        Self {
            repo,
            branch,
            home: home.to_path_buf(),
            machine: default_machine(),
            auto_push: true,
        }
    }

    /// Saves to `home/launcher.toml`.
    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(&self.home).map_err(|e| Error(format!("{e}")))?;
        let text = toml::to_string(self).map_err(|e| Error(format!("{e}")))?;
        std::fs::write(self.home.join("launcher.toml"), text)
            .map_err(|e| Error(format!("cannot save the settings: {e}")))
    }

    /// `home/versions`.
    #[must_use]
    pub fn versions(&self) -> PathBuf {
        self.home.join("versions")
    }
}

/// A command with its console window hidden on Windows (the launcher is a
/// window; `git` and `cargo` would each flash a console).
pub(crate) fn command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Runs `git` in `repo` and returns its trimmed standard output.
pub(crate) fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = command("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error(format!("cannot run git ({e}). Is git installed?")))?;
    if out.status.success() {
        // Only the end: `status --porcelain` lines start with a space.
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
    } else {
        err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Runs a command, sending every line of its output to `log`; fails on a
/// non-zero exit.
pub(crate) fn stream(mut cmd: Command, what: &str, log: &mut dyn FnMut(String)) -> Result<()> {
    let mut child: Child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error(format!("cannot run {what} ({e})")))?;
    let (tx, rx) = mpsc::channel::<String>();
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || {
            for line in BufReader::new(out)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let _ = tx.send(line);
            }
        }));
    }
    if let Some(out) = child.stderr.take() {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || {
            for line in BufReader::new(out)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let _ = tx.send(line);
            }
        }));
    }
    drop(tx);
    for line in rx {
        log(line);
    }
    for r in readers {
        let _ = r.join();
    }
    let status = child
        .wait()
        .map_err(|e| Error(format!("{what} did not finish: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        err(format!("{what} failed ({status})"))
    }
}

/// The branch checked out in `repo`, if any.
#[must_use]
pub fn current_branch(repo: &Path) -> Option<String> {
    git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .filter(|b| b != "HEAD")
}

/// What is missing to build: `git` and `cargo` on the PATH. Each entry is a
/// sentence for the person.
#[must_use]
pub fn missing_tools() -> Vec<String> {
    let mut missing = Vec::new();
    let works = |p: &str| {
        command(p)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if !works("git") {
        missing.push("git is not installed: https://git-scm.com/downloads".to_owned());
    }
    if !works("cargo") {
        missing.push("Rust is not installed: https://rustup.rs".to_owned());
    }
    missing
}

/// A commit, for the list of updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Short hash.
    pub id: String,
    /// First line of the message.
    pub subject: String,
}

/// What [`check`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The local commit.
    pub local: String,
    /// The branch's commit on `origin`.
    pub remote: String,
    /// Commits on `origin` that are not local, newest first (at most 50).
    pub new_commits: Vec<Commit>,
    /// How many commits that is in all.
    pub behind: usize,
    /// Local commits not on `origin` (then a fast-forward is impossible).
    pub ahead: usize,
    /// Changed tracked files in the clone (they block the update).
    pub local_edits: Vec<String>,
    /// The commit of the installed version, if any.
    pub installed: Option<String>,
}

impl Status {
    /// The local copy is behind and can be fast-forwarded.
    #[must_use]
    pub fn can_update(&self) -> bool {
        self.behind > 0 && self.ahead == 0 && self.local_edits.is_empty()
    }

    /// The installed version is not the local commit (an update, or a pull
    /// made by hand): a build is due.
    #[must_use]
    pub fn needs_build(&self) -> bool {
        self.installed.as_deref() != Some(self.local.as_str())
    }
}

/// Clones `url` into `cfg.repo` when the folder holds no repository yet.
pub fn clone_if_missing(cfg: &Config, url: &str, log: &mut dyn FnMut(String)) -> Result<()> {
    if cfg.repo.join(".git").exists() {
        return Ok(());
    }
    if let Some(parent) = cfg.repo.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error(format!("{e}")))?;
    }
    log(format!("Cloning {url} into {}", cfg.repo.display()));
    let mut c = command("git");
    c.arg("clone")
        .arg("--progress")
        .arg("--branch")
        .arg(&cfg.branch)
        .arg(url)
        .arg(&cfg.repo);
    stream(c, "git clone", log)
}

/// Fetches the branch and compares it with the local copy.
pub fn check(cfg: &Config) -> Result<Status> {
    if !cfg.repo.join(".git").exists() {
        return err(format!(
            "{} is not a git repository: choose the folder of your clone",
            cfg.repo.display()
        ));
    }
    let b = cfg.branch.as_str();
    git(&cfg.repo, &["fetch", "--quiet", "origin", b])?;
    let remote_ref = format!("refs/remotes/origin/{b}");
    // A fetch of one branch updates its remote-tracking ref only when the
    // clone tracks it; FETCH_HEAD is always the fetched commit.
    let remote = git(&cfg.repo, &["rev-parse", "FETCH_HEAD"])?;
    let _ = git(&cfg.repo, &["update-ref", &remote_ref, &remote]);
    let local = git(&cfg.repo, &["rev-parse", "HEAD"])?;
    let count = |range: &str| -> Result<usize> {
        git(&cfg.repo, &["rev-list", "--count", range])?
            .parse()
            .map_err(|_| Error("git rev-list gave no number".to_owned()))
    };
    let behind = count(&format!("HEAD..{remote}"))?;
    let ahead = count(&format!("{remote}..HEAD"))?;
    let log = git(
        &cfg.repo,
        &[
            "log",
            "-n",
            "50",
            "--format=%h%x09%s",
            &format!("HEAD..{remote}"),
        ],
    )?;
    let new_commits = log
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, s)| Commit {
            id: id.to_owned(),
            subject: s.to_owned(),
        })
        .collect();
    let local_edits = git(
        &cfg.repo,
        &["status", "--porcelain", "--untracked-files=no"],
    )?
    .lines()
    .map(|l| l.get(3..).unwrap_or(l).to_owned())
    .collect();
    Ok(Status {
        local,
        remote,
        new_commits,
        behind,
        ahead,
        local_edits,
        installed: installed(cfg),
    })
}

/// Fast-forwards the local branch to the commit [`check`] fetched. When it is
/// behind, refuses (and changes nothing) if there are local edits or local
/// commits; when it is not behind, does nothing (a build of the local state
/// may follow).
pub fn update(cfg: &Config, status: &Status, log: &mut dyn FnMut(String)) -> Result<()> {
    if status.behind == 0 {
        log("The clone is up to date.".to_owned());
        return Ok(());
    }
    if !status.local_edits.is_empty() {
        return err(format!(
            "the clone has local edits ({}): commit or discard them first",
            status.local_edits.join(", ")
        ));
    }
    if status.ahead > 0 {
        return err(format!(
            "the clone has {} commit(s) that are not on origin/{}: the launcher only fast-forwards",
            status.ahead, cfg.branch
        ));
    }
    let mut c = command("git");
    c.arg("-C")
        .arg(&cfg.repo)
        .args(["merge", "--ff-only", &status.remote]);
    stream(c, "git merge", log)?;
    log(format!(
        "Updated to {}",
        status.remote.get(..12).unwrap_or(&status.remote)
    ));
    Ok(())
}

/// Builds the game in release mode, streaming cargo's output.
pub fn build(cfg: &Config, log: &mut dyn FnMut(String)) -> Result<()> {
    let mut c = command("cargo");
    c.current_dir(&cfg.repo)
        .args(["build", "--release", "-p", "client", "--bin", "client"])
        // The window cannot show cargo's progress bar.
        .env("CARGO_TERM_PROGRESS_WHEN", "never")
        .env("CARGO_TERM_COLOR", "never");
    stream(c, "cargo build", log)
}

/// The commit of the installed version (`current.txt`).
#[must_use]
pub fn installed(cfg: &Config) -> Option<String> {
    let id = std::fs::read_to_string(cfg.home.join("current.txt")).ok()?;
    let id = id.trim().to_owned();
    cfg.versions()
        .join(&id)
        .join(CLIENT_EXE)
        .is_file()
        .then_some(id)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

/// How many versions [`install`] keeps (the current one and the one before,
/// to go back by hand if a new one misbehaves).
pub const KEEP_VERSIONS: usize = 2;

/// Copies the built game (`target/release/client`, `mods/`, `builds/`) into
/// `versions/<commit>`, makes it current, and deletes older versions beyond
/// [`KEEP_VERSIONS`]. The client finds `mods` and `builds` next to its binary
/// (`world::modset::locate`), so a version is self-contained.
pub fn install(cfg: &Config, commit: &str, log: &mut dyn FnMut(String)) -> Result<PathBuf> {
    let exe = cfg.repo.join("target/release").join(CLIENT_EXE);
    if !exe.is_file() {
        return err(format!("no game binary at {}", exe.display()));
    }
    let dir = cfg.versions().join(commit);
    let tmp = cfg.versions().join(format!("{commit}.partial"));
    let io = |e: std::io::Error| Error(format!("cannot install: {e}"));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(io)?;
    std::fs::copy(&exe, tmp.join(CLIENT_EXE)).map_err(io)?;
    for folder in ["mods", "builds"] {
        let src = cfg.repo.join(folder);
        if src.is_dir() {
            copy_dir(&src, &tmp.join(folder)).map_err(io)?;
        }
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    std::fs::rename(&tmp, &dir).map_err(io)?;
    // Write then rename, as for every file the game replaces.
    let cur = cfg.home.join("current.txt");
    let cur_tmp = cfg.home.join("current.txt.tmp");
    std::fs::write(&cur_tmp, commit).map_err(io)?;
    std::fs::rename(&cur_tmp, &cur).map_err(io)?;
    log(format!("Installed {}", dir.display()));
    prune(cfg, commit, log);
    Ok(dir)
}

/// Deletes versions beyond [`KEEP_VERSIONS`], oldest first, never `keep`.
fn prune(cfg: &Config, keep: &str, log: &mut dyn FnMut(String)) {
    let Ok(entries) = std::fs::read_dir(cfg.versions()) else {
        return;
    };
    let mut versions: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().is_dir() && e.file_name() != keep)
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    versions.sort_by_key(|v| std::cmp::Reverse(v.0));
    for (_, path) in versions.into_iter().skip(KEEP_VERSIONS.saturating_sub(1)) {
        // A version that is running cannot be deleted on Windows: it goes
        // next time.
        if std::fs::remove_dir_all(&path).is_ok() {
            log(format!("Removed old version {}", path.display()));
        }
    }
}

/// A started game: the process and the file its output goes to.
pub struct Game {
    /// The game process.
    pub child: Child,
    /// `logs/game-<time>.log`: everything the game printed (T1-65).
    pub log: PathBuf,
    /// The test scenario it runs (T1-66), if it was started for one.
    pub scenario: Option<String>,
    /// When it was started.
    pub started: std::time::SystemTime,
}

/// The test scenarios the installed version has (T1-66): the names of the
/// `mods/*/data/bench/*.toml` files, sorted, without duplicates.
#[must_use]
pub fn scenarios(cfg: &Config) -> Vec<String> {
    let Some(id) = installed(cfg) else {
        return Vec::new();
    };
    scenarios_in(&cfg.versions().join(id).join("mods"))
}

/// [`scenarios`] in one `mods` folder.
#[must_use]
pub fn scenarios_in(mods: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(mods)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|m| {
            std::fs::read_dir(m.path().join("data").join("bench"))
                .into_iter()
                .flatten()
                .flatten()
        })
        .filter_map(|f| {
            let p = f.path();
            (p.extension()? == "toml").then(|| p.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Runs the installed game on a test scenario (the "Benchmark" button,
/// T1-66): `client --test-scenario <name>`. The game exits by itself when
/// the run is over and leaves its folder in `<data>/bench/`
/// (see [`latest_bench_run`]).
pub fn play_scenario(cfg: &Config, name: &str) -> Result<Game> {
    let mut g = start(cfg, &["--test-scenario", name])?;
    g.scenario = Some(name.to_owned());
    Ok(g)
}

/// The newest run folder of `scenario` in `<data>/bench/` written after
/// `since` (folders are named `<YYYYMMDD-HHMMSSZ>-<scenario>`).
#[must_use]
pub fn latest_bench_run(
    data: &Path,
    scenario: &str,
    since: std::time::SystemTime,
) -> Option<PathBuf> {
    // `YYYYMMDD-HHMMSSZ` is 16 characters, then `-`, then the name.
    let is_run = |n: &str| n.get(16..17) == Some("-") && n.get(17..) == Some(scenario);
    std::fs::read_dir(data.join("bench"))
        .ok()?
        .flatten()
        .filter(|e| is_run(&e.file_name().to_string_lossy()))
        .filter(|e| {
            e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t >= since)
        })
        .map(|e| e.path())
        .max()
}

/// Starts the installed game and returns at once. Its standard output and
/// error go to `logs/game-<time>.log`, so a crash can be reported.
pub fn play(cfg: &Config) -> Result<Game> {
    start(cfg, &[])
}

fn start(cfg: &Config, args: &[&str]) -> Result<Game> {
    let started = std::time::SystemTime::now();
    let Some(id) = installed(cfg) else {
        return err("no version is installed yet: press Download and build");
    };
    let dir = cfg.versions().join(id);
    let logs = logbook::logs_dir(&cfg.home);
    std::fs::create_dir_all(&logs)
        .map_err(|e| Error(format!("cannot create {}: {e}", logs.display())))?;
    let log = logs.join(format!("game-{}.log", logbook::stamp(logbook::now())));
    let out = std::fs::File::create(&log)
        .map_err(|e| Error(format!("cannot write the game log: {e}")))?;
    let err_out = out
        .try_clone()
        .map_err(|e| Error(format!("cannot write the game log: {e}")))?;
    // The output goes to the file, so no console window is needed.
    let child = command(&dir.join(CLIENT_EXE).to_string_lossy())
        .args(args)
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err_out)
        .spawn()
        .map_err(|e| Error(format!("cannot start the game: {e}")))?;
    Ok(Game {
        child,
        log,
        scenario: None,
        started,
    })
}

/// [`update`], [`build`] and [`install`] in a row: the "Download and build"
/// button. Returns the installed folder.
pub fn update_and_build(
    cfg: &Config,
    status: &Status,
    log: &mut dyn FnMut(String),
) -> Result<PathBuf> {
    update(cfg, status, log)?;
    let commit = git(&cfg.repo, &["rev-parse", "HEAD"])?;
    log(format!(
        "Building {} (the first build takes several minutes)...",
        commit.get(..12).unwrap_or(&commit)
    ));
    build(cfg, log)?;
    install(cfg, &commit, log)
}

/// Whether the new commits changed the launcher itself (then the person
/// reinstalls it: a running program cannot replace itself).
#[must_use]
pub fn launcher_changed(cfg: &Config, from: &str, to: &str) -> bool {
    git(
        &cfg.repo,
        &[
            "diff",
            "--name-only",
            &format!("{from}..{to}"),
            "--",
            "crates/launcher",
        ],
    )
    .is_ok_and(|s| !s.is_empty())
}
