# T1-59: Voxel LOD sections and mips — report (part 1)

## What was done

- **ADR-0023 (Proposed): voxel LOD levels 1–4 built by the server from real columns.**
  - Levels 1–4 are 16³ palette sections of 2ⁿ-block voxels.
  - A mip rule with thresholds per level.
  - Light stays on the client, with an emitter list per section.
  - Edits are kept current one voxel per level.
  - Protocol version 12, with `LodSectionRequest` and `ChunkStream::LodSection`.
  - Only generated columns are voxelized; height tiles cover the rest, with one owner per 256 × 256 square.
  - Memory and disk come from measured numbers.
- **`docs/architecture/lod.md`:** new section "Voxel LOD sections (T1-59, design)".
- **`docs/open-questions.md`:** question 27, whether the server generates columns ahead of players for LOD. For now: no.
- **`lod::voxel`** (new module): the reference mip rule.
  - `mip`: a section from its 8 children.
  - `mip_voxel`.
  - `remip_at`: one voxel per level after an edit.
  - `MipRule::PROPOSED`, `VoxelClass`, `index`, `child_of`.
  - 10 unit tests:
    - child order matches the world layout;
    - uniform and empty sections;
    - a one-block wall survives every level;
    - a trunk survives level 1 only;
    - a floating block goes;
    - an overhang keeps the air under it;
    - grass stays on top of dirt;
    - a water surface stays water;
    - a canopy stays leaves and sparse leaves go;
    - `remip_at` equals a full `mip` after 500 random edits.
- **`lod` example `voxel_lod_size`:**
  - generates n × n columns and builds the pyramid;
  - prints per level: sections, memory, zstd bytes and mip time;
  - prints the cost of one edit, rebuilding whole sections and one voxel per level.
  - New dev-dependencies of `lod`: `worldgen`, `engine-core`, `zstd`. All are already in the workspace.
- **Numbers.**
  - Setup: cloud VM, 4 vCPU, release, 1,024 columns, seed 7. VM numbers. One run per build, plus a second run of `classic`, whose timings differed (0.35 → 0.22 ms per level-1 step).

  | | `classic` | `classic_plus` |
  | --- | --- | --- |
  | Levels 1–4, memory | 1.95 MiB, 17.5 % of the columns | 1.85 MiB, 17.5 % |
  | Per 1,000 columns, memory | 1.90 MiB | 1.81 MiB |
  | Per 1,000 columns, zstd | 0.43 MiB | 0.39 MiB |
  | Bytes per section, zstd | 273–336 | 219–299 |
  | Mip step p50 | 0.08–0.38 ms | 0.13–0.38 ms |
  | One edit, 4 whole sections | p50 0.83–1.41 ms | p50 0.91 ms |
  | One edit, one voxel per level (1,000 edits) | p50 0.93 µs, p99 2.25 µs | p50 1.43 µs, p99 3.22 µs |

- `cargo test -p lod` passes; clippy is clean with `-D warnings`.

## What went wrong

- **The first edit measurement rebuilt 4 whole sections per edit:** 0.8–1.4 ms, over the 1 ms target of `lod.md`. Since an edit changes one voxel per level, `remip_at` was added. It costs about 1 µs, and a test checks it against a full rebuild.
- **Wrong claim time.** The queue claim was written with a time 10 minutes ahead of the real one (19:50 instead of about 19:40). It was corrected to the real time when the row was updated.

## Issues encountered

- **Waiting for the owner:**
  - ADR-0023 is Proposed. Part 2 (server pyramid, protocol, client meshing and drawing) starts after it is accepted.
  - Open question 27 (generate ahead or not) changes how much of the far view becomes 3D.
- **The mip runs inside generation.** With the reference rule it costs about 10–30 % of a column's generation time (0.05–0.1 ms per column against 0.3–0.5 ms). Part 2's optimized mip must bring that down and is checked against the reference.
- **Not measured yet:** vertices per voxel section and frame time with voxel levels. Part 2 measures them before and after at far view 256 (rule 3).
- **Light far away is a design only.** The emitter list and sky exposure are not tested yet.
- **The owner asked for this task instead of T1-53.** The session had claimed T1-53 (the first `todo` row) and released it unchanged.

## Part 2, steps 1–2 (2026-12-12, in progress)

### What was done

- `lod::voxel`: `ClassTable`, `mip_into` and `mip_octant`, the optimized mip next to the reference `mip`. Tests compare them on 40 random worlds (all levels, uniform and missing children) and on the shape cases; the `voxel_lod_size` example asserts the same result on every section of 1,024 generated columns (`classic` and `classic_plus`).
- `lod::pyramid::Pyramid`: levels 1–4 of a dimension kept current from columns (`insert_columns`, batched) and edited sections, one octant per level; completeness per footprint, `take_changed`, `newly_complete`. 6 tests, including equality with the whole-level reference build after shuffled inserts, batches and 300 edits.
- `server::voxel_lod::VoxelLodService` (one low-priority thread, a pyramid per dimension), fed by `World::receive_columns` and the edit path in `game.rs`, started in `lib.rs` for every dimension. Keeps the encoding of complete non-air sections and the changed list. 1 test.
- Protocol 12: `ChunkStream::LodSection` (`LodSectionPayload`, `LodSectionKey`, `LodEmitter`), bounded, with a round-trip and garbage test; golden `header.bin` regenerated; `networking-protocol.md` updated; the client drops the message until its step.
- New `lod` bench `voxel_mip`. Docs: `lod.md`, `performance-budgets.md` (two rows), the task file.
- Numbers (cloud VM 4 vCPU, release, VM numbers, one run each):
  - `voxel_mip` bench (80 level-1 sections of classic seed 7, criterion 100 samples): reference **194 µs**, optimized **48 µs** per section (4.0×).
  - `voxel_lod_size` (1,024 columns): optimized mip p50 0.03–0.06 ms at every level, both builds (reference 0.06–0.24 ms).
  - Pyramid: **0.14 ms per column** in batches of 64; 0.28–0.31 ms p50 one column at a time (0.41 ms before batching); one edited section p50 15–17 µs, p99 40–50 µs.

### What went wrong

- The first pyramid unpacked and packed every ancestor once per column: 0.41 ms per column, as much as generating the column. Batching by parent (`insert_columns`) brought it to 0.14 ms; the ADR target (≤ 0.1 ms) is not met yet.
- One test expected a level-2 footprint to be complete over columns −2..1, which never fill one footprint; the test was wrong, not the code.

### Issues encountered

- The release test run of `-p client` after the protocol change did not finish within the 10-minute tool limit (cold build); `cargo check` and `clippy -D warnings` of the whole workspace pass, and the `protocol` tests pass. The next session should run `cargo test --release -p client` first.
- Pyramid build cost above target (follow-up in the task file: square batches, packing without `Section::from_blocks` per ancestor).
- The world thread clones a column's sections for each arrived or edited column to feed the service (a palette copy; not measured separately yet).
- Remaining part 2 steps (protocol 12, background generation and `lod_voxels/`, client meshing and drawing, frame time at far view 256, laptop look check) are listed in the task file under "Part 2 progress".

## Part 2, step 4b follow-up: other dimensions (2026-12-12, in progress)

Written from a desktop session at the owner's request (not the hourly one); it took the queue row over at 14:50 UTC, after the last session's 05:39.

### What was done

- **The other dimensions generate ahead too, but only around the players in them** (`World::set_voxel_lod_ahead_around_players`, called by `lib.rs` for every dimension but the overworld; the overworld keeps its rings around the spawn).
  - Nobody appears at another dimension's spawn: a traveling player arrives where they were or above the same x and z.
  - Rings around it would be a second generated area the size of the overworld's (ADR-0023 decision 6: about 116,000 columns at 16 · view distance) that nobody sees.
  - Every world's job pool runs all its workers at the same OS priority; the job priority only orders the queues inside one pool. An empty dimension generating rings would therefore compete with play in the other worlds.
- **Tests** (`crates/server/tests/voxel_lod_ahead.rs`):
  - a node of two worlds: with nobody in the server, the overworld's spawn footprint is served and the other dimension's is not; a player far from that dimension's spawn gets rings around them, and the spawn still has none;
  - `Server::start` with a build of two dimensions (`other`, generated like the overworld): the empty dimension saves exactly the four section groups of the columns kept live around its spawn, and the overworld more than twice as many;
  - the second test was checked against a broken wiring (`set_voxel_lod_ahead` for the other dimensions): it fails with 10 saved groups instead of 4.
- **Docs:** `lod.md` ("On the server"), `ServerConfig::voxel_lod_ahead`, the task file.

### Numbers

No performance number is involved (which worlds generate, not how fast). Test times only, so that the next session knows what to expect: the owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, 4 cores / 8 threads, 13.9 GiB RAM, Windows; a physical machine), **debug** test build, one run each: the two new tests 29.8 s together, the two `join` voxel LOD tests 4.6 s, the `server` unit tests 30 passed in 0.14 s. Not run in release for this step: CI runs the same tests.

### What went wrong

- The `Server::start` test first waited 120 s in the folder of the wrong dimension: a build's dimensions are sorted by id, so `other` has index 0 and `overworld` index 1. The test now takes both from `Server::dimensions()`.
- That test passed too narrowly at first: with the broken wiring it saw only one group more than allowed. It now waits for twice the spawn's groups in the overworld before it looks at the other dimension.
- `git pull --rebase` before the first push stopped on a conflict: it replayed the commits that `main` had over `autopilot` (PR #61) without their merge commit. The rebase was aborted and the push done as the fast-forward it was. Later pushes: `git fetch origin autopilot`, then push, because `pull --rebase` refuses while the working tree holds uncommitted work.

### Issues encountered

- None for this step. The local clone this session works in had stayed 179 commits behind with an unpushed commit and staged copies of work that was already upstream; it was synced to `origin/main` (the staged copies kept in the local branch `backup/staged-before-sync-2026-12-12`, the unpushed commit `af86633` left on the local `main`).

## Part 2, step 5a: the section mesh (2026-12-12, in progress)

### What was done

- **`mesh::section`** (new module): `SectionInput` gathers one 16³ section and the slice of its six face neighbors that touches it into an 18³ buffer (the mesh chunks' ZXY order and masks); `SectionMesher` runs the same binary greedy mesher at size 16 (`Mesher<16>`). A LOD mesh stays per section, the unit of the protocol and of the client's cache. 4 tests: a lone cube (quads on their face planes, in section-local coordinates), opaque and see-through neighbors, each neighbor's own slice (a hole in front of the cube, and one cell deeper), air.
- **`lod::sections`** (new): `SectionKey` (level and position, the 256 × 256-block square it lies in), `LodSection`, `SectionMesh`: the quads as `LodVertex` triangles for the far pass, a state's top color on `Up` and its side color elsewhere, shaded as tiles are (× 0.5 under, × 0.8 ±x, × 0.65 ±z). 4 tests.
- `lod` depends on `mesh` from now on: a new edge, downwards; `overview.md` and `meshing-and-rendering.md` say so.
- **Example `lod::voxel_lod_mesh`**: meshes every complete section of every level of 4,096 generated columns, with three ways to treat air nobody sees (`caves`, `sky`, `solid`), and prints vertices per section, per 1,000 columns and for the voxel rings of far view 256.

### Numbers

The owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, 4 cores / 8 threads, Windows), release, `cargo run --release -p lod --example voxel_lod_mesh -- 64 <build> <mode>`, 4,096 columns, seed 7, one run each; only sections whose neighbors all lie in the area are counted.

| | `classic` | `classic_plus` |
| --- | --- | --- |
| One section meshed, p50 / p99 over levels 1–4 | 0.005–0.029 / ≤ 0.078 ms | 0.005–0.029 / ≤ 0.113 ms |
| Vertices per 1,000 columns at level 1, sections as the mip rule gives them | 2.19 M | 2.44 M |
| The same at levels 2 / 3 / 4 | 0.48 M / 0.07 M / 0.005 M | 0.47 M / 0.07 M / 0.004 M |
| **Voxel rings of far view 256 (12 chunks of full data), as the mip rule gives them** | **11.00 M vertices (168 MiB)** | **11.15 M (170 MiB)** |
| With the air of a section column not connected to the sky within that column filled | **2.84 M (43 MiB)** | **1.97 M (30 MiB)** |
| With everything under the surface filled instead | 1.46 M (22 MiB) | 1.01 M (15 MiB) |

The height tiles of the same view hold ≈ 2.5 M vertices (`lod.md`). The first estimate of the mesh size (`lod.md`, "Budget": ≈ 4 MB up to 64 chunks) was more than an order of magnitude low as the mip rule gives the sections (≈ 8.9 M vertices, 135 MiB); with enclosed air filled the rings up to 64 chunks are ≈ 1.8 M vertices (28 MiB) in `classic`.

### What went wrong

- The first ring estimate printed 39 M vertices: the example took a full-data distance of 24 chunks and shifted the levels by one. It follows the tile rule now (12 chunks; level 1 covers the middle too).
- The first measurement sat in `voxel_lod_size` and would have changed its numbers; it moved into its own example, and `voxel_lod_size` is as it was.
- A section that is opaque on every side skipped the mesher even with no neighbor at all, so it drew no faces. Its test caught it: the skip now needs all six neighbors opaque.

### Issues encountered

- **A decision for the owner** (task file and `lod.md`): 87–91 % of the vertices are the walls of caves nobody can see from outside. Sections will be drawn with that air filled. Whether the server sends them filled, or each client fills them, is not settled: written as ADR-0024 (Proposed) for the owner; no client step that depends on it was started. **Decided the same day (see the next section).**
- Light (ADR-0023 decision 3) is not in the mesh: the triangles carry a color only.

## Part 2, ADR-0024: enclosed air is filled by the server (2026-12-12, in progress)

### What was done

- **Owner decision (2026-12-12, in chat): "variant A", the server fills.** ADR-0024 is Accepted; its decision, consequences and alternatives say what was chosen (the client-fills variant moved to the alternatives).
- **`lod::enclosed::EnclosedAir`:** which voxels of a section column are air that no path of air leads to the column's top layer from. A flood fill from the top layer, six ways, one voxel layer at a time: a row of 16 cells is a bitmask, a run of air that holds an open cell is taken whole, and a layer's newly open cells seed the layers under and over it. `scan` names the sections that hold such air, `fill` writes it into a section.
- **The server:** `VoxelLodService::publish` groups the sections to encode by section column. For a column it scans, remembers which sections are served filled (per column, a bit per y), and encodes each section whose content or fill changed: changed ones, those filled before, those filled now. The fill state is the opaque state of the column's lowest section that holds one. The pyramid keeps the air; what is saved on disk is the filled message.
- **Tests:** in `lod`: air under a roof, air under an overhang reached from the side, a pocket over a tunnel (reached only by going up again), and equality with the obvious queue on random columns (8 air densities × 30 rounds × 1–3 sections, every cell compared). In `server`: a closed layer of air is served filled while the pyramid built the same way keeps the air; a way up through the roof in one of four columns serves it as air and is announced; closing it fills it again. The example `voxel_lod_mesh` now measures with the shipped rule instead of its own flood fill.
- **Docs:** ADR-0024, `docs/adr/README.md`, `lod.md`, `performance-budgets.md`, the task file. New `lod` bench `enclosed_air`.

### Numbers

The owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, 4 cores / 8 threads, Windows), release.

- `cargo run --release -p lod --example voxel_lod_mesh -- 64 <build> sky`, 4,096 columns, seed 7, one run each. The vertices are those of the earlier measurement (the shipped rule gives the same result as the flood fill it replaces): level 1 1,491,384 vertices in `classic`.

| Per section column | `classic` | `classic_plus` |
| --- | --- | --- |
| Finding the air, level 1 / 2 / 3 / 4 | 51 / 31 / 18 / 10 µs | 56 / 31 / 17 / 10 µs |
| Filling it, level 1 / 2 / 3 / 4 | 33 / 16 / 6 / 1 µs | 40 / 17 / 5 / 2 µs |

  An edit touches four section columns, one per level: 0.13 ms to find the air on the voxel LOD thread, 0.06 ms to fill it, before the encoding (ADR-0024 estimated 0.2 ms). When the rings are generated, every column is scanned once: about 2.8 s for the 116,000 columns of far view 256 at 16 · view distance, next to the pyramid's 16 s.

- `lod` bench `enclosed_air` (criterion, 100 samples, 1 run), classic seed 7, 16 × 16 columns, one iteration over every section column of the area (64 at level 1, 16, 4, 1). Per column, finding the air:

| Level | Time per iteration | Per column |
| --- | --- | --- |
| 1 | 3.70 ms (3.62–3.80) | **58 µs** |
| 2 | 597 µs (586–609) | **37 µs** |
| 3 | 97.0 µs (92.0–102.4) | **24 µs** |
| 4 | 13.4 µs (12.9–14.0) | **13 µs** |

  With the example's filling times: about **0.19 ms per edit** before the encoding.

### What went wrong

- **The first implementation was wrong.** It swept the column from the top layer down once, which is a flood fill only for paths that never go up. Its test against the obvious queue failed on the first random column with a pocket that opens downwards. It is a worklist of layers now, and the pocket-over-a-tunnel case has a test of its own.
- In the rewrite the row buffer was sized for one row per voxel layer instead of one per `(layer, z)`; four tests failed on the first slice. The size follows the layout now.
- The obvious queue in the test used `then_some` with an index computed eagerly, which overflowed for a neighbor outside the column; it is `then` now.
- The criterion bench's closures captured the pyramid by value; they hold a reference now.

### Issues encountered

- **Known limit of the rule (in ADR-0024):** the flood stays inside one section column. A cave mouth at a column's border shows the fill where the cave continues in the next column, and a roof wider than a column (32 blocks at level 1, 256 at level 4) hides the space under it. To be looked for on the screenshot route; a flood across columns is the alternative if it shows.
- The scan reads every non-air section of the column as blocks (4,096 cells each): about half of the level-1 time. Reading the packed palette directly would halve it; not needed against the budget.

## Part 2, step 5c part 1: squares in `lod` (2026-12-12, in progress)

### What was done

- **`lod::sections`:** `SquareKey` (a 256 × 256-block square and the level its sections are drawn at), `SquareKey::sections` (every section of the square, bottom first), `ring_squares` (which squares the player needs and at what level: a square takes the level whose ring holds its center, as a tile's sample is taken in the middle of its cell; nearest first; the rings grow with the full-data distance up to 12 chunks, `MAX_RING_BASE`, because their cost grows with the square of it), `SectionMesh::mesh_square` (one mesh per square; face neighbors are taken from the square only, so a square's mesh never waits for another's) and `FarKey` (a far mesh is a height tile or a square). `SectionStyle` carries the colors, the opacity and the world's bottom.
- **Tests:** a square lists its sections (count per level, order); a square is one mesh and its sections take the shared faces away (a lone slab 36 vertices, a 2 × 2 block of slabs 96); the squares take the level of their center, nearest first (529 squares at far view 256 around 12 chunks of full data: 9, 16, 96, 408 per level; the far view cuts; a larger view distance keeps the rings of 12).
- **Numbers** (estimate, not measured): from the numbers per 1,000 columns of the step-5a measurement, the client's squares hold about **2.45 M vertices (37 MiB)** in `classic` at far view 256, with 10.4 thousand section keys. Measured when the client draws them (steps 5c and 5d).

### What went wrong

- `SquareKey::columns` had `16 >> (level - 1)` instead of `16 >> level`: two columns per side at level 4 instead of one. Its test failed on the count; the code was fixed, not the test.
- `mesh_square` and `mesh_in_square` had 8 and 11 arguments; clippy's limit is 7. The position is one `[i32; 3]` and the look of the voxels a `SectionStyle` now.

### Issues encountered

- None. Nothing uses the squares yet: the client's `VoxelView` comes next.

## Part 2, step 5c: the client's `VoxelView` (2026-12-20, in progress)

Resumed eight days after the last session (the owner asked to go on); nothing had changed on the branch, CI on `4817a14` was green.

### What was done

- **`client::voxel::VoxelView`:** which squares the player needs (`lod::ring_squares`, recomputed when the player crosses a cell of 32 blocks), their sections asked for (at most 1,024 keys in flight, at most 128 from one square, nearest squares first; a key not answered in 10 s is asked again), complete squares meshed (one job per square on the pool's background workers, 8 at once at most; without a pool one section per update on the session's thread) and shown as a whole. A square that left the rings loses its mesh and sections; one whose level changed keeps its old mesh until the new one is made, and both changes are handed over together; a section the server says changed is asked for again.
- **A race closed:** the server announces changes once a second. A section asked for before the announcement may arrive after it with content older than the change. Such an answer is not kept: the key is asked for again. The tiles' path (T1-43) has the same race and is not changed here (follow-up).
- **`remote.rs`:** decodes `ChunkStream::LodSection` (zstd, palette section, remapped to this client's block ids, emitters) into `RemoteEvent::LodSection`, and `ServerEvent::LodSectionsChanged` into `RemoteEvent::LodSectionsChanged`.
- **`session.rs`:** `voxel` next to `far`: bounds and opaque states at start, distance, inner edge and colors with the tiles', events, the request in `update`, `voxel_counts` and `voxel_meshed` (the debug screen shows them). `LodChange` carries a `lod::FarKey` (a tile or a square).
- **Not yet:** the renderer. The view ignores squares' meshes until step 5d.
- **Tests** (`client` unit tests, no pool: meshing on the thread): a square is shown whole once every section arrived (81 squares out to 64 chunks, 1,632 keys; the player's square with one section missing stays unshown while the other 80 are shown, then shows with its lone cube of 36 vertices); a changed section is asked again and the old mesh stays (and one more time when it was being asked for as the change came); a square that leaves the rings loses its mesh and sections (25 removals, nothing kept); a square that changes its level is redrawn without a hole (four squares: removal and new mesh handed over together, only the levels drawn kept); with a job pool workers mesh squares and a `clear` drops their work.

### Numbers

No performance number in this step (the frame time is measured in step 5d, before and after). Test times, the owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, Windows), debug test build: the 5 `voxel` tests 0.21 s together, the 5 `far` tests 0.20 s; the first build of the `client` test binary took 9 min 43 s. The session tests of `far_lod` (the embedded server): the first two pass in a few seconds (tiles only were counted).

### What went wrong

- **The tests found two mistakes in the code.** The limit of keys in flight did not count the keys being asked in the same update (1,152 were asked at once instead of 1,024). A changed section was asked for twice: its key was appended to the square's missing list, where it still was from before. Both are fixed and covered by the tests that found them.
- `take_mask` did not clear its flag, so the far pass would have rewritten its mask every frame.
- Four of my test expectations were wrong, not the code: the helper turned the far view on before the "off by default" check; I added 100,512 / 256 wrongly (20 squares around (100,000, 0), not 25); the test helper meshed without answering what it asked, so keys stayed in flight for good; and one count assumed no square was meshed during the asking loop.
- A level switch looked different from what I expected: the diagonal neighbors of the player's new square stay at their level (their center is as far as before), so four squares change level, not six.
- Two borrow conflicts (a method taking `&mut self` inside a loop over a field; draining a scratch list while calling it) were solved by gathering the jobs first and taking them out one by one.

### Issues encountered

- **`far_lod::a_return_visit_shows_cached_tiles` is flaky on this machine, with and without this step:** on the base commit 2 of 4 runs, with it 2 of 3, the return visit shows 0 tiles from the disk cache. The embedded server's copy of a tile reaches the client before the cache lookup on two workers does. Not caused by this step and not changed here; a follow-up for T1-60 (for a server over a network the cache should win; a test that can tell would need a delayed server).
- With generation ahead off by default, the client asks for sections the server mostly cannot answer yet (they are asked again every 10 s, 1,024 keys at most). The rings are turned on by default with step 5d.

## Part 2, step 5b: air against "not generated yet" (2026-12-12, in progress)

### What was done

- **ADR-0024 (Proposed):** enclosed air is filled in voxel LOD sections; the owner decides, and chooses where (the server, recommended; or each client). Its row is in `docs/adr/README.md`; `lod.md`, `performance-budgets.md` and the task file point to it.
- **The server answers a request for a complete all-air section with an empty section** (`VoxelLodService::empty`). The client could not tell air from "not generated yet": only sections with a block or an emitter were answered. The service now keeps the complete section columns (level, x, z) per dimension, recorded in `publish` when a footprint's last column arrives; an empty section is made on request, not kept (about 38,500 columns against about 530,000 sections at far view 256). `conn.rs` answers `section(key)` or else `empty(key)`.
- **Docs:** `lod.md` ("Coverage and hand-over"), `networking-protocol.md`, the doc comment of `ClientEvent::LodSectionRequest`.
- **Tests:** `voxel_lod::a_complete_section_column_answers_its_empty_sections` (complete column: empty answer that decodes to an all-air section with the key asked for; an incomplete column, another level and another dimension: nothing; a served section emptied by an edit: answered empty; `take_changed` names it). The restart test checks that emptiness is not saved and returns with the columns. End to end, `voxel_lod_sections_are_announced_and_served` asks for the top of the world over a served level-1 section and gets an empty section.

### Numbers

No performance number. Test times, so that the next session knows what to expect: the owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, Windows), **debug** test build, one run each: the 8 `voxel_lod` unit tests 0.07 s, the end-to-end test 1.30 s. Not run in release for this step: CI runs the same tests.

### What went wrong

- The unit test's column held one stone block, which the mip rule drops at level 1 (two of eight children make a voxel), so nothing was served and the test failed at its first assertion. The test's column holds two blocks now; the code was right.
- The end-to-end test sent its second request on a second bi stream. The server reads a client's events from one stream (`read_client_events` accepts the first), so nothing came back and the test ran into its deadline. The second request goes over the first stream, as the game's client does.
- The end-to-end test was run once with `empty` taken out of the handler: it fails (the deadline), so the test covers the handler, not only the service.

### Issues encountered

- **Completeness is not saved.** After a restart the pyramid is empty and so is the set of complete section columns: saved sections are served, all-air ones are not answered, and a square stays on the height tiles until the columns arrived again (generation ahead around the spawn and each player, a player walking there, or the refill after an edit in a saved footprint). No holes either way, since a client hands a square over only when every section it asked for is answered. A follow-up can save 85 bits of completeness per group file.

## Part 2, step 5d, part 1: squares in the far pass (2026-12-20, in progress)

### What was done

- **`render::far::LodRenderer`:** one mesh per `lod::FarKey` (a height tile or a square of voxel sections) in the same vertex arena (`set_mesh`, `remove`; `set_tile` and `remove_tile` stay for tiles). The visible meshes are sorted squares first, then tiles, by block and offset, and the pass switches between two pipelines (sections and tiles); the same two behind a shader pack's render graph (T1-31), so four pipelines from one shader module.
- **The mask of squares.** A second toroidal mask texture, `OWNED_MASK` = 64 squares of 256 blocks a side (16 km, more than the rings reach), bound at group 0 binding 2; `FarUniform.owned` holds the player's square and whether the mask is in use. In the shader `under_sections` tells whether a fragment lies in a masked square near the center; the tiles' two fragment entry points drop such fragments, the sections' two do not. `set_owned` writes the mask from the pure `owned_mask_bytes` (row = the square's z, column = its x, both modulo 64; a square farther than half the mask is ignored, it would wrap onto a nearer one); `clear` turns it off.
- **The client:** `View::sync_far` hands every `LodChange` (a tile or a square) to the renderer and, when the view says its mask is stale (`Session::voxel_mask`, `VoxelView::take_mask`), writes it from `Session::voxel_owned`. One owner per square: it switches from the tiles to the sections as a whole, and back the moment its sections are gone. The tiles stay uploaded under the squares meanwhile.
- **Docs:** `lod.md` ("Squares in the far pass"), the task file.
- **Tests** (`render`): the shader module validates (naga, all flags) with its four entry points; it uses both mask sizes and the square size; `the_squares_mask_is_toroidal_around_the_player` (layout, negative coordinates, the half-mask limit). **Not covered by tests:** the pipelines on a GPU (their creation checks each entry point against its layout) and the look: the screenshot route, in part 2.

### Numbers

No performance number (the frame time is measured in part 2). Test times, the owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, Windows), debug test build, 1 run each: the `render` crate 30.4 s in all (the 4 `far` tests together under 0.01 s), the `client` unit tests 59 in 0.31 s, `far_lod` 6.5 s.

### What went wrong

- Clippy `double_must_use` on `voxel_owned` (an `impl Iterator` is already `must_use`): the attribute is gone.
- My first lint run piped cargo through `tail`, which hid the failure behind exit code 0. The later runs print cargo's own exit code.

### Issues encountered

- `far_lod::a_return_visit_shows_cached_tiles` failed again in the run of all three `far_lod` tests at once ("0 from cache" on the return visit) and passed 3 of 3 alone: the laptop's known flake (step 5c above), not touched here.
- The tiles stay in the arena under the squares, hidden: at far view 256 that is about 2.45 M vertices (37 MiB) more beside the sections' 2.45 M. They could be dropped while a square is drawn from sections, at the price of a hole when the square loses its sections before its tiles are back. Left as it is until part 2 measures the cost.

## Part 2, step 5d, part 2: generation ahead by default, the switch, two faults found (2026-12-20, in progress)

### What was done

- **Generation ahead is on by default** (the 4b follow-up, since the client draws sections now). `ServerConfig::voxel_lod_ahead` is `VOXEL_LOD_AHEAD_AUTO` (−1) unless set: `voxel_lod::ahead_radius(view_distance)` = 16 · the view distance and at most 12 chunks of it (the client's rings grow with the full-data distance up to `MAX_RING_BASE` only), so 192 columns for a view of 12 or more; 0 still turns it off. The embedded server of a single-player world uses the same default; tests set 0 where the rings are not what they are about.
- **A switch, "Voxel far view"** (`Settings::voxel_lod`, on by default; Weak PC turns it off; Advanced graphics page; a scenario sets it with `voxel_lod`). Off: no square is asked for, the tiles are shown everywhere, and the embedded server does not generate the rings ahead (`SessionConfig::voxel_lod`, read when the world is opened). It is what the before/after measurement needs on one build, and T1-56 wants a switch for every visual feature.
- **The bench route** counts the squares on the GPU too: `frames.csv` gets a `far_squares` column and `summary.txt` the squares at the end and their peak. Two scenarios: `far-256` (a circle at far view 256 with the voxel far view) and `far-256-tiles` (the same with it off).
- **Two faults found by the first run of the whole path without a GPU** (`client/tests/voxel_lod.rs`: a single-player world on the embedded server, the nearest ring of squares, the switch off and on):
  1. **The server dropped LOD sends over its cap.** Tiles and sections shared a count of 64 sends in flight, and a request that found it full dropped the rest of its answers. The client asks for a missing key again only after 10 s, and it holds up to 1,024 section keys at once (so that squares the server cannot answer yet do not hold the others back): while the rings are being generated, nearly every answer was dropped and came at the next 10 s tick, a few squares per tick. The squares nearest the player, asked first, were the last. A send now takes a slot of a semaphore and waits for a free one; voxel sections never take 16 of the 64, so tiles keep flowing behind a burst of sections.
  2. **A section asked for before its column was complete waited for the retry even once the server had it.** The server answers a request once, and announces a section the moment it is served; the client only marked the pending key "not trusted". The announcement now makes the client ask again in its next update (the answer may still be older than the change, so it is asked once more when it comes, as before). The server now also names the sections of a column that has just completed and holds nothing (answered empty), which it was silent about.
- **A flaky test of T1-60 made deterministic.** `far_lod::a_return_visit_shows_cached_tiles` asserted that the return visit shows tiles from the disk cache. Over loopback the embedded server's copy usually wins the race with the disk: 2 of 4 runs failed before this task, 6 of 7 today. It is `a_return_visit_reads_the_cache` now: both visits look their tiles up (`Session::far_cache_lookups`), the first shows none from the cache and writes the cache folder. That a cached tile is shown before any answer is `client::far`'s unit test; the integration test prints how many were.
- **Tests:** `voxel_lod::the_rings_are_generated_as_far_as_the_client_reaches`; `a_server_keeps_an_empty_dimension_from_generating_rings` with the default radius; `settings::presets_set_quality_and_custom_is_detected` (Weak PC off, a preset keeps the switch until it is changed, `with_live`); `scenario::a_scenario_switches_the_voxel_far_view`; the end-to-end `voxel_lod::squares_from_sections_show_in_a_single_player_world`.
- **Docs:** `lod.md` (the default radius, the in-flight slots, the announcements), `client-menu-and-updater.md` (the switch), `testing-and-benchmarks.md` (the scenarios, the `far_squares` column), the task file.

### Numbers

`server` tests in release, the owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, Windows), 1 run, with generation ahead on in every server the tests start: about **68 s of test time** in all (the first release build of the test binaries took 16 min on this machine). The longest: `voxel_lod_ahead` 29.8 s, `backpressure` 20.2 s, `entities` 5.5 s, `join` 4.7 s, `regions` 3.4 s. There is no run of the same suite on this machine with the default off to compare (the 4b numbers were taken on the VM); the CI time before and after is the comparison.

Test times, **debug** test build, the same machine, 1 run each: `client` unit tests 60 in 0.3 s; `far_lod` 3 tests 6.4 s and 6.2 s (twice, both green); `session` 6 tests 6.5 s; the end-to-end `voxel_lod` test 14.6 s: **the nearest ring (4 level-1 squares, 375,204 vertices) drawn from sections 11.9 s after the world opened**, with 2 threads; the same ring back **0.19 s** after the switch was turned on again. Before the two fixes that test ran into 120 s with 29 of 81 squares, the nearest ones missing.

### What went wrong

- A test I added landed inside another test's function (my edit matched two comment lines that were followed by more code): clippy's `unnameable_test_items` and `dead_code` caught it.
- Command-line substitutions with `|` inside the replacement text cut two files up (`bench.rs`, `conn.rs`): restored or repaired, and done with edits instead.
- My end-to-end test first waited for the two nearest rings, 16 squares. It ran into its deadline, and that is how the two faults were found. Its second part then failed because I had forgotten to switch the voxel far view on again in the test itself.
- Temporary prints on both sides located each fault: the server's "found 32 of 32" with nothing reaching the client between the 10 s ticks, then the client's "tainted drop" of every answer at a tick.

### Issues encountered

- **`server::tests::determinism::scripted_route_matches_the_golden_hash` fails on this laptop, before and with these changes:** the route's hash is `0x03e3da37` in a debug and in a release build alike, the golden value is `0x170d_4d5d`. Debug and release agree, as the test's first purpose says; the value differs from CI's (Linux, green), so the simulation is not the same on every platform, which the test's second purpose says it must be (T2-03: a Windows client of a Linux server would be affected). The test touches world generation and physics only, nothing of this task. Not fixed here; noted for the owner in the queue.
- With the switch off in a world that was opened with it on, the rings already generated stay on disk (harmless); with it on in a world opened with it off, the embedded server generates nothing until the world is opened again (the squares keep their tiles meanwhile). The server is not told of the change during play.
- **Generation ahead looks slower than ADR-0023 estimates.** The ADR says about 116,000 columns in 11–23 s of 4 threads. A **debug** build on the laptop needed about a minute for the first 4,100 columns (the squares of levels 1 and 2 around 8 chunks) with 2 threads, while the client's asks were answered as soon as the sections existed. Each ahead column is looked up on disk, generated at background priority and written back, and the pyramid runs on a low-priority thread. The release measurement is next; if the whole rings take minutes there too, the ADR's number has to be corrected and the owner told (the rings appear around a player over minutes, not seconds; a dedicated server does it once per area).
- The client's window of 1,024 keys in flight is filled nearest squares first, but a key keeps its place until it is answered: a square that becomes nearer (the player moved, its level changed) or loses held sections (an edit) waits for answers of keys that were asked before it. Not seen in the runs so far. If it shows, nearer squares can take the places of farther keys, which are asked again later.

## Part 2, step 5d, part 3: how fast the rings come (2026-12-20, in progress)

### What was done

- **Generation ahead was paced to an eighth of what it is now.** The server kept at most 8 ahead columns in flight, and an ahead column frees its place only after two tick boundaries: the storage's answer that the column is not on disk, then the finished generation. So the limit was a rate per 100 ms: **81 columns per second**, in a release build as in a debug one. The rings of a view of 12 (116,000 columns) would have taken 24 minutes; ADR-0023 says 11–23 s of 4 threads (it counted the pyramid's speed). With 64 in flight: **628 columns per second**: about 3 minutes for the whole rings and about 45 s for those of levels 1–3, on the owner's laptop with three threads.
- A test keeps the rate honest: `voxel_lod_ahead::rings_are_generated_ahead_at_a_measured_rate` prints it and fails when the first sixteen footprints (4,096 columns) take more than 30 s (with 8 in flight: 48 s).
- The scenarios `far-256` and `far-256-tiles` warm up 180 s: the rings are not all generated before that.
- ADR-0023 got the measurement next to its estimate; its decision is unchanged. `performance-budgets.md` has a row; `lod.md` the numbers.

### Numbers

The owner's laptop (ASUS TUF Gaming FX505DU, Ryzen 7 3750H, Windows), release, 1 run each.

- Generation ahead, 3 threads, nobody in the world (`rings_are_generated_ahead_at_a_measured_rate`): 8 columns in flight: 19 level-4 footprints touched in 60.0 s, **81 columns/s**; 64 in flight: 64 footprints (16,384 columns) in 26.1 s, **628 columns/s**.
- End to end, a single-player world, 2 threads (`client` test `voxel_lod::squares_from_sections_show_in_a_single_player_world`): the nearest ring, four level-1 squares of 375,204 vertices, drawn from sections **1.98 s** after the world opened (11.92 s with 8 in flight); the ring back **0.14 s** after the switch was turned on again; the test 3.3 s in all.
- **Not measured:** the frame time with and without the squares. That is the game with a window on the GPU, the owner's run on the laptop (the scenarios are ready); it is also what the cost label of the switch has to come from.

### What went wrong

- The first run of the rate test failed its own bound (sixteen footprints in 30 s): that was the finding, not a mistake of the test. The second run, with 64 columns in flight, passed in 26 s.

### Issues encountered

- 628 columns per second is the tick pacing again (64 per 100 ms), not what the machine can generate. More columns in flight would be faster, for longer turns of the world thread while the columns arrive (their records and a copy of their sections for the pyramid, per tick). The right number wants the frame time measured while the rings generate: the bench route's warm-up, which does not record frames. Left at 64.

## 2026-12-22: CI fix and the edit-after-restart test (cloud autopilot)

### What was done

- CI was red on the last two commits of step 5d: `voxel_lod_sections_are_announced_and_served` still expected every announced section to hold something, although the server now also announces the empty sections of a completed column. The test accepts empty answers and requires at least one section that holds something. The unit test `a_complete_section_column_answers_its_empty_sections` now checks that both kinds are announced.
- `voxel_lod_rings_are_generated_ahead` covers an edit after a restart: the player digs, and the level-4 section of that footprint is announced, which only the refill can cause. Negative control (1 run): with the `refill_voxel_lod` call commented out the test fails at its 120 s deadline.
- The same test's restarted server now sets `voxel_lod_ahead = 0`. It had run with the default, which has been "on" since 2026-12-20, so "served before any column arrives" was not what it checked.
- Run on a cloud VM (4 vCPU): fmt; clippy with `-D warnings` on the workspace (after the first fix) and on `server` (after the new test); `cargo test --release -p server` (after the first fix); the two voxel LOD join tests (after the new test).

### What went wrong

- A release run of the whole workspace's tests did not finish compiling in 22 minutes (thin LTO for every test binary) and was stopped; CI runs the workspace.

### Issues encountered

- What is left needs the laptop: the `far-256` and `far-256-tiles` runs, their screenshots, and the frame time while the rings generate.
