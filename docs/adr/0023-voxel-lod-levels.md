# 0023. Voxel LOD levels 1–4 built by the server from real columns

Status: Accepted (owner, 2026-12-11), with open question 27 answered: the server generates the world for the voxel LOD rings first and serves every player from memory (decision 6).

## Context

- **The far view today is 2.5D** (T1-28 … T1-43, `docs/architecture/lod.md`). Height tiles hold one height and one top block per sample, so the far view has no overhangs, cliffs under ledges, arches, bridges, cave mouths or tree trunks. Since T1-43, edits show only as a changed surface.
- **The owner asked for real 3D shapes** far away (2026-12-07, [Voxy review](../research/voxy-review-2026-12-07.md)): "hierarchical voxelization and mipmapping". Our own first LOD design already was this (`lod.md`, "Model": LOD *n* is a 16³ palette section of 2ⁿ-block voxels). The height tiles were the quick way to 256–1024 chunks.
- **ADR-0011 holds:** the server computes LOD, and the client never generates terrain (it has no seed).
- **Measured for this ADR** (`lod` example `voxel_lod_size`, the reference mip below, 1,024 columns = 512 × 512 blocks, seed 7, cloud VM 4 vCPU, release, one run per build; VM numbers):

| | `classic` | `classic_plus` |
| --- | --- | --- |
| Columns: palette memory / zstd per column | 11.1 MiB / 1.6 KiB | 10.6 MiB / 1.5 KiB |
| Level 1 sections (32³ blocks) / bytes each, zstd | 1,276 / 304 | 1,202 / 299 |
| Level 2 (64³) | 192 / 336 | 178 / 299 |
| Level 3 (128³) | 32 / 293 | 32 / 244 |
| Level 4 (256³) | 4 / 273 | 4 / 219 |
| Levels 1–4, memory | 1.95 MiB, **17.5 %** of the columns | 1.85 MiB, **17.5 %** |
| Levels 1–4, zstd | 0.44 MiB, 28 % of the columns | 0.40 MiB, 26 % |
| **Per 1,000 columns** | **1.90 MiB memory, 0.43 MiB zstd** | **1.81 MiB, 0.39 MiB** |
| One mip step (a whole section), p50 | 0.08–0.38 ms | 0.13–0.38 ms |
| One edit, 4 ancestors rebuilt whole | p50 0.83–1.41 ms (two runs) | p50 0.91 ms |
| **One edit, one voxel per level** (1,000 edits) | **p50 0.93 µs, p99 2.3 µs** | **p50 1.4 µs, p99 3.2 µs** |

  The zstd share is higher than the memory share because each LOD section is compressed alone, while a column is compressed whole. That is the unit the wire and the cache use. Generation is fast enough to matter for decision 6: 1,024 columns took 0.1–0.2 s on 4 threads (`performance-budgets.md`: 64 columns 6–8 ms).

## Decision

1. **Levels and format.**
   - Level *n* (1–4) is a 16³ section of voxels 2ⁿ blocks wide, so a section covers (16·2ⁿ)³ blocks: 32³ … 256³.
   - The format is the world's palette `Section`, with the same encoding. The client meshes these sections with the same cubic mesher, scaled by 2ⁿ.
   - Key: dimension, level, and section x, y, z, with y counted from the world bottom.
   - Level 1 is built from the 2 × 2 × 2 world sections under it; level *n* from the 8 level-*n − 1* sections under it. It is never built from blocks directly above level 1.
2. **The mip rule** (`lod::voxel`, tested: thin wall, trunk, floating block, overhang, grass over dirt, water surface, canopy).
   - **Classes.** Each state is classed from the registry, so the engine still knows no block names: air; *blended* (render layer translucent: water); *cut-out* (other non-opaque blocks: leaves, glass); *opaque*.
   - **Opaque voxel.** A voxel is opaque when at least **2 of its 8 children are opaque at level 1**, or **4 of 8 at levels 2–4**.
     - With 2 at level 1, a one-block trunk or pillar survives level 1.
     - With 4 above it, a one-voxel wall or floor survives every level, but single voxels and trunks fade out instead of swelling to 2ⁿ blocks.
   - **Not opaque but filled.** With at least 4 non-air children, the voxel takes the class with the most children (ties: opaque, cut-out, blended). Otherwise it is air.
   - **State.** The most frequent state of the chosen class, counting the upper four children first when they hold any. So a hill stays grass, not the dirt under it.
3. **Light and color.**
   - Light stays on the client (ADR-0011). LOD sections are lit cheaply when meshed: sky light from the top-down exposure of each voxel within the level's stack, and no BFS.
   - Block light comes from an **emitter list** sent with each section: voxels whose children hold an emitter, with the strongest emission. Far torches and lava therefore still glow, although the mip rule would drop the torch block itself.
   - Colors are T1-33's per-face averages now. Per-face texture mips come with T1-44.
4. **Edits are kept current one voxel per level.**
   - An edit changes one voxel of each ancestor, so the server recomputes only that voxel at each of the 4 levels (`lod::voxel::remip_at`, checked against a full `mip` after 500 random edits). It can stop at the first level where the voxel did not change (the measurement below always does all four).
   - Cost: about 1–3 µs per edit, against the ≤ 1 ms per edit target of `lod.md`. Rebuilding whole sections (0.8–1.4 ms) is not needed.
   - Clients learn of changed sections through `LodChanged`, which is batched at most once a second as in T1-43, now with section keys.
5. **Protocol.**
   - `ClientEvent::LodSectionRequest` (at most 32 keys) and `ChunkStream::LodSection`: zstd of the section's encoding plus the emitter list, at most 64 KiB. The stream has the lowest priority, as tiles do.
   - Protocol version bump. The client caches the sections like tiles (T1-60 `far_cache`, a second kind of file).
6. **Coverage: only what exists, the height tiles everywhere else.**
   - The server builds voxel sections only from **generated** columns. A section is served only when all columns under it are generated: 2 × 2 columns at level 1, 16 × 16 at level 4.
   - Around the player, level *n* covers from 2ⁿ⁻¹·D0 to 2ⁿ·D0 (D0: the full-data distance), which is the same ring rule as the tiles. Height tiles draw beyond level 4 and wherever a voxel section is missing.
   - **One owner per area:** within a tile-level-2 square (256 × 256 blocks, the footprint of a level-4 section), the client draws voxel sections when it has the ones the rings ask for, and tiles otherwise. This needs no double drawing and no gap.
   - **Generated ahead, served from memory** (owner, 2026-12-11, [open question 27](../open-questions.md)). The server generates the columns of the voxel LOD rings in the background, at a priority below every column a player needs for play. With D0 = 12 chunks, level 4 reaches 192 chunks: about 116,000 columns around a spawn, about 11–23 s of 4 threads at the measured speed and about 180 MB of columns on disk. *Measured on 2026-12-20* (owner's laptop, release, 3 threads): 628 columns per second, so about 3 minutes for those columns and about 45 s for the rings of levels 1–3; the figure above was the pyramid's speed, not the columns' generation. Until that day the server let 8 columns be generated ahead at a time instead of 64, which gave 81 per second. It builds the pyramid as columns arrive, and keeps the **encoded** sections (zstd, about 0.4 MiB per 1,000 columns, about 50 MiB for that disk) in memory. Every player is served from that shared copy; the columns themselves go to disk and are not kept loaded. Players far apart extend the generated area around each of them; the server's memory limit for the encoded pyramid is a setting (default 256 MiB, least recently requested sections dropped and reloaded from `lod_voxels/`).
   - While a ring is not generated yet, height tiles draw there (the rule above), so the far view is never empty.
7. **Server memory and disk.**
   - The pyramid is kept in memory for loaded regions and saved next to the world (`lod_voxels/`, one file per level-4 section).
   - Expected size: about **+18 % of the column memory**, 1.8–1.9 MiB per 1,000 columns, and about **0.4 MiB zstd per 1,000 columns on disk**.
   - When the files are missing, the pyramid is rebuilt from the columns (a mip step is 0.1–0.4 ms with the reference rule; part 2 adds an optimized one checked against it).

## Consequences

- **The far view shows 3D shapes and edits at every voxel level.** Cliffs, overhangs, buildings, and trunks show near (level 1); thin details fade with distance instead of swelling.
- **New server work:**
  - building sections when columns are generated: one level-1 mip (0.2–0.4 ms with the reference rule) per 2 × 2 columns, about 0.05–0.1 ms per column, or 10–30 % of a column's generation (0.3–0.5 ms); the higher levels add an eighth each. The optimized mip of part 2 must cut this;
  - keeping them current on edits (µs);
  - serving and saving them.
- **Client:**
  - a second kind of far geometry, meshed on workers into the same arena (T1-60);
  - the ring and hand-over logic grows.
  - Mesh sizes are not measured yet. Part 2 measures vertices per section and frame time at far view 256, before and after (rule 3).
- **Protocol bump** (version 12). Mods and packs are not affected.
- **The client still never generates terrain**, so no seed leaves the server.

## Alternatives considered

- **Keep 2.5D tiles and add more per sample** (several height layers per sample). This is cheaper, but it still has no arches or trunks, and it is a second geometry model to maintain next to the world's sections.
- **The client voxelizes what it has loaded** (Voxy's ingest). This is simple and needs no server work, but the client loads only 8–32 chunks, so it would only reproduce what the player already sees. Far land would still need the server, and the source of truth would split (ADR-0011).
- **Majority rule at every level** (4 of 8 at level 1 too). Trunks and pillars would vanish at level 1, two blocks per voxel, which is where they matter most.
- **Any-solid rule** (1 of 8). Every thin feature would swell to 2ⁿ blocks: a fence becomes a 16-block wall at level 4.
- **SVDAG and raymarching** (`lod.md`, "Deferred"). No transparency and no cheap edits; research after stage 5.

## References

ADR-0011, ADR-0020 (edits), T1-43 (`LodChanged`), T1-60 (workers, arena, cache), T1-44 (textures); `docs/architecture/lod.md` "Voxel LOD sections (T1-59, design)"; `crates/lod/src/voxel.rs`; `crates/lod/examples/voxel_lod_size.rs`; task `tasks/stage-1/T1-59-voxel-lod-and-mips.md`.
