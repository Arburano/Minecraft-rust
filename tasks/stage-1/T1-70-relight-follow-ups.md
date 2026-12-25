# T1-70. Relight follow-ups and a golden test for the `climate` engine

- **Status:** done
- **Depends on:** T1-69, T1-68
- **Owner:** agent (cloud)

## Goal

Close the follow-ups of the T1-69 and T1-68 reports.

## Deliverables

- A failed relight pass is not lost: its edits are retried, the failure is
  logged.
- A test for the suspected stale opacity of the persistent light window (an
  edit relit by the snapshot path that changes no light); a fix if it fails.
- A golden hash test of the `climate` worldgen engine; no platform libm in it.
