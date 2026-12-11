//! "Run tests" (T1-65): `cargo test --workspace --no-fail-fast` in the clone,
//! and a summary parsed from cargo's output for the report.
//!
//! cargo prints test results on stdout and its own lines (`Running …`,
//! `error: test failed, to rerun pass …`) on stderr. The two pipes are read
//! by separate threads, so their lines may interleave out of order: the
//! parser therefore never relies on which binary a result line follows. It
//! sums the `test result:` lines, collects every `test … FAILED` name with
//! its `---- name stdout ----` block, and lists the binaries cargo names in
//! its rerun hints.

use std::time::Instant;

use crate::{Config, Result, command, stream};

/// One failing test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Its path, e.g. `voxel::tests::a_trunk_survives_level_1_only`.
    pub name: String,
    /// What it printed (the panic message), at most [`MAX_OUTPUT_LINES`].
    pub output: Vec<String>,
}

/// Lines of output kept per failing test.
pub const MAX_OUTPUT_LINES: usize = 60;

/// The summary of a test run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestRun {
    /// Test binaries that reported a result (unit, integration, doc tests).
    pub binaries: usize,
    /// Tests passed, in all binaries.
    pub passed: usize,
    /// Tests failed.
    pub failed: usize,
    /// Tests ignored (GPU-only, laptop-only and so on).
    pub ignored: usize,
    /// Every failing test.
    pub failures: Vec<Failure>,
    /// cargo's rerun hints of failing binaries, e.g. `-p lod --lib`.
    pub failed_binaries: Vec<String>,
    /// Compile errors (`error[E…]`, `error: could not compile …`).
    pub compile_errors: Vec<String>,
    /// cargo exited with success.
    pub ok: bool,
    /// Wall time in seconds.
    pub seconds: f64,
}

fn number_before(text: &str, word: &str) -> usize {
    text.split(';')
        .find_map(|part| {
            let part = part.trim();
            part.strip_suffix(word)
                .and_then(|n| n.trim().rsplit(' ').next())
                .and_then(|n| n.parse().ok())
        })
        .unwrap_or(0)
}

/// Parses cargo's combined output. `ok` is cargo's exit status.
#[must_use]
pub fn parse(raw: &str, ok: bool) -> TestRun {
    let mut run = TestRun {
        ok,
        ..TestRun::default()
    };
    let lines: Vec<&str> = raw.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i].trim_end();
        if let Some(rest) = l.strip_prefix("test result: ") {
            run.binaries += 1;
            run.passed += number_before(rest, "passed");
            run.failed += number_before(rest, "failed");
            run.ignored += number_before(rest, "ignored");
        } else if let Some(name) = l
            .strip_prefix("test ")
            .and_then(|r| r.strip_suffix(" ... FAILED"))
        {
            if !run.failures.iter().any(|f| f.name == name) {
                run.failures.push(Failure {
                    name: name.to_owned(),
                    output: Vec::new(),
                });
            }
        } else if let Some(name) = l
            .strip_prefix("---- ")
            .and_then(|r| r.strip_suffix(" stdout ----"))
        {
            let mut output = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                let o = lines[j];
                if o.starts_with("---- ") || o.trim_end() == "failures:" {
                    break;
                }
                if output.len() < MAX_OUTPUT_LINES {
                    output.push(o.to_owned());
                }
                j += 1;
            }
            while output.last().is_some_and(|o: &String| o.trim().is_empty()) {
                output.pop();
            }
            match run.failures.iter_mut().find(|f| f.name == name) {
                Some(f) => f.output = output,
                None => run.failures.push(Failure {
                    name: name.to_owned(),
                    output,
                }),
            }
            i = j;
            continue;
        } else if let Some(hint) = l
            .strip_prefix("error: test failed, to rerun pass `")
            .and_then(|r| r.strip_suffix('`'))
        {
            run.failed_binaries.push(hint.to_owned());
        } else if (l.starts_with("error[E") || l.starts_with("error: could not compile"))
            && run.compile_errors.len() < 50
        {
            run.compile_errors.push(l.to_owned());
        }
        i += 1;
    }
    run
}

/// Runs the workspace's tests in the clone, sending every output line to
/// `log`, and returns the summary and the raw output.
pub fn run(cfg: &Config, log: &mut dyn FnMut(String)) -> Result<(TestRun, String)> {
    let start = Instant::now();
    let mut raw = String::new();
    let mut c = command("cargo");
    c.current_dir(&cfg.repo)
        .args(["test", "--workspace", "--no-fail-fast"])
        .env("CARGO_TERM_PROGRESS_WHEN", "never")
        .env("CARGO_TERM_COLOR", "never");
    let status = stream(c, "cargo test", &mut |l| {
        raw.push_str(&l);
        raw.push('\n');
        log(l);
    });
    // A failing test is a result, not an error; failing to start cargo is.
    if let Err(e) = &status
        && e.0.starts_with("cannot run")
    {
        return Err(e.clone());
    }
    let mut run = parse(&raw, status.is_ok());
    run.seconds = start.elapsed().as_secs_f64();
    Ok((run, raw))
}

impl TestRun {
    /// One line for the log and the report index.
    #[must_use]
    pub fn headline(&self) -> String {
        if !self.compile_errors.is_empty() {
            format!(
                "tests did not compile ({} errors)",
                self.compile_errors.len()
            )
        } else if self.ok && self.failed == 0 {
            format!(
                "all {} tests passed ({} ignored) in {} binaries, {:.0} s",
                self.passed, self.ignored, self.binaries, self.seconds
            )
        } else {
            format!(
                "{} of {} tests failed ({} ignored), {:.0} s",
                self.failed,
                self.passed + self.failed,
                self.ignored,
                self.seconds
            )
        }
    }

    /// The report body in Markdown (without the machine header).
    #[must_use]
    pub fn markdown(&self) -> String {
        use std::fmt::Write as _;
        let mut s = String::new();
        let _ = writeln!(s, "**Result:** {}\n", self.headline());
        let _ = writeln!(
            s,
            "| Binaries | Passed | Failed | Ignored | Time |\n| --- | --- | --- | --- | --- |\n| {} | {} | {} | {} | {:.0} s |\n",
            self.binaries, self.passed, self.failed, self.ignored, self.seconds
        );
        if !self.compile_errors.is_empty() {
            let _ = writeln!(s, "## Compile errors\n\n```text");
            for e in &self.compile_errors {
                let _ = writeln!(s, "{e}");
            }
            let _ = writeln!(s, "```\n");
        }
        if !self.failed_binaries.is_empty() {
            let _ = writeln!(s, "## Failing binaries\n");
            for b in &self.failed_binaries {
                let _ = writeln!(s, "- `cargo test {b}`");
            }
            let _ = writeln!(s);
        }
        if !self.failures.is_empty() {
            let _ = writeln!(s, "## Failing tests\n");
            for f in &self.failures {
                let _ = writeln!(s, "### `{}`\n\n```text", f.name);
                for o in &f.output {
                    let _ = writeln!(s, "{o}");
                }
                let _ = writeln!(s, "```\n");
            }
        }
        let _ = writeln!(
            s,
            "The full output is in `cargo-test.log` next to this file."
        );
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r"     Running unittests src/lib.rs (target/debug/deps/lod-1a2b)
running 3 tests
test voxel::tests::a ... ok
test voxel::tests::b ... FAILED
test voxel::tests::c ... ignored
     Running tests/git.rs (target/debug/deps/git-3c4d)

failures:

---- voxel::tests::b stdout ----

thread 'voxel::tests::b' panicked at crates/lod/src/voxel.rs:10:5:
assertion `left == right` failed
  left: 1
 right: 2

failures:
    voxel::tests::b

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

error: test failed, to rerun pass `-p lod --lib`
running 5 tests
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s

   Doc-tests lod
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
";

    #[test]
    fn parses_counts_failures_and_rerun_hints() {
        let r = parse(SAMPLE, false);
        assert_eq!((r.binaries, r.passed, r.failed, r.ignored), (3, 6, 1, 1));
        assert_eq!(r.failures.len(), 1);
        let f = &r.failures[0];
        assert_eq!(f.name, "voxel::tests::b");
        assert_eq!(
            f.output.first().map(String::as_str),
            Some(""),
            "the block starts after its header"
        );
        assert!(f.output.iter().any(|o| o.contains("panicked at")));
        assert_eq!(f.output.last().map(String::as_str), Some(" right: 2"));
        assert_eq!(r.failed_binaries, ["-p lod --lib"]);
        assert!(r.headline().starts_with("1 of 7 tests failed"));
        assert!(r.markdown().contains("### `voxel::tests::b`"));
    }

    #[test]
    fn a_clean_run_and_a_compile_error() {
        let r = parse(
            "test result: ok. 4 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1.00s\n",
            true,
        );
        assert!(
            r.headline()
                .starts_with("all 4 tests passed (2 ignored) in 1 binaries")
        );
        let r = parse(
            "error[E0308]: mismatched types\nerror: could not compile `lod` (lib test) due to 1 previous error\n",
            false,
        );
        assert_eq!(r.compile_errors.len(), 2);
        assert!(r.headline().contains("did not compile"));
    }
}
