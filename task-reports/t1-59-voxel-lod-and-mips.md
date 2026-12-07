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
