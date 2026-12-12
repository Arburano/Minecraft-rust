# Autopilot: hourly agent sessions

An agent session starts every hour, takes one task from [`queue.md`](queue.md), and works on it. Every session works on **one branch, `autopilot`**. The owner merges it into `main` through one standing pull request. These rules keep sessions from overwriting each other.

## The branch

- All work goes to `autopilot`. Never push to `main` or to any other branch, and never force-push.
- At the start of a session:
  ```bash
  git fetch origin autopilot main
  git checkout -B autopilot origin/autopilot
  git merge --no-edit origin/main
  ```
  If the merge conflicts outside `tasks/autopilot/queue.md`, abort it (`git merge --abort`). Work without it, and add a line under "Notes for the owner" in `queue.md`.
- **Before every push:** `git pull --rebase origin autopilot`, then `git push origin autopilot`. Your own commits are not yet shared, so rebasing them is fine.
- If the rebase conflicts in `queue.md`, keep both sides' rows. Each session only changes the rows of its own task.
- If one open pull request from `autopilot` to `main` does not exist, open it: title "Autopilot: hourly tasks", body listing the tasks done. Never merge it; the owner does.

## Claiming a task (the lock)

Only one session works at a time. `queue.md` is the lock.

1. If a row has status `in-progress` and its "Updated (UTC)" is **less than 75 minutes ago**, another session is running. Stop and change nothing.
2. If a row is `in-progress` but older than 75 minutes, its session died or ran out of time. Take it over: read its "Next step" and its commits, and continue.
3. Otherwise take the first `todo` row, top to bottom, whose "Depends on" rows are all **met**. A dependency is met when it is `done`, or `needs-owner` with only an owner *check* left (a look, a feel review, laptop numbers): its code is in, so work can build on it. A dependency is **not** met while it waits for an owner *decision* (an ADR that is Proposed, an open question, a design choice named in its "Next step"). (Owner request 2026-12-11, audit: before this rule, look checks blocked T1-44, T1-45 and T1-61 for days.)
4. **Claim before any other work.** In the row, set:
   - Status: `in-progress`;
   - Session: the session link;
   - Updated (UTC): the current time.

   Then commit `autopilot: claim <id>` and push.
5. If the push is rejected, pull with rebase and read the queue again. If someone else claimed meanwhile, go back to step 1.

## Working

- **Check CI first.** Look at the CI result of the newest commit on `autopilot` (`gh api "repos/arburano/minecraft-rust/actions/runs?branch=autopilot&per_page=5"`; a cancelled run means a newer commit came, look at the next finished one). If it is red, fixing it comes before any task: claim nothing else, find the failing step in the job log, fix it, push, and say so in "Notes for the owner". `cargo test --workspace` stops at the first failing test binary, so while CI is red the crates after it are not tested at all. (Audit 2026-12-12: CI was red for 9 pushes in a row, from T1-66 part 1 to T1-59 step 4c, because of one launcher test that needs a git identity; no session noticed.)
- **Read the owner's machine reports first.** `git fetch origin test-reports` and read `reports/*/INDEX.md` there (`git show origin/test-reports:reports/<machine>/INDEX.md`). A failed test, a failed build or a crash newer than the last session is the first thing to fix (a new `todo` row at the top of the queue, or the running task's "Next step"). Logs are under `reports/<machine>/logs/`. (T1-65.)

- Follow `AGENTS.md`:
  - read the docs the task needs;
  - create the task file `tasks/stage-N/<id>-<slug>.md` and add its row in `tasks/README.md`;
  - write code with tests;
  - add a benchmark wherever numbers are involved;
  - update the docs;
  - write the report in `task-reports/`;
  - give honest numbers, marked as VM numbers.
- Commit messages use the format `<id>: <what>`, in English, one logical step per commit.
- Push after every logical step. Each push also refreshes "Updated (UTC)" and "Next step" in your row, so the lock stays fresh and someone can continue the task.
- **Time budget: 50 minutes.** If the task is not finished by then:
  - commit what builds;
  - write a precise "Next step";
  - keep the status `in-progress`;
  - push and stop.

  The next session continues from there.
- **Before `done`:**
  - `cargo fmt --all`;
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`;
  - the tests of the touched crates in release.

  Run long test runs in the background; a single tool call times out after 10 minutes.
- **Finishing:**
  - set the status to `done`;
  - set "Next step" to the report's path;
  - push.

  If time remains, claim the next task.

## When to stop and hand over to the owner

Set the status to `needs-owner`, write the question or the needed check in "Next step", push, and take the next task in these cases:

- the task needs the laptop, a GPU, a playtest or a decision;
- the task would break an `AGENTS.md` rule;
- it needs an ADR change.

A new ADR goes in as "Proposed"; mark the task `needs-owner` until the owner accepts it.

## Statuses

`todo` · `in-progress` · `needs-owner` · `done` · `dropped` (only by the owner)

- `needs-owner` means the session's part is done and the owner is left: a check (look, feel, laptop numbers) or a decision. "Next step" says which. `tasks/README.md` uses the same word, with the owner's part in brackets; it does not say `done` until the owner's part is done too.
- Owner checks that produce numbers or screenshots go through the launcher's test mode once it exists (T1-65, T1-66): the owner runs it, the launcher pushes the report to the `test-reports` branch, and the next session reads it and closes the row.

Only the owner adds, reorders or drops rows. A session may add rows only at the end, as follow-ups it found, with status `todo` and its own id under "Notes for the owner".
