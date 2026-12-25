//! T2-09 smoke test: the exit harness starts its server process, measures a
//! tiny load run and writes the report.

#![cfg(feature = "singleplayer")]

use std::process::Command;

#[test]
fn a_tiny_run_writes_the_report() {
    let dir = std::env::temp_dir().join(format!("client-stage2-exit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let status = Command::new(env!("CARGO_BIN_EXE_stage2-exit"))
        .args(["--count", "4", "--groups", "1", "--warmup", "2"])
        .args(["--seconds", "5", "--runs", "1", "--capacity", "none"])
        .arg("--out")
        .arg(&dir)
        .status()
        .expect("harness");
    assert!(status.success());
    let text = std::fs::read_to_string(dir.join("summary.md")).expect("summary");
    assert!(text.contains("Verdict: TRIAL"), "{text}");
    assert!(dir.join("run-1-bots.csv").exists());
    let _ = std::fs::remove_dir_all(dir);
}
