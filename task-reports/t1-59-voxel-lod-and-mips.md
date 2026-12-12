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
