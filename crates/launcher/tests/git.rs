//! The launcher's steps against temporary git repositories: an `origin`
//! (bare), the player's clone, and a second clone that publishes commits.
//! The build itself (`cargo build`) is not run here; [`launcher::install`] is
//! tested with a stand-in binary.

use std::path::{Path, PathBuf};
use std::process::Command;

use launcher::{CLIENT_EXE, Config};

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("launcher-{tag}-{}", std::process::id()));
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

fn commit(dir: &Path, file: &str, text: &str, msg: &str) {
    std::fs::write(dir.join(file), text).expect("write");
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
}

/// origin with one commit on `main`, the player's clone, a publisher clone.
fn setup(tag: &str) -> (PathBuf, Config, PathBuf) {
    let root = temp(tag);
    let origin = root.join("origin.git");
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).expect("mkdir");
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(seed.join("mods/core")).expect("mkdir");
    std::fs::create_dir_all(seed.join("builds")).expect("mkdir");
    std::fs::write(seed.join("mods/core/mod.toml"), "id = \"core\"").expect("write");
    std::fs::write(seed.join("builds/classic.toml"), "[build]").expect("write");
    git(&seed, &["add", "."]);
    commit(&seed, "README", "v1", "first");
    git(&root, &["clone", "-q", "--bare", "seed", "origin.git"]);
    let player = root.join("player");
    let publisher = root.join("publisher");
    git(&root, &["clone", "-q", "origin.git", "player"]);
    git(&root, &["clone", "-q", "origin.git", "publisher"]);
    let _ = origin;
    let cfg = Config {
        repo: player,
        branch: "main".to_owned(),
        home: root.join("home"),
        machine: "test".to_owned(),
        auto_push: false,
    };
    (root, cfg, publisher)
}

#[test]
fn check_sees_new_commits_and_update_fast_forwards() {
    let (root, cfg, publisher) = setup("ff");
    let s = launcher::check(&cfg).expect("check");
    assert_eq!((s.behind, s.ahead), (0, 0));
    assert!(s.new_commits.is_empty());
    assert!(s.needs_build(), "nothing installed yet");

    commit(&publisher, "README", "v2", "T1-99: second");
    commit(&publisher, "OTHER", "x", "T1-99: third");
    git(&publisher, &["push", "-q", "origin", "main"]);

    let s = launcher::check(&cfg).expect("check");
    assert_eq!(s.behind, 2);
    assert!(s.can_update());
    let subjects: Vec<&str> = s.new_commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["T1-99: third", "T1-99: second"], "newest first");

    let mut log = Vec::new();
    launcher::update(&cfg, &s, &mut |l| log.push(l)).expect("update");
    assert_eq!(git(&cfg.repo, &["rev-parse", "HEAD"]), s.remote);
    assert_eq!(
        std::fs::read_to_string(cfg.repo.join("README")).expect("read"),
        "v2"
    );
    let s = launcher::check(&cfg).expect("check");
    assert_eq!(s.behind, 0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn update_refuses_local_edits_and_local_commits() {
    let (root, cfg, publisher) = setup("refuse");
    commit(&publisher, "README", "v2", "second");
    git(&publisher, &["push", "-q", "origin", "main"]);

    // A tracked file edited by hand: refused, nothing changed.
    std::fs::write(cfg.repo.join("README"), "mine").expect("write");
    let s = launcher::check(&cfg).expect("check");
    assert_eq!(s.local_edits, ["README"]);
    assert!(!s.can_update());
    let before = git(&cfg.repo, &["rev-parse", "HEAD"]);
    let e = launcher::update(&cfg, &s, &mut |_| {}).expect_err("refused");
    assert!(e.0.contains("local edits"), "{e}");
    assert_eq!(git(&cfg.repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        std::fs::read_to_string(cfg.repo.join("README")).expect("read"),
        "mine"
    );

    // A local commit: the branches diverged, no fast-forward.
    git(&cfg.repo, &["checkout", "-q", "--", "README"]);
    commit(&cfg.repo, "MINE", "x", "local");
    let s = launcher::check(&cfg).expect("check");
    assert_eq!((s.behind, s.ahead), (1, 1));
    let e = launcher::update(&cfg, &s, &mut |_| {}).expect_err("refused");
    assert!(e.0.contains("only fast-forwards"), "{e}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_fails_clearly_without_a_repository() {
    let root = temp("norepo");
    let cfg = Config {
        repo: root.join("nothing"),
        branch: "main".to_owned(),
        home: root.join("home"),
        machine: "test".to_owned(),
        auto_push: false,
    };
    let e = launcher::check(&cfg).expect_err("no repo");
    assert!(e.0.contains("not a git repository"), "{e}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn install_makes_a_self_contained_version_and_keeps_two() {
    let (root, cfg, _) = setup("install");
    let exe_dir = cfg.repo.join("target/release");
    std::fs::create_dir_all(&exe_dir).expect("mkdir");
    assert!(launcher::play(&cfg).is_err(), "nothing installed");

    for (i, id) in ["aaa", "bbb", "ccc"].iter().enumerate() {
        std::fs::write(exe_dir.join(CLIENT_EXE), format!("binary {i}")).expect("write");
        let dir = launcher::install(&cfg, id, &mut |_| {}).expect("install");
        assert_eq!(dir, cfg.versions().join(id));
        assert_eq!(launcher::installed(&cfg).as_deref(), Some(*id));
        assert!(dir.join("mods/core/mod.toml").is_file(), "mods copied");
        assert!(dir.join("builds/classic.toml").is_file(), "builds copied");
        assert_eq!(
            std::fs::read_to_string(dir.join(CLIENT_EXE)).expect("read"),
            format!("binary {i}")
        );
        // Distinct modification times for the pruning order.
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut left: Vec<String> = std::fs::read_dir(cfg.versions())
        .expect("versions")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["bbb", "ccc"], "the current and the one before");

    // A status whose local commit is the installed one needs no build.
    let s = launcher::check(&cfg).expect("check");
    assert!(s.needs_build(), "HEAD is not ccc");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn settings_round_trip() {
    let root = temp("cfg");
    let cfg = Config {
        repo: root.join("repo"),
        branch: "autopilot".to_owned(),
        home: root.join("home"),
        machine: "test".to_owned(),
        auto_push: false,
    };
    cfg.save().expect("save");
    assert_eq!(Config::load_or_default(&cfg.home), cfg);
    let _ = std::fs::remove_dir_all(root);
}
