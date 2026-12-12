# T1-65. Launcher: run tests, log every action, push reports to the repository

- **Status:** needs-owner (check: press "Run tests" once on the laptop and see the report on the `test-reports` branch)
- **Depends on:** T1-64 (the launcher)
- **Owner:** agent (cloud); the first real push from the owner's PC is an owner check

## Goal

The owner's PC becomes a test machine that reports back without copy and paste (owner request, 2026-12-11). The launcher:
1. runs the tests;
2. logs every action and error;
3. pushes reports and logs to the repository, where the next cloud session reads them.

## Deliverables

1. **Action log.**
   - Every action and its result goes to `<data>/launcher/logs/launcher-<date>.log`, one line each, with a UTC time: check, update, build, test, benchmark, play, a game exit with its code, and every error with its text.
   - The build's full output goes to its own file per build.
2. **Game output.**
   - Play starts the game with its stdout and stderr written to `logs/game-<time>.log`.
   - A non-zero exit or a crash is logged and marks the run as failed.
3. **Run tests** (a button and `--test`).
   - Runs `cargo test --workspace --no-fail-fast` in the clone.
   - Parses cargo's result lines: binaries, passed, failed, ignored, and the names of failing tests with their output.
   - Writes a Markdown report:
     - the machine: OS, CPU, cores, RAM, GPU adapter name and driver from wgpu;
     - the commit;
     - the time;
     - a summary table;
     - the failures;
     - the raw log next to it.
4. **Push reports.**
   - Reports and logs go to the branch **`test-reports`**, in a separate worktree (`<data>/launcher/reports`), so the clone the game is built from never gets local commits. The launcher only fast-forwards, and must stay able to.
   - Layout: `reports/<machine>/<UTC time>-<kind>/` with `report.md` plus logs. `<machine>` is a name the owner sets in the launcher, "laptop" by default, never the host name.
   - One commit per report, then `git pull --rebase` and `git push origin test-reports`.
   - A push that fails (no credentials, offline) keeps the commit locally and retries on the next push. The window says why.
   - A setting "Push reports automatically": after a test run, a benchmark (T1-66), a failed build and a game crash. Default on.
   - A button "Push now".
5. **Privacy.**
   - Reports carry no user name, e-mail, host name or home path. Paths are shown relative to the clone or as `<data>`.
   - A test checks that a report contains none of them.
6. **Sessions read reports.** `tasks/autopilot/README.md` gets a step: at the start of a session, `git fetch origin test-reports` and read the reports newer than the last one listed in `test-reports/INDEX.md`.
7. **Tests.**
   - Against temporary repositories: the worktree is created, a report is pushed to a bare origin, a rejected push is kept and retried, nothing is committed in the game clone.
   - The cargo-output parser on recorded samples.
   - The privacy check.
8. **Docs:** `client-menu-and-updater.md` ("Developer launcher"), the task report.

## Out of scope

- **SSH into the owner's PC** (the owner's alternative, 2026-12-11). It needs a key to a home machine, a reachable address and an open port: credentials and hardware access that `AGENTS.md` keeps with the owner. The pushed reports and the test mode (T1-66) give the same numbers and screenshots without it. If the owner still wants SSH later, that is a decision and a separate task.
