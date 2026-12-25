# Lighting

Crate: `light`. ADR: 0011.

## Data

- Two 4-bit channels: block light and sky light. `Nibbles` = `Single(u8)` for uniform sections (all sky 15 / all dark 0) or 2,048 bytes.
- Light is stored separately from blocks, under the same `SectionPos` key.

## Who computes it

- The **client** computes light for rendering (the server does not send light — less traffic).
- The **server** computes light only where it affects gameplay (mob spawn, plant growth), lazily, with the same code.
- Same code + same inputs → same result. Test: client light hash = server light hash (T1).

## Algorithm

- Add: a BFS queue from the source, level −1 per step, taking block transparency into account.
- Remove: reverse BFS — clear everything lit by the removed source, collect the boundary with other sources, then refill from the boundary.
- Sky: start from the column's height map, then the same BFS under overhangs and into caves.
- Initial lighting of generated chunks is done in 2×2 column groups so that borders are computed once.
- Light tasks work on a section snapshot (3×3×3 around), and the region applies the result on the next tick. Light reaches ≤ 15 blocks, so with a region buffer of ≥ 1 section it does not leave the region.

## Limits

- A per-tick limit on light updates. The excess (TNT, mass building) is deferred to later ticks; the client temporarily shows the old light.
- Targets: incremental add ≤ 100 µs p95 per edit, removal ≤ 200 µs p95 (T1).

Measured (full recompute, VM): one section 25–45 µs; 3×3×3 sections with 8 torches — 1.4–2.2 ms; sky 3×3×3 — 0.55 ms; 10–35 ns per queue step.

Measured in T0-08 (VM, 4 vCPU Xeon 2.1 GHz, 3 runs; T0-12 corpus with 8 torches per section): incremental add ≤ 3.4 µs p95 (torch), ≤ 0.4 µs p95 (broken block); removal ≤ 16.8 µs p95 (torch), ≤ 5.2 µs p95 (placed block); synthetic worst cases (torch in a dark empty snapshot, cave roof under open sky) ≤ 24.5 µs p95; full recompute of 3×3×3, both channels, ≈ 0.9–1.2 ms p50. Details: [T0-08 report](../../task-reports/t0-08-light-incremental-bfs.md).

## Implementation (T0-08)

- `light::LightNeighborhood` holds a 3×3×3 snapshot (48³ cells) as a padded 50³ grid with a sentinel border of opacity 15, so the BFS steps by constant index offsets. Queues are reused; an edit does not allocate after warm-up.
- Block properties come from the caller as `LightProps { emission, opacity }` (registry data from mods); the engine knows no blocks. Opacity 0 = air/glass, 15 = fully opaque; light entering a block loses `1 + opacity`.
- Both channels solve the same equation: `L(c) = max(src(c), max over neighbors L(n) − 1 − opacity(c))`, clamped at 0, as the least fixed point inside the snapshot (cells outside count as dark). `src` is the emission for block light and 15 for the column's exposed sky run for sky light.
- **Sky run:** a column is open if the heightmap says it is open above the snapshot; inside the snapshot the run is the cells above the topmost block with opacity > 0 (leaves and water stop *direct* sky; light still reaches below them sideways and through them with attenuation). Edits move the run: placing a block in it shortens it (reverse BFS from the lost cells), removing the block that bounded it extends it (BFS from the gained cells).
- **Exactness:** light travels at most 15 blocks, so the **center section** of a snapshot is exact; the outer ring is a boundary approximation recomputed by the neighboring snapshot.
- API: `full_relight`, `relight_add` (changes that cannot darken: emission not lower, opacity not higher — one BFS from the cell; darkening changes are rejected), `relight_remove` / `set_block` (any change: reverse BFS clears what may have depended on the cell, collects the boundary, re-seeds sources, refills), `section_light` (compact `Nibbles` export).
- `light::reference::naive_light` is an independent relaxation (sweeps until stable). A proptest checks incremental = full recompute after every edit and = naive at the start and end of each case.

## Tests

- Torch on a section boundary: the incremental result is bit-for-bit equal to a full recompute.
- Torch removal and a broken block under the sky: bit-for-bit equality with a full recompute.
- Property test: random edits, compared with a naive full BFS.

## World integration (T1-09)

- `light::WorldLight` keeps light per `SectionPos`, apart from the blocks; `encode_column`/`decode_column` give the blob stored in `world::storage::ColumnRecord::light`.
- **Initial lighting** (`light_column`): every section is the exact center of its own snapshot built from the world's blocks (neighbors' blocks must be loaded, their light is not needed), so the result does not depend on the order columns are lit in — no seams by construction (tested against a full relight). Shortcuts: an all-opaque non-emitting section is dark; a section with all 27 neighbors empty and every heightmap value of the 3×3 columns at or below its bottom is open sky. This replaces the "2×2 column groups" idea: per-section snapshots make borders exact without grouping.
- **Edits** (`LightUpdates`): edits are recorded with the block's light properties before the edit and processed a limited number of sections per call (`max_sections`, the per-tick limit); the rest waits and the client shows the old light. Per section: a snapshot with the stored light imported and the surrounding one-cell layer **frozen** at the world's light; every still-pending edit inside it reverted to its old properties (so the stored light matches the blocks); this section's edits applied incrementally; only touched sections exported. Highest sections are processed first, so no pending edit lies above a snapshot. A pass that fails (a column it needs is not loaded or not lit) keeps its edits and is retried once any light has been stored or dropped; meanwhile edits within two columns of it wait and the others go on (T1-70). The client logs the error.
- **Direct sky is not limited to 15 blocks:** a block placed over a deep shaft darkens it all the way down, so a pass checks how far down a column's direct-sky run moved (see T1-16 below).
- Tests: incremental world edits (3 seeds × 60 random edits, processed one section per "tick") equal a fresh initial lighting of the final world; breaking the roof of a 110-block shaft lights its bottom.
- **Owner decision (2026-11-22):** the world-path cost below is accepted for stage 1; [T1-16](../../tasks/stage-1/T1-16-light-fast-world-path.md) replaces it with a faster algorithm later, on the condition that the look and feel do not change.
- **Cost:** see T1-16 below and performance-budgets "Lighting through the world path".

## Faster world path (T1-16)

Same results, bit for bit (every T1-09 equality test unchanged and green, plus new tests below); less work per edit.

- **Box instead of the whole snapshot.** Light changes from an edit reach at most 14 cells. A pass loads blocks, imports stored light and freezes the surrounding layer only for the box of ±15 cells around its section's edits (31³ for one edit instead of 48³). Sections the box covers only partly are read cell by cell; the frozen layer is decoded once per section; the next load clears only the box written before. Exported sections merge the box with the stored light outside it.
- **When direct sky can move.** An edit whose opacity flips (0 ↔ > 0) at or above its column's sky height − 1 extends the box down to the snapshot's bottom. The heightmap counts exactly the blocks with opacity > 0, so no other edit can move a run. If a run nevertheless moves while the box does not reach the bottom, the pass is redone with the box extended to the bottom (a safety net). Either way the box and its frozen layer stay inside the 3 × 3 columns, so no light further away is needed (T1-69).
- **What happens below.** The pass records the lowest local y whose direct-sky source changed (`sky_low`).
  - `sky_low` ≥ 15: nothing reaches the snapshot's bottom; done. The exact bound is 13 (a changed source at row 13 lights the border layer with 15 − 13 − 1 − 1 = 0 at best), and the rule keeps a margin of 2.
  - 1 ≤ `sky_low` < 15: the run ends inside the snapshot. Only a slab ±15 cells around the snapshot's bottom `B` can be wrong:
    - rows from `B + 14` up are exact, because the stale bottom border reaches 14 rows at most;
    - nothing below `B − 14` changes.
    
    The slab is recomputed from scratch for sky only (block light is unchanged below the pass's section), with its top face frozen at the exact new light and its other faces at the unchanged world light.
  - `sky_low` = 0: the run reaches the bottom and may continue to any depth. The 9 sections of each level below are recomputed as exact centers of their own snapshots, sky only, in parallel (rayon, one reusable snapshot per thread), until a whole level is unchanged.
- **Full relights queue only useful sources:** a source is queued only if it can raise a neighbor, which skips most open-sky cells.
- **Bug fixed on the way:** a decrease that reached the snapshot's bottom border made the BFS step outside the grid and panic. The new sky tests found it; neighbors outside the grid are now skipped.
- **Tests:**
  - `sky_edits_at_section_borders_equal_fresh_lighting`: 5 seeds, shafts of random depth, rooms and tunnels below them, roofs on section border rows, random batch sizes.
  - `roof_over_a_shallow_run_darkens_below_the_snapshot`: runs ending 1, 5 and 12 rows above the bottom.
  
  Both fail if the `sky_low` threshold drops to 12, if the box margin drops to 12, or if the slab is thinned (bottom at +6 or top at 21).
- **Not done yet (at T1-16):** persistent light grids and a cheaper deep-run pass. Both are covered by the persistent light window of T1-34 below for edits near the player; the snapshot path stays as the fallback.

## Tall boxes for initial light (T1-34)

Initial light of a column (`light_column`) used to light every section that needed a BFS as the exact center of its own 3 × 3 × 3 snapshot: 27 sections loaded and 48³ cells relit per section, with neighbors loaded and relit again and again.

- **Open sky without a BFS.** A section at or above the column's own highest block, with no emitter in the 3 × 3 sections around it, is lit as open sky directly. This joins the earlier shortcuts: opaque sections, and sections buried under sky cover with no emitter (T1-31).
- **One box per run.** The remaining sections are grouped into runs, merging runs whose gap is at most 3 sections. Each run is lit in one box: the 3 × 3 columns around it, from one section below the run to one section above (`column::light_run`). Every section of the run is 16 or more cells from the box's faces, and light travels at most 15 cells, so the result is the same as with per-section snapshots, bit for bit. The work is `(k + 2) · 16 · 48²` cells instead of `k · 48³`.
- Direct sky in the box: a column whose heightmap is at or below the box top is a source from the top down to its first block with opacity > 0, as in a snapshot. Above the world counts as air and below it as opaque.
- The grids are thread-local and reused, so after warm-up a box allocates only if it is taller than any before on its thread.
- **Tests:** every equality test between the shortcuts and the full BFS (`buried_shortcut_matches_full_relight_at_full_height` and the T1-09 tests) is unchanged and green.

## Persistent light window (T1-34, ADR-0020)

A dense grid of **5 × 5 columns at the full world height** stays resident in `LightUpdates` between edits. At the default bounds it is 82 × 82 × 386 cells, about 13 MB, allocated once.

- **Inner 3 × 3 only.** Edits in the inner 3 × 3 columns are relit in the window. A light change reaches at most 15 cells, and every inner cell is 16 or more cells from the window's side faces, so the window never needs a cell from outside it and its BFS reaches the same fixed point as fresh lighting.
- **Full height.** Above the world is a frozen layer of sky 15 and below it is dark. Direct sky down a shaft of any depth is part of the same BFS; a per-column sky floor (the first cell with opacity > 0 from the top) tells where the source run starts and is updated on each edit.
- **Export.** After the BFS, only the sections it touched are packed back into `WorldLight`.
- **Column versions.** `WorldLight` counts a version per column, bumped by every write: insert, remove, unload, decode. The window remembers the version of every column it loaded and refreshes it after its own exports. It is used only while all 25 versions match. Anything else that relights there (initial light, the snapshot path, an unload) makes it reload that column.
- **Loading.** An edit outside the inner columns recenters the window. Columns are loaded at most 3 per `process` call (`WINDOW_COLUMNS_PER_CALL`), so a recentered window is warm after 9 calls. Until then edits take the snapshot path. Loading a column unpacks its blocks and imports its stored light. Edits recorded but not relit yet are reverted to their old properties, newest first, because the stored light belongs to those.
- **Export of changed cells only (T1-35).** The window records the cells its BFS queues touched, per section. Export writes just those cells into the stored `SectionLight` in place and compacts it; a section with 2,048 or more changed cells, or not stored yet, is packed whole. `cell_export_equals_full_repack` checks it against the full repack. Torch edits went from 147–165 to 71–83 µs p95 on the VM.
- **Reference.** `LightUpdates::without_window()` is the snapshot path alone.
- **Test.** `window_edits_equal_fresh_lighting_and_the_snapshot_path` covers 3 seeds and 80 steps of random edits with torches, glowstone, glass, water, shafts up to 60 deep and roofs. It compares the window to fresh lighting and to the snapshot path, and checks that the edits went through the window. Mutation check: skipping the sky-floor update or the revert of pending edits makes it fail.

## Smooth light and AO (T1-36)

Owner decision 2026-12-05: option (b), in the fragment shader. The mesh, the quad format and greedy merging stay unchanged, and a light change still only updates the light atlas.

- **Smooth light.** Each corner of a face's cell takes the average light of the four cells of the layer in front of the face that meet at that corner, per channel. This is the classic per-vertex scheme. The fragment blends the four corners bilinearly. This needs 9 cell reads (`light_at`) per fragment instead of 1.
- **Ambient occlusion.** Each corner gets a level from 0 to 3 from its two side cells and its diagonal cell. Both sides covered gives 0; otherwise the level is 3 minus the number of covered cells. Levels map to brightness through `AO_CURVE` = 0.55 / 0.7 / 0.85 / 1.0. The engine multiplies the lit color by the blended factor before the fog.
- **"Covered" without an occupancy volume.** A cell of the front layer counts as covered when both its light levels are 0 while the face's own front cell has 2 or more. An open cell next to it would have at least 1. This needs no new GPU data: the atlas stays `R8Uint` at 32 MB. Covered cells are left out of the light average, and a corner whose two sides are both covered ignores its diagonal.
  - In the dark (front cell below 2) there is no occlusion; such faces are near black anyway.
  - Blocks that let light through (leaves, glass, water) do not occlude.
  - A true occupancy volume, for example for occluding leaves, would be a later change to the atlas format.
- **Setting.** "Smooth lighting" and, since T1-48, "Ambient occlusion" are separate switches on the Advanced graphics page. Both are off on the Low profile and on otherwise, and apply at once (`TerrainRenderer::set_smooth_light` and `set_ambient_occlusion`, flags 1 and 2 of `camera.fog.z`; brightness in `camera.fog.w`). The renderer's default is off, so the reference scene's original golden images are unchanged.
- **Test.** `smooth_light_has_its_own_golden_images` (`render` crate, lavapipe) renders every reference camera with and without smooth light. Smooth light must change the picture, and each camera is compared with its own `smooth-*` golden image.
- **Not measured yet:** the frame cost on a real GPU (9 reads instead of 1 per fragment). It is a laptop check.


## Dynamic light (T1-54, design)

Light from sources that move. It is a renderer effect only: block light, its BFS and the server stay as they are (ADR-0011), so it never changes spawning, growth or what a mob sees. No ADR is needed for that; letting mods declare sources would go through the WIT contract (ADR-0006).

| Category | Examples | Switch |
| --- | --- | --- |
| Held items | torches | yes |
| Worn items | helmets with lamps | yes |
| Lanterns and dropped items | lit items in the world | yes |
| Decorative creatures | glow for looks only | yes |
| Mechanic | a creature whose main mechanic is its light | no: cheap mode at least ([open question 25](../open-questions.md)) |

- **Path to the renderer (not built).** Each frame the client gathers the sources near the camera (position, radius, color, category), drops the disabled categories, keeps the nearest *N* (32 as a first value, not measured) and writes them to a small uniform buffer. The terrain and entity fragment shaders add their light to the sampled block light by `max`, so light never stacks past a torch.
- **Cheap:** linear falloff, no shadowing, positions updated at the tick rate. **Smooth:** smooth falloff, positions interpolated between ticks. Neither casts shadows: light passes through walls within its radius, which is the price of not touching the light volume.
- **Cost:** per fragment it grows with *N*; nothing is meshed or relit. A tile or cluster list would be the next step if a benchmark asks for it.
- **Settings (built).** The "Dynamic light" page: quality (off / cheap / smooth) and a switch per category. Weak PC sets the quality to off. Shader-pack passes with `when = "dynamic_light"` run unless the quality is off (ADR-0021).
