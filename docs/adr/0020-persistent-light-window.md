# 0020. Persistent light window around edits

Status: Accepted (owner, 2026-12-04: "T1-34 … then item 1 with an ADR").

## Context

- Light is computed on the client (ADR-0011) by a BFS over levels 0–15 (`docs/architecture/lighting.md`). Stored light is packed per section (`Nibbles`). Since T1-16, an edit is relit through a **snapshot** of the 3 × 3 × 3 sections around each edited section: blocks are unpacked, stored light is imported, the border is frozen, the BFS runs, and 27 sections are packed back.
- Measured after T1-16 (laptop, Ryzen 7 3750H, `light` bench `world_light`): a torch placed at the surface costs p50 **≈ 330 µs**, p95 **≈ 520 µs**. The BFS inside it costs a few µs. Almost all the time goes to building and tearing down the snapshot. The T1-16 target was ≤ 100 / 200 µs p95.
- A roof over a 60-block shaft costs p50 **10.9 ms**. The snapshot is only 48 blocks tall, so direct sky down the shaft needs one snapshot per section of the shaft.
- In the owner's question of 2026-12-04, "persistent light grids per region" was the option recommended. A dense grid for a whole region is large. At the High profile's 16 chunks the client holds 33 × 33 columns of 24 sections. Unpacked at one byte per cell for opacity and for each channel's level and source, that is about **5 bytes × 1089 × 24 × 4096 ≈ 535 MB**. With the padding needed for a fixed-offset BFS it comes to about 700 MB. That is not acceptable on the client.
- Edits are local. A player edits where they stand, and almost every edit falls within a few chunks of the previous one.

## Decision

1. **A persistent dense grid follows the edits: the light window.** `LightUpdates` (crate `light`) owns one `LightWindow`. It covers **5 × 5 columns at the full world height**, plus a one-cell sentinel border. The layout is the snapshot's padded layout (y outermost), so the BFS is the same code (`relight_channel`, `propagate_*`, generic over the row width). At the default bounds (y −64..320) the grid is 82 × 82 × 386 cells. That is about **2.6 M cells, ≈ 13 MB**, allocated once.
2. **Edits are relit in the window only in its inner 3 × 3 columns.** A light change travels at most 15 cells, and every inner cell is 16 or more cells from the window's side faces. So the BFS never needs a cell outside the grid, and its fixed point equals fresh lighting. Vertically the grid is the whole world: the layer above it is frozen at sky 15 (open sky), and the layer below is dark. Direct sky down a shaft of any depth is part of the same BFS. After the BFS, only the sections it touched are packed back into `WorldLight`.
3. **Edits elsewhere move the window.** An edit outside the inner 3 × 3 columns recenters the window on that column. Until the window is warm, edits there take the snapshot path of T1-16, which stays as the fallback and as the reference implementation (`LightUpdates::without_window`).
4. **Staying in step through column versions.** `WorldLight` keeps a version counter per column. The counter moves on every write that does not come through the window: insert, remove, unload, decode. The window records the version of each of its columns when it loads it, and after its own exports. It is used only while every one of its 25 columns is at the recorded version. Any other writer, such as initial light, the snapshot path or an unload, makes the window reload that column. Loading unpacks the column's blocks and imports its stored light. Edits that are recorded but not yet relit are reverted to their old properties, newest first, because the stored light belongs to those.
5. **Loading never costs a frame.** At most **3 columns** are loaded per `process` call (`WINDOW_COLUMNS_PER_CALL`), so a recentered window is warm after 9 calls. A column whose light is not ready yet stops the warm-up until it is.
6. **One window, on the client.** The window is part of the client's `LightUpdates` and belongs to no region. The server does not compute block light for players (ADR-0011). Regions (ADR-0008) are untouched. If light moves to the server later, each region gets its own window inside its own area. A window never reads another region.

## Consequences

- **Simpler:**
  - An edit near the player is a BFS on resident data plus a repack of the sections it touched; no snapshot is built.
  - A roof over a deep shaft is one BFS, not one snapshot per section.
  - The same BFS code serves the snapshot, the tall boxes for initial light (T1-34) and the window.
- **Harder:**
  - 13 MB of client memory, allocated once.
  - A second path that must stay exact. The test `window_edits_equal_fresh_lighting_and_the_snapshot_path` compares window edits with fresh lighting and with the snapshot path, over three seeds with shafts, roofs and emitters. It was checked by mutation: skipping the sky-floor update or the revert of pending edits makes it fail.
  - Every writer of `WorldLight` must go through the methods that bump the column version. Code that changes stored light some other way would leave the window stale. Only the crate's own methods write, and the field is private.
- **Numbers:** in the T1-34 report and in `performance-budgets.md` (`light` bench `world_light`, snapshot vs window).
- **Not done:** RGB light, and smooth light with ambient occlusion in the mesher (separate tasks).

## Alternatives considered

- **Dense grids for the whole loaded area or per region.** About 700 MB at 16 chunks, as computed above. Also every streamed column would have to be unpacked into the grid, even where nobody edits.
- **A sparse BFS directly over packed `Nibbles` in the world.** Every cell access becomes a hash lookup plus a nibble unpack. A prototype of the access pattern was already the cost we are removing.
- **A larger snapshot (5 × 5 × 5 sections) built per edit.** Removes the shaft case only partly, and makes every ordinary edit more expensive.
- **A window of 3 × 3 columns, using the whole window.** The outer cells would need light from outside the window. That light is either read from the world, which brings back the snapshot import on every edit, or frozen, which is not exact.
