# T1-43: Edits in the far LOD

## What was done

- **Design first** in `docs/architecture/lod.md`, "Edits in the far LOD (T1-43, design)". Height tiles stay the LOD format. The server keeps the surface of every edited column, and samples in edited columns come from that surface. No ADR was needed, because ADR-0011 (LOD from the server) holds and neither the pack nor the mod contract changes.
- **`server::lod`**:
  - `ColumnSurface::of` finds the topmost non-air block per block column and skips all-air sections;
  - `tiles_over` lists the one tile per level over a column;
  - `LodService::column_edited` stores the surface, drops the 5 cached tiles and bumps an edit epoch, so a worker that started before the edit does not cache stale bytes;
  - `encode_edited_tile` replaces samples whose point lies in an edited column, canopy included, because the real column has its trees;
  - `save_edits` / `load_edits` use a raw little-endian file per dimension, `<world>/lod/<dimension>.surfaces`, about 1 KiB per column, written through a temporary file.
- **`server::game::World`**:
  - `set_lod` loads the saved surfaces;
  - `exchange` hands the surface of every edited column to the service;
  - dirty tiles go to every player of the dimension in `ServerEvent::LodChanged`, at most once per second (20 ticks);
  - surfaces are saved with the autosave and at shutdown.
  - `Server::start` creates the service before the worlds.
- **`protocol`**: adds `ServerEvent::LodChanged { dimension, tiles }` and `MAX_LOD_CHANGED = 1024`. `PROTOCOL_VERSION` goes 9 → 10, with the golden `header.bin` regenerated.
- **`client`**: adds `RemoteEvent::LodChanged`. `FarView::stale` marks shown tiles. They are requested again, and the old mesh stays until the new one replaces it, so there are no holes.
- **Docs**: `lod.md` and `networking-protocol.md`.
- **Tests**:
  - server: `edited_columns_show_in_their_tiles` and `a_column_surface_matches_a_scan_of_every_block` (reference scan);
  - client: `stale_tiles_are_asked_again_without_a_hole`, and the integration test `far_lod::an_edit_refreshes_the_tile_over_it` (embedded server, a real edit);
  - protocol: `lod_changed_round_trips_and_is_bounded`.
- **Numbers** (cloud VM, 4 vCPU, 1 run each, release; VM numbers):
  - `ColumnSurface::of` on a generated column takes 3.9–19.9 µs;
  - `column_edited` takes 4.4 µs.

## What went wrong

- `LodTileXz` has no `Ord`, so the dirty set is a `HashSet`. I left the protocol type alone.
- I misread the elapsed time once and wrote a future "Updated" time in the queue row. The next push corrected it.

## Issues encountered

- **Point sampling.** A structure narrower than the sample spacing can fall between sample points: 4 blocks at level 1, 64 at level 5. Generator features behave the same way. A follow-up could take the tallest edited block per cell instead.
- **Memory.** Each edited column costs about 1 KiB and is never dropped. A later step can drop surfaces that equal the generator's.
- **No disk-cache key on the client.** The client has no disk cache yet, so it needs no version key.
- **Notifications.** `LodChanged` goes to every player of the dimension, not only to players who hold the tile. The client ignores tiles it does not show.
- **Look check.** A look check on the laptop is optional: build something, walk past the render distance, and the building stays in the far view.
