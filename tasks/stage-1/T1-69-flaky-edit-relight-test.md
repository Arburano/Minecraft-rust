# T1-69. Fix the flaky relight in `client --test edit`

- **Status:** done
- **Depends on:** T1-35
- **Owner:** agent (cloud)

## Goal

`cargo test -p client --test edit` `dig_and_place_keep_meshes_and_light_exact`
failed once at its relight step and passed 19 times after (seen in T1-63).
Find the cause and fix it, or make the failure say what is needed to find it.

## Deliverables

- The cause, a fix and a deterministic regression test in `light`.
- A failure message that names the error and the lit columns.
