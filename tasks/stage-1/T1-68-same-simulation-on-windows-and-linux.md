# T1-68. The same simulation on Windows and Linux

- **Status:** needs-owner (the Windows run)
- **Depends on:** T2-03
- **Owner:** agent (cloud) + owner check on Windows

## Goal

`server` test `determinism::scripted_route_matches_the_golden_hash` gave
`0x03e3da37` on the owner's Windows laptop (debug and release) and the golden
`0x170d4d5d` on Linux. A Windows client of a Linux server would simulate
differently (T2-03 forbids it).

## Deliverables

- No platform-dependent float function on the simulation path: `libm` instead
  of the system's math, the same code for client and server.
- A guard against new ones.
- Golden hash updated if it changes on Linux.

## Left for the owner

On the Windows machine run, in debug and in release:

```bash
cargo test -p server --test determinism -- --nocapture
cargo test -p server --release --test determinism -- --nocapture
```

Both must print `route hash 0xcc2f134a`, and
`cargo test -p sim default_profile_trace_is_unchanged` must pass. Then the task is `done`.
