# T1-60. Async LOD geometry, one GPU buffer arena, disk cache

- **Status:** needs-owner (cloud part done 2026-12-07; owner: frame-time check while flying on the laptop)
- **Depends on:** — (works with today's height tiles; T1-59 sections reuse it)
- **Owner:** agent (cloud autopilot); the feel check on the laptop becomes `needs-owner`

## Goal

Loading, meshing and unloading far geometry never stalls a frame, and returning to a seen area shows the far view at once.

Owner request (2026-12-07), from the [Voxy review](../../docs/research/voxy-review-2026-12-07.md): async geometry and memory management (its `BasicAsyncGeometryManager`, `AsyncNodeManager`, `BufferArena`). Ideas only, never code.

## Today (`lod.md`)

- **Meshing:** far tiles are meshed on the main thread, ≤ 1.5 ms per frame.
- **Buffers:** each tile has its own vertex buffer.
- **Cache:** none on disk.
- **Requests:** not checked against the player's position.

## Deliverables

1. **Buffer arena (`render`).**
   - One large vertex buffer (and index buffer, if used) for all far meshes, with a sub-allocator: free list of ranges by size class, coalescing on free. It grows by adding a new block, never by copying on the frame path.
   - Ranges are handed out by a handle; a freed range is reused only after the GPU finished the frames that used it (frame fences).
   - Fragmentation and the high-water mark are shown on F3.
   - A reference allocator (a plain `Vec` of ranges) is compared with the optimized one in tests.
2. **Async node manager (`client::far`).**
   - Requests, meshing, upload and eviction run as jobs with priorities: distance, view direction, whether the node fills a hole.
   - Meshing runs on the worker pool, not the main thread.
   - Uploads go through the T1-50 GPU upload budget.
   - The main thread only sends finished ranges and swaps draw lists.
   - Requests are re-checked against the player's position before they are sent, and dropped when stale.
3. **Never a hole.** A coarser node stays drawn until all its replacements are in the arena. Keep the existing 3 s limit (T1-33) for nodes no one replaces.
4. **Client disk cache.**
   - Key: world, dimension, level, position, version. A tile or section received once is written to disk, compressed with zstd like columns.
   - On return it is drawn from the cache and refreshed from the server only when `LodChanged` (T1-43) or the version says it is stale.
   - Size limit with least-recently-used eviction; a setting for the limit.

## Acceptance (numbers on the bench route, far view 256 and 512; VM numbers marked)

- Main-thread time spent on the far view: before and after, p50 / p99 / max per frame.
- No frame above the frame budget (16.7 ms at 60 FPS) caused by far work while flying at sprint speed on the route. Frame-time histogram before and after.
- Time until the far view is complete on a return visit, before and after the cache.
- GPU memory of far meshes, before and after the arena.

## Deliverables (other)

- **Tests:** arena allocate / free / reuse-after-fence; eviction order; cache round trip and invalidation by `LodChanged`.
- **Benchmarks:** allocator ops; meshing per tile on a worker.
- **Docs:** `lod.md`, `performance-budgets.md`.
- **Report:** `task-reports/t1-60-async-lod-geometry-and-buffer-arena.md`.
