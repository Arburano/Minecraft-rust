# T3-08. Updater: signed updates with rollback

- **Status:** todo
- **Depends on:** T1-13
- **Owner:** agent (cloud) + owner (release hosting, signing key)

## Goal

The `updater` binary of [client-menu-and-updater.md](../../docs/architecture/client-menu-and-updater.md) (ADR-0010).

## Deliverables

- Signed version manifest, download with SHA-256 check, `zstd --patch-from` deltas with full download as a fallback, atomic switch, rollback, channels.
- A release script that produces the manifest and deltas; tests run against a local directory or local HTTP server.

## Acceptance criteria

- [ ] A network drop mid-update leaves the old version starting; a forged manifest is refused (tests).
- [ ] Windows behaviour checked by the owner on the laptop.

## Out of scope

Publishing real releases: nothing public before T0-10 (legal.md).
