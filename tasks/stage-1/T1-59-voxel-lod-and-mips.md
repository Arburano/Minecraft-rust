# T1-59. Voxel LOD sections and mips (hierarchical voxelization)

- **Status:** in-progress (part 2 steps 1–4c done 2026-12-12; part 1 done 2026-12-07; [ADR-0023](../../docs/adr/0023-voxel-lod-levels.md) accepted by the owner 2026-12-11, open question 27 answered: generate the rings ahead, serve every player from memory)
- **Depends on:** T1-43
- **Owner:** agent (cloud autopilot) + owner decision

## Goal

The far view shows real 3D shapes (cliffs, overhangs, arches, bridges, buildings, tree trunks), not 2.5D height tiles. The world is merged into larger voxels level by level, with colors averaged, as in our first LOD design (`lod.md`, "Model": LOD *n* is a 16³ palette section of 2ⁿ-block voxels).

Owner request (2026-12-07), from the [Voxy review](../../docs/research/voxy-review-2026-12-07.md): hierarchical voxelization and mipmapping. Voxy is All-Rights-Reserved: ideas only, never code (`docs/legal.md`).

## Design (part 1: ADR "Proposed" + `lod.md`)

- **Source stays the server (ADR-0011).** The server builds the pyramid from the columns it has: generated and edited ones. Columns that are not generated yet keep the height tiles (T1-28), so the far view still reaches 1024 chunks.
- **Levels:** L1 = 2 blocks per voxel, L2 = 4, L3 = 8, L4 = 16. A level-*n* section is 16³ voxels and covers (16·2ⁿ)³ blocks. It is built from 8 children of level *n − 1* (a mip step), never from blocks directly above L1.
- **Mip rule per voxel:**
  - **Solidity:** a voxel is solid if a share of its 2³ children is solid. The ADR fixes the share and how thin features survive: a 1-block wall or trunk must not vanish at L1.
  - **State:** the voxel's state is the dominant opaque state, with priority for the surface (grass stays grass, not dirt).
  - **Light:** sky and block light are the maximum of the children, so far torches and lava still show.
- **Colors (MipGen idea):** per state and face, an average color in linear light, alpha-weighted as in T1-33, plus a small per-face mip chain of the block's texture (4×4, 2×2, 1×1). The far shader picks a chain level by voxel size. This joins T1-44.
- **Format and protocol:** the column palette section format (same mesher, same gather). A new `ChunkStream::LodSection` (level, section position, zstd), requested like tiles. Protocol version bump.
- **Edits:** an edit dirties at most one ancestor per level (≤ 4). They are rebuilt in batches off the tick (target ≤ 1 ms per edit in total, `lod.md` "Where LOD comes from"). Clients learn of them through `LodChanged` (T1-43).
- **Memory and disk:** about +14% of the generated volume. The ADR states the numbers per 1,000 columns, measured.
- **Hand-over with tiles:** voxel levels near, height tiles beyond them. No double drawing: one owner per area.

## Deliverables (part 2, after the ADR is accepted)

- **Server:** `lod` / `server::lod` pyramid; reference (slow, obvious) and optimized mip implementations, compared in tests; serving the new stream; edit invalidation; persistence next to the world.
- **Client:**
  - receiving the sections;
  - meshing them with the existing mesher, on workers (T1-60);
  - drawing them in the far pass;
  - light baked like near terrain.
- **Tests:**
  - mip rule cases: a thin wall, a tree trunk, a floating island, an overhang, a water surface;
  - edit invalidation;
  - protocol bounds;
  - screenshot route of 8 viewpoints (`lod.md`): 0 holes.
- **Benchmarks:** mip build per section, ancestors rebuilt per edit, bytes per section on the wire; far-view frame time before and after on the bench route at far view 256. VM numbers marked as such.
- **Docs:** `lod.md`, `networking-protocol.md`, `performance-budgets.md`.
- **Report:** `task-reports/t1-59-voxel-lod-and-mips.md`.

## Out of scope

- GPU-driven drawing (T1-61), occlusion (T1-62).
- Client-side LOD from loaded chunks (would need an ADR changing ADR-0011).
- Non-cube models baked to per-face images (fences, torches): a follow-up.

## Part 1 result (2026-12-07)

- [ADR-0023](../../docs/adr/0023-voxel-lod-levels.md) (Proposed), `lod.md` "Voxel LOD sections (T1-59, design)", open question 27 (generate ahead for LOD or not).
- `lod::voxel`: the mip rule (reference), `remip_at` for edits, 10 tests.
- `lod` example `voxel_lod_size`: the numbers in the ADR.
- Report: `task-reports/t1-59-voxel-lod-and-mips.md`.

## Owner decision (2026-12-11)

ADR-0023 accepted. Open question 27: **generate ahead**. The server first generates the columns of the voxel LOD rings in the background (below play priority), builds the pyramid, and serves every player from the encoded sections it keeps in memory (ADR-0023 decision 6). Part 2 implements this.

## Part 2 progress

- **Step 1 (2026-12-12): optimized mip.** `lod::voxel::mip_into` / `mip_octant` with a `ClassTable`: counters per class instead of lists, no allocation, missing and uniform children in one step. Same result as the reference `mip` on random worlds, the test shapes, and every section of 1,024 generated columns of `classic` and `classic_plus` (the `voxel_lod_size` example asserts it). `lod` bench `voxel_mip`: 194 → 48 µs per level-1 section (VM).
- **Step 2a: the pyramid.** `lod::pyramid::Pyramid`: levels 1–4 of one dimension as palette sections, fed whole columns (`insert_columns`, batched) and edited sections. One octant per level per changed child, stopping where nothing changed; completeness per footprint; `take_changed` and `newly_complete` for serving. Tests compare it with the whole-level reference build after shuffled inserts, batches and 300 edits.
- **Step 2b: the server.** `server::voxel_lod::VoxelLodService`: one low-priority thread with a pyramid per dimension; the worlds feed it every arrived (loaded or generated) column and every edited column (`World::set_voxel_lod`); it keeps `Section::encode` of every complete non-air section and a list of changed complete sections for `LodChanged`.
- **Step 3a: wire format.** Protocol 12: `ChunkStream::LodSection(LodSectionPayload)` with `LodSectionKey` and `LodEmitter` (zstd of the section encoding + emitters, bounded both ways, round-trip and garbage test); golden header updated; the client ignores the message for now.
- **Step 3b: requests and changes.** `ClientEvent::LodSectionRequest` (≤ 32 keys) answered from `VoxelLodService::section` at the lowest stream priority under the far-LOD in-flight cap; `ServerEvent::LodSectionsChanged` (≤ 1,024 keys, once a second per dimension, own event instead of a field on `LodChanged`). The service keeps the ready wire message per section; emitters come from an index apart from the pyramid (emitting blocks per column, the strongest emission per voxel per section), so a section that holds only an emitter is served too. Tests: protocol bounds, served message with emitters at levels 1 and 4, removal.
- **Step 3c: end to end.** `server/tests/join.rs` `voxel_lod_sections_are_announced_and_served`: a QUIC client joins, gets `LodSectionsChanged`, asks for the announced sections and receives each as a decodable `ChunkStream::LodSection` (1.3 s on the VM). Only sections served now or before are announced (all-air complete sections are not news).
- **Step 4a: generation order.** `server::voxel_lod::ahead_footprints(center, radius)`: level-4 footprints (16 × 16 columns) in square rings, nearest first, covering every column within `radius`; `footprint_columns` lists one footprint's columns nearest first. Whole footprints in this order complete sections of every level early. Tests against a per-column reference.
- **Step 4b design (next session):** in `game::World`, an `ahead` state: the footprints of `ahead_footprints(spawn anchor and each player, 16 · view_distance)` (D0 = the server view distance), expanded with `footprint_columns` into a queue; columns already arrived (play or ahead) are kept in a `HashSet<ColumnPos>` and skipped. Each tick, **only while `self.pending` is empty** (play first), keep at most `2 × threads` ahead columns in flight: `Request::Load` to storage, and on a miss `pipeline.generate` with `Priority::Background`, then `Request::Save`. Tell ahead replies from play replies by a separate set (`ahead_pending`). Ahead columns go only to `VoxelLodService::columns`: not into regions, not into `self.cache` (memory: 116,000 columns would be ≈ 180 MB). Test: a server with view 2 and an ahead radius of 32 columns announces a complete level-4 section without any player moving there; play columns still arrive first (the `join` acceptance test keeps passing).
- **Step 4b: generation ahead (done as designed, main world only).** `World::set_voxel_lod_ahead(radius)` / `ServerConfig::voxel_lod_ahead` (columns around the spawn; **0 = off, the default for now**, until the client draws sections): whole footprints nearest first, at most 8 in flight, `Priority::Background` generation, only while no play column is pending; ahead columns go to the voxel LOD and to disk only, and a play request for a column already asked ahead takes over its reply. Test `server/tests/join.rs` `voxel_lod_rings_are_generated_ahead`: with view 2 and ahead 20, a level-4 section is announced (4.3 s on the VM). All `server` tests pass in release.
- **Step 4c: disk and memory limit.** Served sections grouped per level-4 section, one file per group in `lod_voxels/dim<N>/` (wire messages + registry fingerprint, bounded parsing, temp file + rename), written at most once a second, on flush and on world shutdown; `ServerConfig::voxel_lod_memory` (default 256 MiB): least recently requested saved groups dropped and read back on request (`LodSectionRequest` now answered from `spawn_blocking`). `Pyramid::newly_complete` lists the air sections of a completed footprint too, so a restarted server removes saved sections that became air; equal bytes are not announced again. Tests: restart round trip and removal, memory limit 1 byte with read-back, damaged / foreign / truncated files. The pyramid itself is not saved: after a restart, an edit in a footprint with saved sections (`VoxelLodService::saved`) queues that footprint's columns not arrived since start at the front of the ahead queue (`World::refill_voxel_lod`), so the edit reaches the saved sections once they are in (the same path as generation ahead, works with ahead off). End to end: `voxel_lod_rings_are_generated_ahead` now shuts the server down, restarts it with ahead off, and gets the announced level-4 section from `lod_voxels/`. **Not covered by a test:** the edit-after-restart refill (needs a player edit in an integration test).
- **Step 4b follow-up: rings around each player.** `Ahead` keeps footprints (not columns) to fill; a player in a footprint that was not a centre yet puts their rings in front (`Ahead::centre`, each footprint listed once, no allocation on an ordinary tick). Test `game::tests::ahead_rings_centre_on_each_player_once`.
- **Step 4b follow-up: other dimensions (2026-12-12).** The other dimensions of a server generate ahead too, but only around the players in them (`World::set_voxel_lod_ahead_around_players`): players arrive there where they were or above the same x and z, never at the spawn, so rings around an empty dimension's spawn would be a second generated area the size of the overworld's that nobody sees, on a job pool whose threads have the same OS priority as play in the other worlds. Tests `server/tests/voxel_lod_ahead.rs`: a node of two worlds (nothing generated at the other dimension's spawn while nobody is in it, rings around a player far from it) and a `Server::start` with a build of two dimensions (the saved section groups of the empty dimension stay in the spawn's own footprints).
- **Step 5a: the section mesh (2026-12-12).** `mesh::section`: one 16³ section and the slice of its six face neighbors in an 18³ buffer, meshed with the same binary greedy mesher at size 16 (4 tests). `lod::sections`: `SectionKey`, `LodSection`, `SectionMesh` (the quads as `LodVertex` triangles for the far pass, top and side colors shaded as tiles; 4 tests). `lod` depends on `mesh` from now on (`overview.md`). Example `voxel_lod_mesh`; numbers in `lod.md`.
- **Found in 5a, a decision for the owner:** meshed as the mip rule gives them, the voxel rings of far view 256 hold 11.0 M vertices (168 MiB) in `classic` and 11.15 M (170 MiB) in `classic_plus`; 87–91 % of it is the walls of enclosed caves. With the air of a section column that is not connected to the sky within that column filled, they hold 2.84 M (43 MiB) and 1.97 M (30 MiB), and overhangs, arches and tree canopies stay. **Decision:** does the server send sections with that air filled (one place, fewer bytes on the wire; an edit re-fills its four section columns, ≈ 0.2 ms), or does each client fill them (the server stays as ADR-0023 says; every client does the work)? It is a rule ADR-0023 does not have. Written as [ADR-0024](../../docs/adr/0024-enclosed-air-in-voxel-lod.md). **Owner decision (2026-12-12, in chat): the server fills.** Accepted; target ≤ 3 M vertices at far view 256.
- **ADR-0024 implemented (2026-12-12): enclosed air is filled by the server.** `lod::enclosed::EnclosedAir` finds the air of a section column that no path of air leads to the column's top layer from (a flood fill by voxel layers with bitmasks; a test compares it with the obvious queue on random columns, 8 densities × 30 rounds, and on a pocket over a tunnel). `VoxelLodService::publish` groups the sections to encode by column, fills that air with the column's lowest opaque state, and serves every section of the column whose fill changed or was filled before; the pyramid keeps the air. Test: a closed layer of air is served filled, a way up through the roof in one of four columns serves it as air, closing it fills it again. Numbers: `lod.md` and `performance-budgets.md` (bench `enclosed_air`: 58 µs per level-1 column to find the air, 37 / 24 / 13 µs at levels 2–4; about 0.19 ms per edit before encoding).
- **Step 5b (2026-12-12): air against "not generated yet".** The server keeps the complete section columns (level, x, z) per dimension and answers a `LodSectionRequest` for a complete all-air section with an empty section (`VoxelLodService::empty`); such sections are not kept as messages (about 38,500 section columns against about 530,000 sections at far view 256). Tests: unit (a complete column answers empty; an incomplete column, another level and another dimension answer nothing; a served section emptied by an edit is answered empty; after a restart emptiness returns with the columns) and end to end (`voxel_lod_sections_are_announced_and_served` asks for the top of the world over a served section and gets an empty section; checked against the handler with `empty` taken out). **Not saved:** after a restart a section column counts as complete again once its columns arrived again (generation ahead, a player there, or the refill after an edit); a follow-up can save 85 bits of completeness per group file.
- **Step 5c, part 1 (2026-12-12): squares in `lod`.** `SquareKey` (a 256 × 256-block square and its level), `SquareKey::sections` (every section of it), `ring_squares` (the squares around the player with the level of each, by the level's ring at the square's center; nearest first; rings sized by the full-data distance up to 12 chunks), `SectionMesh::mesh_square` (one mesh per square, neighbors from the square only) and `FarKey` (a far mesh is a tile or a square). 3 tests. Not used by the client yet: `VoxelView` comes next.
- **Next steps:** (5c) client: rings of squares, requests, meshing on workers, the hand-over with tiles; (5d) drawing in the far pass; (4b follow-ups) turn it on by default at 16 · view distance once step 5 draws the sections (check the server tests' run time); (4c follow-up) an integration test for an edit after a restart; (6) screenshot route, frame time at far view 256 before/after; laptop look check → `needs-owner`.
- **Follow-up found:** the pyramid costs 0.14 ms per column in batches of 64 (target ≤ 0.1 ms): square batches and packing without `Section::from_blocks` for every ancestor.
