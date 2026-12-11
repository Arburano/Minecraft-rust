# T1-65. Launcher: run tests, log every action, push reports

## What was done

The owner's PC can now act as a test machine that reports back to the repository without copy and paste (owner request, 2026-12-11).

- **Action log** (`crates/launcher/src/logbook.rs`): every button, command-line action, result and error is one line in `<data>/launcher/logs/launcher-YYYY-MM-DD.log` with a UTC time. UTC dates come from a small civil-from-days conversion (no time crate). The game's output of each run goes to `logs/game-<time>.log` and each build's output to `logs/build-<time>.log`. The newest ten of each kind are kept.
- **Run tests** (`testrun.rs`, a button and `--test`): `cargo test --workspace --no-fail-fast`, output shown live; the parser counts binaries, passed, failed and ignored tests, collects each failing test's output (up to 60 lines), the failing binaries and compile errors. It does not rely on the order of stdout and stderr lines.
- **Reports** (`reports.rs`): a report folder `reports/<machine>/<time>-<kind>/` with `report.md` and the whole log, one `INDEX.md` line per report, and copies of the action logs. Kinds so far: `tests`, `build-failed`, `crash`, `logs` (`bench` comes with T1-66). The report header has the OS, CPU, cores, memory, the GPU adapter from wgpu (from the window's own adapter; from `enumerate_adapters` on the command line), Rust, the commit and the branch.
- **Pushing:** the reports live on the branch `test-reports`, committed in a second clone at `<data>/launcher/reports`, so the game clone never gets a commit and updates stay fast-forward. The branch is started as an orphan when origin has none. A push fetches, rebases (no conflicts: each machine has its own folder) and pushes; a failed push keeps the commit for the next push. "Push reports automatically" (default on) pushes after a test run, a failed build and a game crash; "Push reports and logs" and `--push` push by hand.
- **Privacy:** every text is scrubbed before it is written: repository path, launcher folder, data folder, home folder, user name, host name, git `user.name` and `user.email`. Names are replaced as whole words only, so a user `max` does not turn `max_frame` into `<user>_frame`.
- **Window:** new fields "Machine name in reports" and "Push reports automatically", buttons "Run tests" and "Push reports and logs", and the last test result next to them. Screenshot taken under Xvfb in the cloud VM: the controls render and the action log gets its lines.
- **Autopilot:** `tasks/autopilot/README.md` now starts every session with reading `origin/test-reports`.
- **Docs:** `docs/architecture/client-menu-and-updater.md` ("Action log and reports").

**Tests** (`cargo test -p launcher`, cloud VM): 7 unit tests (UTC dates, log lines, log pruning, two `cargo test` output samples, scrubber, names), 5 existing git tests, and 4 new integration tests in `tests/reports.rs` against a bare origin:
- the branch is started and pushed, the game clone stays on the same commit, clean, on `main`;
- a push refused by a `pre-receive` hook is kept and goes with the next push;
- two machines push side by side (the second rebases);
- no repository path, launcher path, git name or e-mail reaches the pushed files.

`RUSTFLAGS="-D warnings" cargo clippy -p launcher --all-targets`, `cargo fmt --all --check` and `cargo check -p launcher --target x86_64-pc-windows-gnu` pass.

## What went wrong

- The integration tests found a real bug: two reports filed in the same second got the same folder and the second overwrote the first. Folders now get a `-2`, `-3`, … suffix.
- The first scrubber replaced user and host names anywhere in the text; it now replaces them as whole words.
- The first draft of the docs promised "ten days of logs" before any pruning existed; pruning was then added (newest ten files of each kind) and the docs say that.

## Issues encountered

- **Not run for real yet:** a whole `launcher --test` run and a real push to `origin/test-reports` were not done from the cloud VM. The cloud session must not push to a branch other than its own, and the first real push should be the owner's, with their own git credentials. That is the owner check of this task: press "Run tests" once on the laptop and see the report on the `test-reports` branch.
- **Deviations from the task file:** a second clone instead of a `git worktree` (the same effect, and simpler on Windows); `INDEX.md` is per machine (`reports/<machine>/INDEX.md`), not one at the branch root, so two machines never edit the same file; the "Push now" button is called "Push reports and logs".
- **Commit identity:** the report commits use the owner's git identity when it is set, as any push to the repository does; the scrubber cleans the files and the commit message, not the commit author.
- **SSH** stays out of scope (credentials and hardware access); the test mode (T1-66) is the alternative and is next in the queue.
