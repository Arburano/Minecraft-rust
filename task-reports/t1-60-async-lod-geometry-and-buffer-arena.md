# T1-60. Async LOD geometry, one GPU buffer arena, disk cache — report

## What was done

Three commits, one per part.

1. **Meshing on workers** (`client::far`): received tiles are handed to the job pool's background workers, at most 16 at once. Meshes come back over the far view's own channel; the loading queue drains the pool's completion queue and would otherwise drop them. A `clear` (travel) bumps a generation, so older work is dropped. Without a pool (headless sessions, tests) tiles are meshed inline within 1.5 ms, as before. `UpdateCost::far` records the far view's main-thread time, and the new `client` example `far_mesh_main_thread` compares both paths.
2. **Buffer arena** (`render::arena`, `render::far`): all far meshes share 32 MiB vertex buffers. The allocator uses best fit by size with the lowest offset among equals, and free neighbors merge; it is compared step by step with a slow reference allocator over 5,000 random operations. Tiles are uploaded with `queue.write_buffer`, each block is bound once per frame, and visible ranges are drawn in order. F3 shows blocks, use, free ranges, the largest free range and the peak.
3. **Disk cache** (`client::far_cache`): tiles from the server are written by their meshing worker.
   - **Where:** single-player in the world folder; servers in `servers/<address>/lod_cache` under the data folder.
   - **Format:** one zstd file per tile, with the block registry's fingerprint, so another mod set never reads them.
   - **Read-back:** a needed tile that is not shown is read on a worker and drawn at once. The server is still asked, and its copy replaces the cached one.
   - **Size:** least recently used files go above 256 MiB per world, pruned on a background thread when the session opens.

**Tests:**
- worker meshing, and a clear dropping old work;
- cached tiles show before the server answers;
- cache round trip, registry mismatch and damaged file;
- pruning keeps the most recently used;
- the arena against the reference allocator, plus edge cases;
- a single-player return visit through the real session (`far_lod.rs`).

**Checks:**
- `cargo clippy -p render -p client --all-targets` with `-D warnings`: clean.
- `render` tests: 79 passed.
- `client` far tests: passed.

**Numbers** (cloud VM, 4 vCPU, release; VM numbers):

| What | Inline (before) | Workers (after) |
| --- | --- | --- |
| Main thread per frame while meshing a far view of 1024 chunks (304 tiles), p50 | 1.68–1.70 ms | 0.35–0.45 ms |
| Same, p99 | 1.80–1.82 ms | 0.48–0.66 ms |
| Same, in total | 50–54 ms | 7–12 ms |
| All tiles shown after | 505–539 ms | 337 ms |

- **Method:** `far_mesh_main_thread 1024 3`, 3 runs. One run on workers had a single 3.1 ms frame; the cause was not found and may be VM noise.
- **GPU memory** (`far_preview`, far view 256, 144 tiles, 1.74 M vertices): before, 26.6 MiB in 144 buffers; after, one 32 MiB block (26.6 MiB used). The arena reserves up to one block more than it uses.
- **Same picture:** `far_preview` before and after differs in 3,077 of 921,600 pixels, which is draw-order noise on coplanar faces. The old code differs from itself by 3,292 pixels between two runs, because its tile order came from a `HashMap`.
- **Return visit** (single-player, far view 256, 3 runs): 119–120 tiles drawn from the cache. The embedded server on the same machine answers so fast that every tile is shown by the time the player joins, cached or not (129–152 ms). The cache's gain is for servers with a round trip; that was not measured.

## What went wrong

- A scripted edit first failed on a doc line it expected differently, and a quick `sed` "fix" dropped a word ("and") from the module comment. It was put back when the edit was re-run.
- A pixel comparison first reported "identical" because of a wrong `&&`/`||` chain in the shell; it was redone and counted properly.
- Clippy flagged an unused import (the old per-tile `create_buffer_init`) and a borrow conflict when setting the cache on a dimension change inside the link loop; both fixed.

## Issues encountered

- **Deviation, fences:** the task asked to reuse a freed range "only after the GPU finished the frames that used it". wgpu already orders `queue.write_buffer` after every earlier submission, so immediate reuse is correct. No fence tracking was added; the reason is written in `render::arena`.
- **Deviation, cache refresh:** the cache does not save requests. Every tile is still asked for, so an edit made by others while the player was away is never kept. Skipping unchanged tiles needs a tile version in the protocol (a follow-up).
- **Not done:**
  - meshing order follows arrival order: nearest first, by request order. There is no re-prioritisation by view direction or by holes;
  - the cache size limit is a constant (256 MiB) in `SessionConfig::far_cache`, not a menu setting yet;
  - a request already sent is not cancelled on the server when the rings move.
- **Owner check (laptop):** fly at sprint speed with the far view at 512 and check that far work causes no frame over 16.7 ms (F3 and a frame-time capture), and look at the F3 arena line. The task is `needs-owner` until then; T1-61 depends on it.
