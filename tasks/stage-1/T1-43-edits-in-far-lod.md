# T1-43. Edits in the far LOD

- **Status:** done (2026-12-07, cloud autopilot)
- **Depends on:** — (follow-up of T1-28)
- **Owner:** agent (cloud autopilot)

## Goal

Buildings and other edits show in the far LOD: the server's tiles reflect the real, edited world instead of only the generator (`docs/architecture/lod.md`), and clients holding a changed tile get the new one.

## Design

Written first in [`lod.md`, "Edits in the far LOD (T1-43, design)"](../../docs/architecture/lod.md). In short: the server keeps the surface (top non-air block per block column) of every edited column; tile samples in edited columns come from it; an edit drops the 5 tiles over the column from the shared cache; the world thread announces dirtied tiles at most once a second with `ServerEvent::LodChanged` (protocol version 10); `FarView` asks again for the listed tiles it shows and keeps the old mesh until the new one is meshed; surfaces are saved per dimension and read at start. Height tiles stay the LOD format (the voxel rings stay a later step), so no ADR is needed: ADR-0011 (LOD from the server) holds.

## Deliverables

- `server::lod`: `ColumnSurface::{of, top}`, `tiles_over`, `LodService::{column_edited, edited_columns, save_edits, load_edits}`, `encode_edited_tile`; an edit epoch keeps workers that started before an edit from caching stale bytes.
- `server::game::World`: `set_lod` (reads `<world>/lod/<dimension>.surfaces`), surfaces handed over in `exchange` for every edited column, `LodChanged` sent every 20 ticks when tiles are dirty, surfaces saved with the autosave and at shutdown. `Server::start` creates the LOD service before the worlds and hands it to each.
- `protocol`: `ServerEvent::LodChanged { dimension, tiles }`, `MAX_LOD_CHANGED = 1024`, `PROTOCOL_VERSION = 10` (golden `header.bin` regenerated).
- `client`: `RemoteEvent::LodChanged`, `FarView::stale`.
- Docs: `lod.md`, `networking-protocol.md`.
- Report: [task-reports/t1-43-edits-in-far-lod.md](../../task-reports/t1-43-edits-in-far-lod.md).

## Exit checks

- `server` unit tests: `edited_columns_show_in_their_tiles` (edited samples from the surface, others unchanged, cache dropped, save/load across a restart, malformed file refused), `a_column_surface_matches_a_scan_of_every_block` (reference scan of 3 generated columns).
- `client` unit test `stale_tiles_are_asked_again_without_a_hole`; integration test `far_lod::an_edit_refreshes_the_tile_over_it` (embedded server, real edit, tile re-meshed, never removed).
- `protocol` test `lod_changed_round_trips_and_is_bounded`; golden header for version 10.
