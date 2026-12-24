# LOD

Crate: `lod`. ADR: 0011 (light on the client, LOD from the server), 0023 (voxel LOD levels).

## Model

- LOD n is a 16³ voxel section where a voxel = 2ⁿ blocks. A LOD n section covers (16·2ⁿ)³ blocks.
- A LOD voxel is the dominant opaque state in the 2ⁿ cube (with priority for surface blocks so grass does not become dirt). The format is the same palette section, so the mesher, gather, and rendering are the same.
- Rings (clipmap) around the player:

| Ring | Range, chunks | Level |
| --- | --- | --- |
| L0 | 0–12 (full data; 8 on Low, 16 on High) | full sections |
| L1 | 12–24 | LOD1 |
| L2 | 24–48 | LOD2 |
| L3 | 48–64 | LOD3 |

For a 64-chunk target, LOD0–LOD3 are enough. Beyond that is optional on High/Ultra.

## Where LOD comes from

- **The server computes and sends LOD** (PRD §14, No. 1). The client does not generate LOD itself: it would need the world seed, and the seed enables ore-finding cheats.
- The server keeps a LOD pyramid for the generated part of the world (+≈ 14% volume). After a block change, the L1..L3 ancestors are marked dirty and recomputed in batches in `PostTick`/background (target ≤ 1 ms total per edit).
- For the not-yet-generated part of the world, the server can serve LOD from the cheap height and biome map (see worldgen.md) without generating full chunks.
- Until LOD arrives — fog at the edge of the render distance, no holes.

## Client

- Disk LOD cache (key: world + position + level + node version). Re-entering does not re-download.
- LOD meshing with the same mesher (`mesh_lod` 0.6.4 — compare with downsampling + `fast_mesh` in T1).
- LOD light is sky only, baked into the vertex; block light is not visible far away.
- Seams between rings are "skirts" (vertical strips down along the edge). Target: 0 visible holes from 8 viewpoints (screenshot test).
- Dynamic far effects (seasons, snow) are shader parameters, not new geometry.

## Far LOD from height tiles (T1-28, owner request 2026-12-01: up to 256 chunks; T1-31: up to 1024)

The voxel rings above are kept for a later step (LOD of the real, edited world). To see 256 chunks (4,096 blocks) now, far terrain is drawn from **height tiles**:

- A tile is 32 × 32 samples of the land's **surface height and top block**. Level `n` (1–5) samples every `2^(n+1)` blocks: 4, 8, 16, 32, 64, so a tile covers 128, 256, 512, 1,024 or 2,048 blocks.
- **Rings:** level 1 covers from the player to `2·D0` (`D0`: the full-data distance; under the full-data area too since T1-32), and level `n` covers from `2^(n-1)·D0` to `2^n·D0`, up to the LOD distance. A tile belongs to a level if its square reaches into that level's ring. Every ring has about `3π·(D0/4)²` samples, so going from 64 to 256 chunks adds two cheap rings.
- **Source (ADR-0011):** the server samples the generator's 2D pass (`GenContext::surface` plus the beach and sea rules), so LOD matches the full terrain (rivers, mountains, biomes). The client never has the seed. Trees are drawn as canopy since T1-33 (below). Not yet: edits and other structures are not in the tiles.
- **Protocol:** the client asks for tiles (`LodRequest`, nearest first, a few dozen in flight), and the server sends each as a `ChunkStream::Lod` stream (heights and top blocks, zstd).
- **Client:**
  - tiles are meshed on workers: a flat top per sample, walls down to lower neighbors, skirts down at tile edges so rings never show gaps;
  - colors are each block's average top-texture color for tops and average side-texture color for walls (T1-33).
- **Drawing:** a pass before the terrain, with its own projection to the LOD distance and its own depth buffer. The terrain pass then draws over it (painter's order: full data is always nearer), and fog ends at the LOD distance.

### Implementation (T1-28 part 1, 2026-12-01)

- **`lod` crate:**
  - `TileKey`, `ring_tiles` (nearest first; a reference test checks that every point between the full-data distance and 256 chunks is covered by its level's tile);
  - `LodTile::sample`;
  - `mesh_tile`: tops, walls to lower neighbors, skirts two spacings down at the edges. Each level sits `level/2` blocks lower, so a finer level wins where rings overlap.
- **`worldgen`:** `GenContext::top`.
- **Protocol version 7:** `ClientEvent::LodRequest` (at most 32 tiles per message) and `ChunkStream::Lod` (zstd of 1,024 `i16` heights and 1,024 `u16` states).
- **Server (`server::lod::LodService`):**
  - 2 workers and a shared cache of 4,096 encoded tiles;
  - at most 64 LOD streams (tiles and voxel sections) in flight per connection; one more waits for a free slot instead of being dropped (voxel sections leave 16 of the slots to the tiles), since a dropped one would come only when the client asks again;
  - LOD streams get the lowest QUIC priority, after every column.
- **Client:**
  - `client::far::FarView`: rings around the player, at most 48 requests in flight, retries after 10 s, meshing within 1.5 ms per frame, removals when tiles fall out;
  - `textures::lod_colors` (T1-33; was `top_colors`): each block's top face and its four sides, averaged over the 16 × 16 mip in linear light and weighted by alpha;
  - the setting "Far view": off or 32–1024 chunks in steps of 32 (default 128; T1-31). It is off while it does not reach past the render distance, and the slider says so;
  - the debug overlay counts tiles;
  - since T1-60: tiles are meshed on the job pool's background workers (at most 16 at once; the main thread only hands tiles over and collects meshes; without a pool, as in headless sessions, inline within 1.5 ms), and kept in a disk cache (below).
- **Render (`render::far::LodRenderer`):**
  - since T1-60 all far meshes share a few 32 MiB vertex buffers (`render::arena`: best fit, free neighbors merge; a freed range is reused at once, because `queue.write_buffer` is ordered after earlier submissions); each block is bound once and the visible ranges are drawn in order; F3 shows the arena's use, fragmentation and peak. Culled by frustum;
  - its own projection and depth buffer, with reversed depth since T1-32 (near 1, far = far view + 256, `Greater`, cleared to 0): precise from 1 block to 16 km, so tiles can be drawn right next to the player (T1-31 had moved the near plane out to 0.4 × the render distance instead);
  - a ready mask (T1-32): an `R8Uint` 128 × 128 toroidal texture of the columns whose mesh chunks are all ready, around the player's column; the LOD discards fragments over those columns. So a column changes from LOD to real terrain only when the terrain can be drawn, and nothing is empty in between (before, tiles inside the render distance were dropped while the columns were still loading, which showed the sky). Rebuilt when meshes change or the player enters another column (`WorldView::update_ready_mask`);
  - the pass clears the target, and the terrain pass loads it;
  - the depth hand-over (T1-39): a depth-only full-screen pass converts the LOD's depth to the terrain's projection and writes it into the terrain's depth buffer (`LodRenderer::write_terrain_depth`). The terrain pass loads that depth instead of clearing it, so ready terrain behind nearer LOD (a column that is not ready yet) is hidden. Beyond the terrain's far plane and over ready columns the depth stays 1.0;
  - under a version 2 shader pack (T1-31) the graph clears its own targets, so the LOD is drawn after it into the output, only where the graph's scene depth is still 1.0 (`LodRenderer::render_behind`, `GraphRenderer::depth_view`). It is not tone-mapped or jittered by the pack.

  With the far view on, the fog ends at the far view distance, so the terrain edge meets the LOD instead of fading into the sky.
- **Disk cache (T1-60, `client::far_cache`):** every tile from the server is written by its meshing worker: single-player in the world folder (`lod_cache/dim<N>`), servers in the data folder (`servers/<address>/lod_cache/dim<N>`), one zstd file per tile with the block registry's fingerprint. A needed tile that is not shown is read back on a worker and drawn at once. **The server is still asked**, and its copy replaces the cached one, so the cache never keeps an outdated area (edits by others while away), it only removes the wait. Least recently used files go above 256 MiB per world (pruned on a background thread when the session opens).
- **Not yet:**
  - requests are dropped from the queue when the rings move, but a request already sent is not cancelled on the server;
  - the cache does not save requests: tiles are asked for even when cached (a tile version in the protocol would allow skipping unchanged ones).

**Measured** (cloud VM, 4 vCPU; VM numbers, 1 run each):

- T1-60, main-thread time of the far view while meshing all tiles of a far view of 1024 chunks (304 tiles, `client` example `far_mesh_main_thread 1024 3`, 3 runs): inline p50 1.68–1.70 ms per frame, 50–54 ms in total; on 3 workers p50 0.35–0.45 ms, p99 0.48–0.66 ms, 7–12 ms in total (one run had a single 3.1 ms frame); all shown after 505–539 ms inline, 337 ms on workers;
- T1-60, single-player return visit at far view 256 (`client` test `a_return_visit_shows_cached_tiles`, 3 runs): 119–120 tiles drawn from the cache, but the embedded server is so close that all tiles are shown when the player joins either way (129–152 ms); the gain is expected on servers with a round trip (48 tiles in flight per round trip), not measured;

- one level-2 tile is 1,079 bytes on the wire and encodes in 0.62 ms (`server` test);
- far view 64 with 8 chunks of full data: 72 tiles, 0.82 M vertices, all shown 0.52 s after joining (`client` test `far_lod`, release);
- far view 256 around a mountain (`client` example `far_preview`): 192 tiles sampled in 116 ms on one thread, 2.55 M vertices (39 MiB).

### Trees, zoom and colors (T1-33, owner request 2026-12-04)

- **Canopy.** `worldgen::stages::trees_in_column` makes the generator's tree decisions without writing blocks (`TreePlacer` uses it too, so both always agree). `server::lod::encode_tile` draws crowns over the samples:
  - levels 1–3 from the real trees: for each sample cell, the area that 5 × 5 crown squares cover; a cell covered enough takes the tallest crown's top and its leaves. Enough is 50 % at level 1, 35 % at level 2, 20 % from level 3 (seen from afar at a low angle, crowns hide the ground between them);
  - levels 4–5 from the biome's tree density: the expected covered share `1 − e^(−density · 25/256)` against 20 %, leaves at the average crown top. Forests (3 trees per column: 25 %) are canopy, plains (0.2: 2 %) are not.
  - Cost (cloud VM, 4 vCPU, 1 run): 0.9 ms (level 1), 1.0 ms (2), 2.0 ms (3), 0.8 ms (4), 1.0 ms (5) per tile, sampling included (`forests_show_their_canopy_at_every_level`).
- **Zoom.** Holding Alt magnifies the view 4× (the mouse wheel sets 2–16× while held; eased over ≈ 0.15 s; mouse sensitivity divided by the zoom). A tile looks as near as one `zoom` times closer, so tiles that reach into the zoomed view's horizontal cone (half angle × 1.5 for turning) are replaced by their descendants `round(log2 zoom)` levels finer (`lod::refine_in_view`: the descendants cover exactly the parent's square, so nothing new overlaps). Finer tiles are asked for as soon as Alt is down.
- **No holes on a swap.** `FarView` keeps a tile that is no longer needed (zoom, ring change) drawn until every needed tile over its square is shown, for at most 3 s; a tile no needed tile overlaps goes at once.
- **Colors.** Linear-light, alpha-weighted averages (a cut-out leaves texture is the leaves' color, not darkened by its holes), with separate side colors for walls: a grass block's walls are its side texture, not its green top.
- **Textures in the far pass (T1-44, setting "Textures in the far view", off until its look is checked).**
  - The vertex color stays; its alpha byte, unused before, names a *material* (255: none). Vertices stay 16 bytes, so mesh memory is unchanged.
  - A material is one block texture: `client::textures::lod_materials` stores, per texel, its linear-light color over the texture's mean (1 stored as 128, clamped at 2×), with mips down to 1 × 1, from the level of at most 16 × 16. Holes of cut-out textures store 1.
  - The far fragment shader multiplies the face color by the material, one repeat per block, taking the face's axis from the screen derivatives and the mip from the distance. Tint and wall shading stay, because only the ratio is sampled; at distance the ratio is 1 and the picture is the flat-color one.
  - The far renderer keeps its own small array texture (≤ 255 layers × 16² with mips, at most about 350 KiB).
  - Limits: more than 255 far textures leaves the rest flat; a partly tinted face (grass sides) is scaled per channel, not per texel tint.

### Voxel LOD sections (T1-59, design; ADR-0023 accepted 2026-12-11)

The voxel rings of "Model" above, planned in detail for the owner's request of 2026-12-07 (3D shapes far away, [Voxy review](../research/voxy-review-2026-12-07.md)). ADR-0023 accepted by the owner on 2026-12-11; part 2 wires it into the server and client.

- **Sections.** Level *n* (1–4) is a 16³ palette `Section` of 2ⁿ-block voxels. Level 1 is built from the 8 world sections under it, level *n* from the 8 level-*n − 1* sections under it (`lod::voxel::mip`, a reference implementation; `lod::voxel::mip_into` is the optimized one used by the server, checked against it).
- **Mip rule** (`MipRule::PROPOSED`). Classes come from the registry: air, blended (water), cut-out (leaves, glass), opaque.
  - A voxel is opaque with ≥ 2 of 8 opaque children at level 1 (a one-block trunk survives) and ≥ 4 of 8 above it: one-voxel walls and floors survive every level, and thin things fade instead of swelling.
  - Otherwise, with ≥ 4 non-air children, it takes the most common class (ties: opaque, cut-out, blended); else it is air.
  - The state is the most frequent of that class, the upper four children first (grass over dirt stays grass).
  - Unit tests cover: thin wall, trunk, floating block, overhang, grass over dirt, water surface, canopy and sparse leaves.
- **Edits.** One voxel per level is recomputed (`lod::voxel::remip_at`). It matches a full `mip` after 500 random edits (test).
- **Light.** Client-side and cheap: sky light from exposure within the level, plus an emitter list per section (far torches glow).
- **Protocol.** `LodSectionRequest` and `ChunkStream::LodSection`, protocol version 12; changes travel in their own event, `LodSectionsChanged` (section keys), next to the tiles' `LodChanged`. Sections are cached on the client like tiles.
- **Coverage and hand-over.**
  - Only generated columns are voxelized. A section is served when all its columns exist. A complete section that is all air is not kept as a message (there are many): the server remembers every complete section column (level, x, z) and answers a request for one of its all-air sections with an empty section (`VoxelLodService::empty`, step 5b). So a client tells air from "not generated yet" and hands a square over from tiles to sections only once every section it asked for is answered. Not saved: after a restart a column counts as complete again once its columns arrived again (generation ahead, a player walking there, or the refill after an edit).
  - Level *n* rings follow the tile rule (2ⁿ⁻¹·D0 … 2ⁿ·D0). Tiles draw beyond level 4 and wherever voxel sections are missing, with one owner per 256 × 256 square.
  - The server generates the rings ahead, in the background, and serves every player from the encoded sections kept in memory (owner, 2026-12-11, open question 27).
- **Measured** (`lod` example `voxel_lod_size`, 1,024 columns, seed 7, cloud VM 4 vCPU, release; VM numbers, one run per build, two for `classic`'s timings):
  - Levels 1–4 take **17.5 %** of the columns' palette memory: 1.81–1.90 MiB per 1,000 columns. Compressed with zstd they take 0.39–0.43 MiB per 1,000 columns (26–28 %, each section compressed alone), 219–336 bytes per section.
  - Reference mip step: 0.08–0.38 ms per section.
  - Optimized mip step (`mip_into`, part 2: a class table, counters instead of lists, no allocation, missing and uniform children in one step): **p50 0.03–0.06 ms** per section, the same result on every generated section of both builds; level 1 on the `lod` bench `voxel_mip`: 194 → 48 µs per section (4.0×).
  - One edit: 4 whole ancestors rebuilt take 0.83–1.41 ms; one voxel per level takes **p50 0.9–1.4 µs, p99 2.3–3.2 µs**.
  - **The pyramid** (`lod::pyramid::Pyramid`, part 2): levels 1–4 of one dimension as palette sections, fed whole columns and edited sections. A voxel depends only on the child under it, so a column or an edit redoes one octant per level (`lod::voxel::mip_octant`) and stops where nothing changed; the result equals building every level whole (tests, and every section of 1,024 generated columns of both builds). Completeness is counted per footprint (2ⁿ × 2ⁿ columns). Cost on the VM: **0.14 ms per column** in batches of 64 columns (0.28–0.31 ms p50 one column at a time: every ancestor is unpacked and packed per call); one edited section **p50 15–17 µs, p99 40–50 µs**.
  - **On the server** (`server::voxel_lod::VoxelLodService`, part 2): one low-priority thread owns a pyramid per dimension. The worlds send it every column that arrives (loaded or generated) and every edited column; batches queued meanwhile go in together. It keeps the ready `ChunkStream::LodSection` message of every complete section that holds a block or an emitter (every player gets the same bytes) and, per dimension, the list of changed complete sections, which the world sends once a second as `LodSectionsChanged`. Emitters are indexed apart from the pyramid: the emitting blocks of each column, and per section the strongest emission under each voxel, recomputed for the section columns above a changed column. Generation ahead (`ServerConfig::voxel_lod_ahead`; on by default since the client draws sections, step 5d: `VOXEL_LOD_AHEAD_AUTO` is 16 times the view distance and at most 12 chunks of it, `voxel_lod::ahead_radius`, so 192 columns for a view of 12 or more; 0 turns it off, as tests that are not about it do). In the overworld it covers the spawn and each player; in every other dimension only the players in it (`World::set_voxel_lod_ahead_around_players`): a player arrives there where they were or above the same x and z, never at the spawn, and rings around an empty dimension's spawn would be a second generated area the size of the overworld's that nobody sees, on a job pool whose threads have the same OS priority as play in the other worlds. Whole level-4 footprints nearest first; a player standing in a footprint that was not a centre yet puts their own rings in front (footprints already listed keep their place, each is filled once) (`voxel_lod::ahead_footprints`), at most 64 columns in flight at background priority and only while no column a player needs is pending (an ahead column passes two tick boundaries before its place is free, the storage's answer and the finished generation, so the limit is a rate per 100 ms: **measured on the owner's laptop, release, 3 threads, nobody in the world, 1 run each: 81 columns/s with the former 8, 628 columns/s with 64**; so the 116,000 columns of a view of 12 take about 3 minutes, the rings of levels 1–3 about 45 s); these columns go to the voxel LOD and to disk, not into the regions or the column cache. **On disk and the memory limit (step 4c):** served sections are kept in groups, one per level-4 section (the level-4 section and the level 1–3 sections inside its volume). Each group is one file `lod_voxels/dim<N>/<x>.<y>.<z>.vox` in the world folder: the ready wire messages with the block registry's fingerprint (a file from another registry or a damaged one is ignored and rebuilt). Changed groups are written at most once a second and when the world shuts down. Above `ServerConfig::voxel_lod_memory` (default 256 MiB of messages) the least recently requested saved groups are dropped from memory and read back when a player asks for one of their sections (on a blocking task, not on the async workers). A restarted server serves the saved sections before any column arrives; when a footprint completes again, its sections are compared with the saved ones: equal bytes are not announced, sections that became air are removed (the file goes when its group is empty). The pyramid itself is not saved: after a restart, an edit in a level-4 footprint with saved sections queues the footprint's columns not arrived since the start in front of the ahead columns (read from storage at background priority), so the edit reaches the saved sections once they are in.
  - **Enclosed air ([ADR-0024](../adr/0024-enclosed-air-in-voxel-lod.md), accepted by the owner 2026-12-12).** Before a section is encoded, the air of its section column that no path of air leads to the column's top layer from is filled with the column's lowest opaque state (`lod::enclosed::EnclosedAir`, in `publish`): without it, 87–91 % of the vertices are the walls of caves. The pyramid keeps that air. A changed section makes the service serve every section of its column whose fill changed (a cave opened by an edit loses its fill in each section it spans); the sections saved on disk are the filled ones.
  - Builds `classic` and `classic_plus`; table in ADR-0023.
- **The client's mesh (part 2, step 5a).** A section is meshed on its own with the terrain's cubic greedy mesher at the section's size: `mesh::section` gathers the 16³ section and the slice of its six face neighbors that touches it into an 18³ buffer and runs `Mesher<16>`; `lod::sections::SectionMesh` turns the quads into `LodVertex` triangles for the far pass (every voxel a cube of 2ⁿ blocks in its state's top or side color, shaded by direction as tiles are). A face neighbor the client has takes the faces between them away (a see-through one leaves them); a missing neighbor counts as air; a section that is opaque together with all six neighbors makes no quads. Light (ADR-0023 decision 3) is not in the mesh yet.
- **Measured** (`lod` example `voxel_lod_mesh`, 4,096 columns of seed 7, the owner's laptop, Ryzen 7 3750H, release, 1 run each; only sections whose neighbors all lie in the area):
  - Meshing one section: p50 0.005–0.03 ms, p99 ≤ 0.11 ms at every level.
  - Vertices per 1,000 columns as the mip rule gives the sections (caves included): level 1 **2.19 M** (`classic_plus` 2.44 M), level 2 0.48 M (0.47 M), level 3 0.07 M (0.07 M), level 4 0.005 M.
  - **The voxel rings of a far view of 256 chunks around 12 chunks of full data would hold 11.0 M vertices (168 MiB at 16 bytes) in `classic` and 11.15 M (170 MiB) in `classic_plus`**; the height tiles of the same view hold ≈ 2.5 M.
  - **87–91 % of that is the walls of caves nobody can see from outside.** With the air of a section column that is not connected to the sky within that column filled (a flood fill from the column's top layer): **2.84 M (43 MiB)** and **1.97 M (30 MiB)**; overhangs, arches and the space under trees stay open. With everything under the surface filled instead (which loses them): 1.46 M (22 MiB) and 1.01 M (15 MiB).
  - So sections are drawn with enclosed air filled, by the server: [ADR-0024](../adr/0024-enclosed-air-in-voxel-lod.md), accepted by the owner on 2026-12-12. `lod::enclosed::EnclosedAir` finds that air with a flood fill from the column's top layer, six ways, one voxel layer at a time with bitmasks; a test compares it with the obvious queue on random columns. **Measured** with the shipped rule (`voxel_lod_mesh 64 <build> sky`, the owner's laptop): the same vertices as above, and per section column finding the air takes **51 µs at level 1**, 31 µs at level 2, 18 µs at level 3, 10 µs at level 4, filling it 33 / 16 / 6 / 1 µs (`classic`; `classic_plus` within 20 %). The `lod` bench `enclosed_air` (criterion, 100 samples, 1 run) gives **58 µs at level 1**, 37 µs at level 2, 24 µs at level 3 and 13 µs at level 4 per column: with the filling, about **0.19 ms per edit** (four columns, one per level) before the encoding, within the ≤ 1 ms per edit.
  - **How the client takes squares** (`lod::ring_squares`, step 5c): a 256 × 256-block square is drawn from sections at one level, the one whose ring holds the square's center (as a tile's sample is taken at the middle of its cell), and as one mesh (`SectionMesh::mesh_square`; neighbors are taken from the square only, so a square's mesh never waits for another's). With 12 chunks of full data that is 529 squares at far view 256: 9 at level 1 (3 × 3 around the player), 16 at level 2, 96 at level 3, 408 at level 4, about **2.45 M vertices (37 MiB)** and 10.4 thousand section keys, estimated from the numbers per 1,000 columns above. The rings grow with the full-data distance up to 12 chunks only (`MAX_RING_BASE`): their cost grows with the square of it.
  - **The client's squares** (`client::voxel::VoxelView`, step 5c). Each square is asked for, meshed and handed over on its own: at most 1,024 section keys are in flight, at most 128 from one square (a square the server cannot answer yet does not hold the others back); a key not answered in 10 s is asked again. A complete square goes to a background worker (8 at once at most; without a job pool, in tests, it is meshed on the session's thread one section per update). The mesh is made from the square's sections only, so it never waits for a neighbor. When a square's level changes (the player moved), the old mesh stays until the new one is made; the removal and the new mesh are handed over together. A section the server says changed is asked for again and the old mesh stays; a section that was being asked for when the change was announced is asked for again when it comes (that answer may be older than the change), and once more at once: a section the server announces (served, changed or its column completed) while it is being asked for is asked again in the next update, not at the next retry; the server names the sections of a column that has just completed even when they hold nothing (they are answered empty). The height tiles stay loaded under every square; the far pass hides them there (next bullet). **Measured** (owner's laptop, release, the end-to-end test `client::tests::voxel_lod`, a single-player world with two server threads): the nearest ring, four level-1 squares of 375,204 vertices, is drawn from sections **2.0 s** after the world opens (11.9 s while only eight columns were generated ahead at a time), and is back 0.14 s after the voxel far view is switched on again.
  - **Squares in the far pass** (`render::far::LodRenderer`, step 5d). The far pass keeps one mesh per `lod::FarKey`, a height tile or a square of voxel sections, in the same vertex arena, and draws the squares first, then the tiles. A second toroidal mask in the shader, 64 × 64 squares of 256 blocks around the player's square (16 km a side, more than the rings reach), holds the squares drawn from sections: the tiles' shaders drop every fragment in such a square and the sections' shader does not, so each area has one owner, switches from the tiles to the sections as a whole square, and back the moment the square's sections are gone. As with the mask of ready columns, a square farther than half the mask is ignored (it would wrap onto a nearer one). The mask moves with the player and is written only when the squares drawn change. After a shader pack's render graph (T1-31) both kinds are drawn only where the scene is empty.
- **Not measured yet:** frame time with voxel levels at far view 256 (before and after).

### Edits in the far LOD (T1-43, design)

Height tiles come from the generator, so a building, a crater or a lake drained by a player is missing from the far view. Design:

- **Source of truth stays the server (ADR-0011).** The client never computes LOD from what it has loaded; it only learns which of its tiles are stale.
- **Edited surfaces.** For every column changed by an edit, the server keeps its *surface*: for each of the 256 block columns the y of the topmost non-air block and that block (`server::lod::ColumnSurface`, 1 KiB per column). The world thread recomputes it from the real column right after the tick's edits (`Game::exchange`, where edited columns are already re-encoded for the column cache) and hands it to `LodService::column_edited`. Recomputing a whole column skips all-air sections, so it costs a few microseconds and needs no per-block bookkeeping.
- **Tiles read edited surfaces.** A tile sample is a point sample at the middle of its cell (as from the generator). When the point lies in an edited column, the sample is that column's surface at the point, instead of the generator's top and canopy (the real column already has its trees). Unedited columns cost nothing: one hash lookup per sample.
- **Invalidation (the pyramid).** A column lies in exactly one tile per level, so an edit dirties at most 5 tiles (levels 1–5), and only those whose sample points fall in the column change at all. `column_edited` drops them from the shared tile cache and returns them. An edit epoch guards the cache: a worker that started encoding before the edit does not store its stale bytes.
- **Clients.** The world thread gathers the dirtied tiles and, at most once per second (so building does not re-send tiles for every block), sends `ServerEvent::LodChanged { dimension, tiles }` to the players of that dimension. `FarView` re-requests the listed tiles it holds and keeps drawing the old mesh until the new one is ready (no holes). Tiles it does not hold are ignored. This changes the protocol (a new event; version bump), but not the pack or mod contract, so no ADR is needed.
- **Persistence.** Edited surfaces are saved next to the world (`lod_surfaces.bin` per dimension: column position + 256 heights + 256 states, zstd) when the world saves, and loaded at start, so a restarted server serves edited tiles without loading the columns. A column loaded from storage refreshes its surface when it is next edited.
- **Not in this step:** the voxel rings (L1–L3 sections) stay a later step; a thin structure narrower than a sample spacing can fall between sample points (as a narrow generator feature does); block light far away; memory beyond ≈ 1 KiB per edited column (100,000 edited columns ≈ 100 MiB: a later step can drop surfaces equal to the generator's).

## GPU-driven far rendering (T1-61, design)

The goal is a CPU cost of the far view that does not grow with the number of far nodes. Today the CPU culls every far mesh and records one draw per visible mesh (`render::far::LodRenderer`).

### Selection rule

- **Hierarchy.** Height tiles already form a quadtree: a level-*n* tile covers the four level-*n − 1* tiles at `(2x + i, 2z + j)`. Roots are the level-5 tiles (2,048 blocks) within the far view.
- **Split** a tile while its side looks bigger than `node_px` pixels at the nearest point of its box: `side · focal_px > node_px · max(distance, 1)`, with `focal_px = height / (2 · tan(fov_y / 2))`. No division and no projected corners, so the CPU and the shader use the same expression.
- **Default "detail".** `node_px` ≈ 512 at 1080p and 70° reproduces today's rings at 12 chunks of full data (`128 · focal_px / D0`, `D0` = 192 blocks), that is, a sample spacing of about 16 px.
- **No holes, one owner.** A split happens only when every child within the far view is resident; otherwise the parent is drawn and the missing children are requested.
- **Requests do not depend on the view direction** (turning the camera asks for nothing); only the drawn set is frustum-culled.
- **Reference and fallback:** `lod::traversal::select` (CPU). The GPU walk must choose the same set. `LodRenderer::set_selected` draws only a selection.
- **Client (selection mode).** `Session::set_far_selection` switches `client::far::FarView` from the rings to this rule: it holds `Selection::wanted` (drawn tiles, their ancestors, missing ones, and finer tiles under a parent that waits for a sibling), asks for missing ones nearest first, drops the rest, and hands `draw` to the renderer. The walk runs again only when the player's cell or the resident set changes, from the middle of the cell at height 64. The zoom cone is not used: `focal_px` follows the field of view. The setting `far_detail` (Advanced graphics, "Far detail": Rings by default, Low / Normal / High = `node_px` 768 / 512 / 384) turns it on; `focal_px` uses the window height and the unzoomed field of view. On switching from the rings the far view is briefly empty until the roots are meshed. Voxel squares still follow their rings.

### Consequences

- **Parents stay resident.** Today the client holds only the ring tiles; this rule also needs every ancestor of a drawn tile. In a quadtree that is at most about 1/3 more tiles and arena memory (not measured).
- **Level borders.** Neighbors may differ by the level the rule gives, not by ring; whether the skirts (two spacings down) still close every gap has to be checked on the screenshot route.
- **Voxel squares (T1-59)** stay the unit of ownership (256 blocks, the second mask); the same rule picks a square's level. The ready mask and the squares mask stay fragment tests.

### Measured on the CPU side (T1-61)

Far pass CPU time per frame (culling, sort, recording; 1,080p `detail`, camera turning), cloud VM, lavapipe, `far_cpu` example, 400 frames, 2–3 runs, p50:

| Far view | Rings: resident / µs | Selection: resident / drawn / µs |
| --- | --- | --- |
| 256 | 205 / 117–121 | 261 / 72 / 143–176 |
| 512 | 261 / 121–126 | 317 / 89 / 163–165 |
| 1024 | 469 / 128–146 | 525 / 149 / 201–208 |

- The selection keeps 56 more tiles resident at each distance (+12–27 %): the ancestors, and the area under the full data that the ring run leaves out.
- The CPU selection is **not** cheaper than rings: the walk costs more than the draws it saves at these counts. It is the reference and the fallback, not an optimization.
- The whole far pass is ≈ 0.1–0.2 ms of CPU at 1,024 chunks on this VM, so the GPU path can save at most that much per frame. The laptop numbers decide whether it is worth its complexity.

`far_preview` with `SELECT=1` draws the selection: at heights 150 and 400 (seed 2026, far view 256) it shows no holes and no visible level borders next to the rings.

### GPU passes (not written yet)

1. **prep:** reset the queue and draw counters.
2. **traversal:** one dispatch per level (at most 5), from the roots down, with the rule above and the frustum test.
3. **cmdgen:** one `DrawIndirectArgs` per visible node, in a list per arena block.
4. **draw:** far meshes are not indexed, so this is `multi_draw_indirect` (not the indexed form named in the task file), one call per arena block; with `_count` where `MULTI_DRAW_INDIRECT_COUNT` exists, else a fixed length padded with empty draws.

Data: a node buffer (box, level, arena block and range, children, residency) written only for nodes that arrive or leave. Without compute or indirect draws (path C, GL ES): the CPU selection and today's draws; a setting forces that path, and F3 shows which one runs.

## Budget

LOD up to 64 chunks ≈ 4 MB of meshes (×5 margin = 20 MB) and ≈ 400 units (estimate, analysis §13.4). We do not keep full data beyond 12–16 chunks: light for 64 chunks alone would take 1.52 GiB.

## Deferred

SVDAG + raymarching (Aokana) — R&D after stage 5: no runtime editing and no transparency, needs compute.
