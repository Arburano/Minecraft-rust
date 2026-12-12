//! Reports (T1-65) against temporary git repositories: the `test-reports`
//! branch is created on a bare `origin`, a rejected push is kept and goes
//! with the next one, two machines push side by side, the game clone gets
//! no commits, and nothing personal reaches the pushed files.

use std::path::{Path, PathBuf};
use std::process::Command;

use launcher::Config;
use launcher::reports::{self, BRANCH, Report};

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("launcher-rep-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A bare origin with `main`, and a player's clone whose git identity is
/// "personal" (it must never reach a report).
fn setup(tag: &str) -> (PathBuf, Config) {
    let root = temp(tag);
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).expect("mkdir");
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("README.md"), "game").expect("write");
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "first"]);
    git(&root, &["clone", "-q", "--bare", "seed", "origin.git"]);
    git(&root, &["clone", "-q", "origin.git", "player"]);
    let player = root.join("player");
    git(&player, &["config", "user.name", "Secret Owner"]);
    git(
        &player,
        &["config", "user.email", "secret.owner@example.invalid"],
    );
    let cfg = Config {
        repo: player,
        branch: "main".to_owned(),
        home: root.join("home-a"),
        machine: "laptop".to_owned(),
        auto_push: true,
    };
    (root, cfg)
}

fn report(text: &str) -> Report {
    Report {
        kind: "tests".to_owned(),
        headline: "12 passed".to_owned(),
        files: vec![("report.md".to_owned(), text.to_owned())],
        binaries: Vec::new(),
    }
}

/// The files of `test-reports` on origin, read through a fresh clone.
fn pushed(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    git(
        root,
        &["clone", "-q", "--branch", BRANCH, "origin.git", name],
    );
    dir
}

fn all_text(dir: &Path) -> String {
    let mut out = String::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).expect("read dir").flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
                out.push('\n');
            }
        }
    }
    out
}

#[test]
fn a_report_starts_the_branch_and_leaves_the_game_clone_alone() {
    let (root, cfg) = setup("start");
    let head = git(&cfg.repo, &["rev-parse", "HEAD"]);
    let msg = reports::submit(&cfg, &report("all good"), true, &mut |_| {}).expect("submit");
    assert!(msg.contains("pushed"), "{msg}");
    let got = pushed(&root, "view");
    assert!(got.join("README.md").exists());
    let index = std::fs::read_to_string(got.join("reports/laptop/INDEX.md")).expect("index");
    assert!(index.contains("12 passed"), "{index}");
    assert!(all_text(&got).contains("all good"));
    // The game clone: same commit, clean, and still on main.
    assert_eq!(git(&cfg.repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&cfg.repo, &["status", "--porcelain"]), "");
    assert_eq!(git(&cfg.repo, &["branch", "--show-current"]), "main");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_rejected_push_is_kept_and_goes_with_the_next() {
    let (root, cfg) = setup("reject");
    reports::submit(&cfg, &report("first"), true, &mut |_| {}).expect("first");
    // origin refuses pushes for a while.
    let hook = root.join("origin.git/hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let e =
        reports::submit(&cfg, &report("second"), true, &mut |_| {}).expect_err("origin refuses");
    assert!(e.0.contains("not pushed"), "{}", e.0);
    std::fs::remove_file(&hook).expect("unhook");
    let msg = reports::push_all(&cfg, &mut |_| {}).expect("push all");
    assert!(
        msg.contains("Pushed 2"),
        "the kept report and the logs entry: {msg}"
    );
    let text = all_text(&pushed(&root, "view"));
    assert!(text.contains("first") && text.contains("second"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn two_machines_push_side_by_side() {
    let (root, a) = setup("two");
    let mut b = a.clone();
    b.home = root.join("home-b");
    b.machine = "desktop".to_owned();
    reports::submit(&a, &report("from a"), true, &mut |_| {}).expect("a");
    reports::submit(&b, &report("from b"), true, &mut |_| {}).expect("b");
    // a's clone is now behind; its next push rebases onto b's report.
    reports::submit(&a, &report("again a"), true, &mut |_| {}).expect("a again");
    let got = pushed(&root, "view");
    assert!(got.join("reports/laptop/INDEX.md").exists());
    assert!(got.join("reports/desktop/INDEX.md").exists());
    let text = all_text(&got);
    for t in ["from a", "from b", "again a"] {
        assert!(text.contains(t), "{t} missing");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn nothing_personal_is_pushed() {
    let (root, cfg) = setup("privacy");
    let repo = cfg.repo.display().to_string();
    let home = cfg.home.display().to_string();
    let text = format!(
        "error at {repo}/crates/x.rs; cache {home}/versions; by Secret Owner <secret.owner@example.invalid>"
    );
    reports::submit(&cfg, &report(&text), true, &mut |_| {}).expect("submit");
    let got = all_text(&pushed(&root, "view"));
    for secret in [
        repo.as_str(),
        home.as_str(),
        "Secret Owner",
        "secret.owner@example.invalid",
    ] {
        assert!(!got.contains(secret), "{secret} leaked:\n{got}");
    }
    assert!(got.contains("<repo>/crates/x.rs"), "{got}");
    // The commit itself carries the owner's identity (they push to their own
    // repository with it anyway), but its message is scrubbed too.
    let log = git(&root.join("view"), &["log", "--format=%s"]);
    assert!(!log.contains(&repo));
    let _ = std::fs::remove_dir_all(&root);
}
