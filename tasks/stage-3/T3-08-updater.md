# T3-08. Updater: signed updates with rollback

- **Status:** needs-owner (cloud part done 2026-12-26)
- **Depends on:** T1-13
- **Owner:** agent (cloud) + owner (release hosting, signing key)

## Goal

The `updater` binary of [client-menu-and-updater.md](../../docs/architecture/client-menu-and-updater.md) (ADR-0010).

## Deliverables

- Signed version manifest, download with SHA-256 check, `zstd --patch-from` deltas with full download as a fallback, atomic switch, rollback, channels.
- A release script that produces the manifest and deltas; tests run against a local directory or local HTTP server.

## Acceptance criteria

- [x] A network drop mid-update leaves the old version starting; a forged manifest is refused (tests).
- [ ] Windows behaviour checked by the owner on the laptop.

## Out of scope

Publishing real releases: nothing public before T0-10 (legal.md).

## Owner steps

Commands: "Publishing (owner)" in [client-menu-and-updater.md](../../docs/architecture/client-menu-and-updater.md). Report: [t3-08-updater.md](../../task-reports/t3-08-updater.md).

1. Choose where releases will be hosted (a static HTTPS folder). Nothing public before T0-10.
2. Make the real signing key with `make-release keygen`, outside the repository, and keep a backup: without it installed updaters accept no further update.
3. On the laptop (Windows): build the updater with a throwaway key, publish two versions to a local folder, and check that
   - the first install and the update work (`updater --source <folder>`);
   - a network drop or a killed updater mid-update leaves the game starting;
   - a version whose client fails at start is rolled back;
   - `updater.exe` replaces itself on the second start;
   - the console window after the game has started is acceptable;
   - an HTTPS download from the chosen host works (the updater trusts the Windows certificate store).
