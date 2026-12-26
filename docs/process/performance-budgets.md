# Performance budgets

The single source of numbers. Change here and in PRD §1 at the same time. Status: **Target** — a commitment; **Hypothesis** — not yet measured; **Measured** — a benchmark exists (marked with what it ran on).

**Where laptop numbers come from (T1-65, T1-66).** In-game numbers (FPS, 1 % lows, frame time, spikes, memory) come from test-mode scenarios run on the owner's machines (`docs/process/testing-and-benchmarks.md`, "Test mode"); the launcher pushes the run's report to the `test-reports` branch, where cloud sessions read it. A row updated from such a report names the scenario, the machine and the report folder.

## Engine core (client and server)

| What | Value | Status |
| --- | --- | --- |
| Job scheduler: submit + complete overhead | ≤ 2 µs per job | Measured (VM: ≈ 0.37 µs/job under load, ≈ 0.57 µs idle round trip; `engine-core` bench `jobs`, [details](../research/job-scheduler-2026-11-15.md)) |

## Client

| What | Value | Status |
| --- | --- | --- |
| FPS on iGPU / GTX 1050, 12 chunks | ≥ 60, 1% low ≥ 45 | Measured on the iGPU (bare-metal Vega 10, DX12, path Bi, T1-15 fly route at **High 16 chunks**, 3 × 30 min): average **257.9–295.8 FPS**, 1% low **50.9–103.0** ➔ met; GTX 1660 Ti 325.6 / 93.8 (1 run). GTX 1050 not verified (open question 12); [stage 1 exit review](../research/stage-1-exit-2026-11-28.md) |
| Frame spike | none > 33 ms over 30 min of walking | Measured deviation (bare-metal Vega 10, T1-15 fly route at High 16 chunks over new terrain, 3 × 30 min): **36–189** frames > 33 ms, max **114.9–119.6 ms**; GTX 1660 Ti 98 frames, max 94.6 ms. T1-25 quick check (300 s, pre-T2-08 build): Vega 10 walk at 12 chunks **3** frames > 33 ms; fly at 16 chunks 143, mostly light-index removals (fixed: one write per z slice, VM 1.2 → 0.026 ms per 936 removals) and GPU-bound `acquire`; GTX 1660 Ti paced at ≈ 33 ms by vsync on switchable graphics (`--no-vsync` for engine cost). After T1-25 (bare-metal laptop, 6 × 30 min, [full run](../research/t1-25-2026-11-28/full-after-fix.md)): Vega 10 walk at 12 chunks **9 / 0 / 8** frames > 33 ms; all but one are driver and power-state pauses during two power cuts (laptop on battery for a few seconds; accepted by the owner 2026-11-29). Fly at 16 chunks: Vega 10 **1** (was 36–189), GTX 1660 Ti **5** (was 98, mostly vsync `present`). `upload_light` 0.00 ms in all runs. Engine spikes left, one each per 30 min: `generation` 51 ms, `ticks` 31 ms, `prepare` 32 ms ([T1-26](../../tasks/stage-1/T1-26-single-engine-spikes.md)). T1-26 (VM): unloading a row of columns no longer scans all stored light (3.5–4.7 ms → 22 µs per 37-column row; the route's `update` max 13.7 → 7.6 ms); laptop re-run pending. Target kept; [T1-25](../../tasks/stage-1/T1-25-frame-spike-attribution.md); [stage 1 exit review](../research/stage-1-exit-2026-11-28.md) |
| Minimum full-data distance | 8 chunks (Low), 12 (default), 16 (High), 24 (Ultra, owner request 2026-12-01); slider up to 32 (T1-31) | Measured: High (16 chunks) runs on the Vega 10 above the FPS target (T1-15); spikes as in the row above. Ultra (24) is not measured on the laptop yet. Buffer need (cloud VM, `client` example `capacity_probe`, classic_plus, 1 run): 1.9 M quads / 1,493 light bricks at 16 chunks, 4.1 M / 3,087 at 24, against 8 M / 8,192 of capacity. T1-31: the indirection grew to 80 columns, so the slider reaches 32; quad capacity 12 M (expected need ≈ 7.2 M at 32, extrapolated, not measured). The owner asked for 128 chunks of full data; that is (2·128 + 5)² ≈ 68,000 columns, ≈ 30× the area at 24, so it stays out of reach of this design (memory, meshing, light bricks); farther terrain comes from LOD, up to 1024 chunks (T1-31) |
| Distance with LOD | 64 chunks on GTX 1050 | Target (stage 5) |
| Client RAM, 12 chunks | ≤ 1 GiB internal budget; ≤ 2 GB external target | Measured (bare-metal Ryzen 7 3750H, Windows 11, process working set sampled every second, T1-15 fly route at High **16** chunks, 4 × 30 min): peak **324–346 MiB**, average 247–325 MiB ➔ met with ≈ 3× margin (stage 1 exit ≤ 1.5 GB also met). Shared GPU memory of the iGPU driver is not necessarily in the working set; [stage 1 exit review](../research/stage-1-exit-2026-11-28.md) |
| Cold start to menu | ≤ 5 s | Measured (bare-metal Ryzen 7 3750H, Windows 11, `scripts/cold_start.ps1`, 3+ runs): first cold run **1.64 s**, warm runs **0.85–0.96 s** ➔ target met (> 3× margin); T1-15 runs 1.31–1.67 s (4 runs, [stage 1 exit review](../research/stage-1-exit-2026-11-28.md)); [Wave 3 summary](../research/bare-metal-2026-11-22-wave3/summary.md), [T1-13 report](../../task-reports/t1-13-client-app-and-menu.md) |
| Joining a server until control | ≤ 5 s with asset cache | Target |
| GPU geometry time | ≤ 8 ms per frame on iGPU | Measured on real terrain (12 chunks, 277k quads: Radeon RX Vega 10 DX12 path Bi **1.52 ms** median, path B **1.96 ms**; GTX 1660 Ti **0.44 ms**; [Wave 2 summary](../research/bare-metal-2026-11-22-wave2/summary.md), [T1-11 report](../../task-reports/t1-11-renderer-terrain.md)) |
| CPU command recording | ≤ 1 ms per frame | Measured (Vega 10 DX12 real terrain: prepare + record **0.06 ms** median, **0.12 ms** p95, **0.20 ms** p99; [Wave 2 summary](../research/bare-metal-2026-11-22-wave2/summary.md)) |
| Terrain renderer CPU per frame (cave traversal + `prepare` + pass recording), 12 chunks | inside the ≤ 1 ms recording budget | Measured (bare-metal Ryzen 7 3750H + Vega 10 DX12: cave traversal 48–61 µs, `prepare` 8.9–9.3 µs, recording 9–17 µs, total prepare + record median **0.06 ms**, p95 **0.12 ms**; [Wave 2 summary](../research/bare-metal-2026-11-22-wave2/summary.md)) |
| Cave culling | ≥ 50% of units discarded in a cave | Measured (generated world seed 7, camera in a cave at y −49.5: 76% at 8 chunks, 77% at 12 chunks of mesh chunks with geometry in the frustum; [T1-11 report](../../task-reports/t1-11-renderer-terrain.md)) |
| Block edit until ready for upload (set_block + re-mesh of affected mesh chunks + batch re-copy) | inside one frame (≤ 16.7 ms at 60 FPS) | Measured after T1-16 (bare-metal Ryzen 7 3750H, 3 runs × 100 edits, `client` example `edit_latency`): break surface block p50 **0.92–1.02 ms** (p95 ≤ 1.71 ms), place block in air p50 **0.84–1.01 ms** (p95 ≤ 2.08 ms), underground torch p50 **0.75–1.06 ms** (p95 ≤ 1.63 ms) ➔ all edits complete in ~1 ms, 16× inside ≤ 16.7 ms frame budget; [Wave 3 summary](../research/bare-metal-2026-11-22-wave3/summary.md), [T1-16 report](../../task-reports/t1-16-light-fast-world-path.md) |
| GPU upload per frame (mesh batches + light bricks handed to the GPU in one frame, T1-50) | within the "Chunk uploads per frame" setting (default 4 MiB, Weak PC 1 MiB); nearest first, the rest next frame | Measured (cloud VM, 4 vCPU, 1 run each, `load_rate 16 3 classic_plus 4`, 60 FPS simulated, load budget 2 ms; bytes counted, no GPU): no limit p99 **1.41–1.42 MiB**, max **2.35 MiB** per frame; 4 MiB: p99 1.48, max 2.21 (never binds on the VM); 1 MiB: p99 0.99, max **1.00**; 0.5 MiB: max **0.50**. Fill time of radius 16 unchanged (3.1–3.2 s), nothing left pending. `render_updates` max 5.3–5.8 ms without a limit vs 2.0–3.3 ms with one (VM noise; 1 run). GPU frame-time spikes: laptop check pending. [T1-50](../../tasks/stage-1/T1-50-graphics-follow-ups.md) |
| `fast_mesh` of a 32³ mesh chunk | ≤ 0.2 ms p50 on a 4-core desktop | Measured (bare-metal Ryzen 7 3750H: ≈ 54 µs on the T0-12 corpus, seed 0, median of 3 runs [VM: ≈ 49 µs]; `mesh` bench `mesh_chunk/fast_mesh`, [T0-16 summary](../research/bare-metal-2026-11-21/summary.md)) |
| Gather + masks of a 32³ mesh chunk | ≤ 100 µs p50 | Measured (bare-metal Ryzen 7 3750H: 79.6–83.6 µs, median 82.0 µs [was 112.8 µs in T0-16]; target met after T1-04 division-free addressing; `mesh` bench `mesh_chunk/gather_masks`, [T1-04 summary](../research/bare-metal-2026-11-22-t1-04/summary.md)) |
| Mask update per edit | ≤ 20 ns | Measured (bare-metal Ryzen 7 3750H: ≈ 4.4 ns on the T0-12 corpus [VM: ≈ 3.7 ns]; `mesh` bench `mesh_chunk/mask_update`, [T0-16 summary](../research/bare-metal-2026-11-21/summary.md)) |
| Render batch copy after an edit | ≤ 50 µs | Measured (bare-metal Ryzen 7 3750H: ≈ 1.7 µs full re-copy of a 64³ batch, 5 410 quads / 42.3 KB on the T0-12 corpus; sub-range copy ≈ 0.17 µs [VM: ≈ 1.2 µs / 0.15 µs]; `mesh` bench `mesh_chunk/render_batch`, [T0-16 summary](../research/bare-metal-2026-11-21/summary.md), [T0-05 report](../../task-reports/t0-05-mesh-render-batches.md)) |
| Lighting: add / remove per edit | ≤ 100 / ≤ 200 µs p95 | Measured (bare-metal Ryzen 7 3750H, 3 runs: T0-12 corpus with 8 torches/section — add ≤ 2.8 µs p95, remove ≤ 14.2 µs p95; synthetic worst cases ≤ 24.7 / ≤ 20.5 µs p95 [VM 4 vCPU Xeon 2.1 GHz: add ≤ 3.4 µs, remove ≤ 16.8 µs, worst ≤ 24.5 µs p95]; `light` bench, [T0-16 summary](../research/bare-metal-2026-11-21/summary.md), [T0-08 report](../../task-reports/t0-08-light-incremental-bfs.md)) |
| Lighting through the world path (snapshot + import + relight + export) | accepted for stage 1 (owner 2026-11-22); T1-16 target ≤ 100 / 200 µs p95 for non-sky edits, or the best reachable with the owner's agreement | Measured after T1-16 on laptop (bare-metal Ryzen 7 3750H, `light` bench `world_light`): torch place/restore p50 **332–337 µs**, p95 **515–524 µs**; stone placed on the surface p50 **317–319 µs**, p95 **470–488 µs**; roof over 60-block shaft p50 **10.9 ms**, p95 **13.5–13.7 ms**; initial light per column p50 **7.9 ms** (Criterion: 8.38 ms); T1-31 (cloud VM, 4 vCPU, `light` example `initial_light`, 169 columns, seed 7, 1 run each): sections whose whole 3 × 3 × 3 box is covered from the sky and has no emitter are set dark without a BFS (`buried`, checked against the BFS by `buried_shortcut_matches_full_relight_at_full_height`): p50 **7.68 → 3.76 ms** (classic), **6.92 → 2.92 ms** (classic_plus); computed sections per column 11.0 → 4.8 and 10.1 → 3.8; [Wave 3 summary](../research/bare-metal-2026-11-22-wave3/summary.md), [T1-16 report](../../task-reports/t1-16-light-fast-world-path.md); T1-34 (cloud VM, 4 vCPU, `light` bench `world_light` in `--test` mode, seed 7, 2 runs; VM numbers): **snapshot path** torch place p50 **330–331 µs**, p95 **364–370 µs**; stone on the surface p50 **375–376 µs**, p95 **685–691 µs**; roof over 60-block shaft p50 **12.1 ms**, p95 **14.2–14.7 ms**. **Persistent light window** (ADR-0020, all 865 edits through it): torch place p50 **108–168 µs**, p95 **185–223 µs**; stone on the surface p50 **11–18 µs**, p95 **29–50 µs**; roof over 60-block shaft p50 **122–211 µs**, p95 **195–347 µs**. Initial light per column with tall boxes and the open-sky shortcut (`initial_light` example, 169 columns, 2 runs after vs 1 before): p50 **4.94 → 1.28–2.02 ms** (classic), **2.87 → 1.28–1.77 ms** (classic_plus); computed sections per column 4.8 → 3.2 and 3.8 → 2.6. T1-35 (cloud VM, 4 vCPU, same bench, 1 run before, 2 after; VM numbers): the window exports only the relit cells; torch place p50 **99 → 43–49 µs**, p95 **165 → 71–83 µs** ➔ ≤ 100 µs p95 met on the VM for torch edits; stone on the surface p95 **50 → 3–4 µs**; roof over a 60-block shaft p95 **205 → 112–134 µs** (place), **128 → 50 µs** (remove); [T1-35 report](../../task-reports/t1-35-light-edits-under-100-us.md) |
| `get` in a section | ≈ 3.8 ns | Measured (bare-metal Ryzen 7 3750H: 3.03–3.15 ns paletted, 0.85 ns single, 1.14 ns direct; T0-12 corpus 2.91–2.99 ns paletted; target met after T1-04 division-free addressing [was 8.3–8.8 ns in T0-16]; `world` bench `section_get` / `section_corpus/get`, [T1-04 summary](../research/bare-metal-2026-11-22-t1-04/summary.md)) |
| `set` in a section, any bit width | ≤ 10 ns | Measured deviation (bare-metal Ryzen 7 3750H: 11.4–17.5 ns across widths [improved ~1.8× from 12.7–29.4 ns in T0-16]; T0-12 corpus 11.7–20.4 ns; target kept, follow-up in stage 1; `world` bench `section_set` / `section_corpus/set`, [T1-04 summary](../research/bare-metal-2026-11-22-t1-04/summary.md)) |
| `unpack_into` per section | ≤ 5 µs | Measured (bare-metal Ryzen 7 3750H: ≈ 2.8–3.0 µs paletted, 0.14–0.16 µs single/direct; T0-12 corpus ≤ 3.91 µs paletted, 0.15 µs single [VM: ≈ 2.9–4.1 µs paletted, < 0.1 µs single/direct; corpus ≈ 3.3 µs / 0.08 µs]; `world` bench `section_unpack_into` / `section_corpus/unpack`, [T0-16 summary](../research/bare-metal-2026-11-21/summary.md)) |
| World map `get_block` / `set_block` | within 2× of section `get` / `set` (owner decision 2026-11-22: target kept, optimize later where possible) | Measured deviation (VM 4 vCPU Xeon 2.1 GHz, 3 runs, 4,096 random cells on the T0-12 corpus, 64 columns): `get_block` ≈ 9.2–9.7 ns (2.8× section `get` ≈ 3.3 ns), `set_block` ≈ 44–50 ns (2.4× section `set` ≈ 19 ns, includes heightmap and dirty tracking); the 2× proposal is not met; `world` bench `world_map`, [T1-01 report](../../task-reports/t1-01-world-columns-registry.md). T4-03 section versions (grid terrain cache): `map_set_4096` +≈ 6% (VM, 2 before/after pairs: 134→143 µs and 147→157 µs per 4,096 edits, ≈ 2 ns per changed block); `get_block` unchanged. T1-52 (VM 4 vCPU Xeon 2.3 GHz, 3 runs): random cells: section `get` 8.2–8.5 µs, `get_block` 22.7–25.0 µs (**2.7–3.0×**, not met: one more dependent load, column slot → sections → section; arithmetic is already shifts), section `set` 74–80 µs, `set_block` 155–166 µs (**2.0–2.1×**). Coherent 16³ walk over 8 sections (`world` bench `map_walk`): section `get` 7.2–7.9 µs, `get_block` 19.2–20.6 µs (2.6–2.7×), read cursor `WorldMap::reader` 11.4–12.1 µs (**1.5–1.6×**, met for runs of nearby reads) |
| Fallback asset conversion | — (feeds "Cold start to menu ≤ 5 s") | Measured (VM 4 vCPU Xeon 2.1 GHz, 3 runs): all 16 fallback textures generated + converted with mip chains ≈ 39–42 µs, 21,824 bytes; cache entry decode ≈ 1.2–1.5 µs; `assets` bench, [T1-07 report](../../task-reports/t1-07-assets-fallback-and-cache.md) |
| World save / load (region format v1) | — (background job; no frame budget) | Measured (VM 4 vCPU Xeon 2.1 GHz, 3 runs, T0-12 corpus, 8 sections/column, no light): one column save 0.34–0.38 ms incl. 2 fsyncs, load 42–47 µs; 625 columns (12-chunk radius) save 31.7–32.1 ms, load 28.6–34.2 ms; 680 B/column compressed (3.9 KB raw); `world` bench `world_storage`, [T1-02 report](../../task-reports/t1-02-world-save-format.md) |
| World generation per column | ≤ 1 ms per core incl. packing (owner 2026-11-22: reach it where reasonable, not at the cost of rewriting the project) | Measured (VM 4 vCPU Xeon 2.1 GHz, 3+2 runs): all stages 0.28–0.37 ms, packing into sections 0.26–0.32 ms (was 1.46–1.66 ms before the `from_blocks` rewrite), 64 columns on 4 threads 6.0–7.8 ms; `worldgen` bench `pipeline`, [T1-03 report](../../task-reports/t1-03-worldgen-pipeline.md). Climate engine (T1-17, VM, 1 run): all stages 0.35–0.39 ms (classic in the same run 0.32–0.38 ms), surface pass 58 µs per 256 block columns (classic 16 µs), 64 columns on 4 threads 7.1–8.0 ms. T1-17 part 2 (VM, 2026-11-30, before 1 run / after 2 runs): climate all stages 0.50 → 0.46–0.48 ms with rivers, spaghetti tunnels and frayed borders (the cave stage got faster), surface pass 73 → 102–105 µs, packing 0.32–0.40 ms; classic all stages 0.27 ms |
| Nearest 3×3 columns ready after spawn (generated, lit, meshed) | ≤ 0.5 s (confirmed on laptop) | Measured (bare-metal Ryzen 7 3750H, 7 low-priority workers, radius 12, y −64..320, 3 runs): **473.7–545.9 ms**, median **475.5 ms** (average 498.4 ms) ➔ target met; full radius 12 ready in 2.20 s; `client` example `flythrough`, [Wave 2 summary](../research/bare-metal-2026-11-22-wave2/summary.md), [T1-10 report](../../task-reports/t1-10-loading-queue.md) |
| Loader main-thread work per tick | apply ≤ 2 ms (T1-10) | Measured on laptop: max apply batch **0.51–1.03 ms** (2× margin under budget); whole tick max 2.37–3.48 ms at spawn, ≤ 3.62 ms while flying at 20 blocks/s; T1-37 (cloud VM, 4 vCPU, `load_rate 16 3`, 1 run before, 3 after; VM numbers): the light job's private map is built on the worker, not on the main thread, so main-thread job submission is **130.4 → 39.2–40.4 ms** over ≈ 180 updates; the longest single submission is **3.3–5.8 → 1.5–3.0 ms**, with the remaining spikes on calls that normally take 3–100 µs (scheduling on the oversubscribed VM; ≤ 1 ms per submission not verified, laptop check); [T1-37 report](../../task-reports/t1-37-main-thread-job-submission.md) |

GTX 1050 targets (FPS on iGPU / GTX 1050 and 64-chunk LOD distance) remain
**not verified on GTX 1050**: no such hardware is available (owner decision,
[open question No. 12](../open-questions.md)); the T0-14 discrete-GPU evidence
was taken on a GTX 1660 Ti, which is considerably faster and does not verify
those targets. They stay unchanged.

Bare-metal confirmation of the VM-only client rows was taken in T0-16
(2026-11-21) on the owner's laptop: three criterion runs per crate
(`world`, `mesh`, `light`), AC power, best-performance mode, machine idle.
CPU frequency could not be pinned; after ≈ 35 minutes of sustained load the
laptop dropped to its base clock (≈ 1.5× slower), so the confirmed numbers
are the boost-state ones. The misses (`get`, `set`, gather + masks) are
recorded as deviations with targets unchanged, per the owner decision —
see the [T0-16 summary](../research/bare-metal-2026-11-21/summary.md) and the
stage 1 carry-over in `tasks/README.md`.

### T1-52 graphics option costs (lavapipe, VM)

Software rasterizer numbers: they show which options share work, not what a
real GPU pays. `FRAMES=120 OPTIONS=1 cargo run --release -p client --example
screenshot -- 12` (radius 12, 1280×720, the surface view, opaque +
translucent terrain, Default profile as the baseline). Cloud VM, 4 vCPU Xeon
2.3 GHz, llvmpipe (LLVM 20.1.2, 256 bits); two runs of two interleaved
rounds each, the lower median per round kept. Between identical cases the
GPU median moves by up to ±7 %, so single-digit changes are noise.

| Case (from Default) | GPU pass ms, run 1 / run 2 | vs baseline | CPU prepare + record ms |
| --- | --- | --- | --- |
| Baseline (smooth light, AO, translucent water, texture filtering on) | 119.0 / 115.3 | — | 0.055–0.059 |
| Smooth lighting off | 134.0 / 120.2 | +13 % / +4 % (no saving) | 0.060–0.066 |
| Ambient occlusion off | 125.8 / 112.1 | +6 % / −3 % (noise) | 0.053–0.055 |
| Smooth lighting **and** AO off | 80.3 / 81.0 | **−33 % / −30 %** | 0.053–0.056 |
| Translucent water off | 120.5 / 107.2 | +1 % / −7 % (noise) | 0.051–0.053 |
| Texture filtering off | 122.5 / 112.8 | +3 % / −2 % (noise) | 0.059–0.060 |
| All four off | 80.9 / 75.0 | −32 % / −35 % | 0.054–0.057 |

- Smooth lighting and AO share one cost: either of them runs the 9-cell
  light gather in the fragment shader (`terrain-common.wgsl`,
  `terrain_shade`), so turning one off alone saves nothing. The AO cost
  label changed from Low to Medium (same as smooth lighting). A shader
  that reads only the occupancy for AO-only would make AO cheaper; not
  done here.
- Translucent water and texture filtering do not show on a software
  rasterizer (no blending or bandwidth cost visible above noise); their Low
  labels stay until the laptop run.
- CPU cost of every option is within noise (≈ 0.05 ms per frame for
  `prepare` + recording).
- Not measured here (not part of the terrain renderer): clouds, weather,
  shader-pack shadows, far LOD, upload and load budgets, resolution scale.
- Laptop run (owner check): same command with `ADAPTER_NAME=<gpu>`.

## Server

| What | Value | Status |
| --- | --- | --- |
| Tick with 500 players per node (16+ cores, players in ≥ 8 regions) | ≤ 25 ms p99, hard 50 ms | Target |
| Capacity of one region | determined by the stage 2 benchmark | Measured (T2-06, cloud VM 4 vCPU, release, real world and physics, players all in view of each other, no network): **≈ 200 players** at tick p99 ≤ 25 ms (200: 25.7 ms; 100: 5.4 ms; 400: 58 ms); 200 players in 8 regions: p99 5.8–6.8 ms. Laptop run pending (owner); [server-regions.md](../architecture/server-regions.md#implementation-on-the-real-server-t2-06-cratesserver) |
| Entity transfer between `World`s | ≤ 5 µs | Measured (bare-metal Ryzen 7 3750H: ≈ 168.5 ns despawn + spawn by `NetId` incl. index updates; `sim` bench `region_tick/entity_transfer_between_worlds`, T0-09, [details](../research/sim-regions-2026-11-20.md)) |
| 500 pathing entities in one region | tick ≤ 25 ms p99, path-job budget respected (T2-07) | Measured (cloud VM 4 vCPU, release, `entity_load`): p99 3.09 ms with the player among them, 2.53 ms at 120 blocks; ≤ 4 requests per region per tick, latency 1 tick; [simulation-and-ai.md](../architecture/simulation-and-ai.md) |
| Zone lookup per entity per tick (capability `zones`) | ≤ 100 ns with 1,000 zones (proposed, T4-08) | Measured (cloud VM 4 vCPU Xeon 2.3 GHz, `world` bench `zones_lookup`, 1,000 random positions, 2 runs): 15 ns at 100 zones, **20 ns at 1,000**, 36 ns at 4,000 (scanning every area: 2,197 ns at 1,000). 0 without the capability; [zones.md](../modding/zones.md#cost) |
| Grid physics per region tick (capability `moving_grids`), 50 grids × 1,000 blocks | ≤ 2 ms (ADR-0019, proposed) | Measured (T4-03, cloud VM 4 vCPU Xeon 2.1 GHz, KVM, `sim` bench `grids` with `--features moving_grids`, criterion 100 samples, 1 run): hovering and turning, all awake **0.25 ms**; sliding on the floor with terrain contacts **0.43 ms**; at rest (asleep) **0.023 ms** ➔ met on the VM; laptop confirmation pending |
| Grid section collider rebuild after one edit | ≤ 50 µs | Measured (same VM and bench, `grids_section_rebuild`: box merge + Rapier compound + mass update of a 1,000-block ship section): **23 µs** ➔ met on the VM |
| Allocations per grid physics tick at steady state | 0 | Measured deviation (T4-03, `sim` test `grids_alloc`, dhat): our step allocates nothing; Rapier 0.36.1 allocates ≈ 5 blocks per step without contacts (staged island solver cursors, island handle lists) and ≈ 16 with two ships resting on terrain (contact manifolds of compound shapes). Bounded by the test (≤ 10 / ≤ 100 per tick); follow-up: an upstream fix or a pooled narrow phase |
| Voxel LOD mip step (one 16³ section from its 8 children, T1-59) | ≤ 0.1 ms (≈ 10 % of a column's generation per 2 × 2 columns, ADR-0023 consequences) | Measured (T1-59 part 2, cloud VM 4 vCPU, release, `lod` bench `voxel_mip`, classic seed 7, 80 level-1 sections, criterion 100 samples, 1 run): reference **194 µs**, optimized `mip_into` **48 µs** per section (4.0×); `voxel_lod_size` (1,024 columns, both builds): optimized p50 0.03–0.06 ms, p99 ≤ 0.09 ms at every level ➔ met on the VM |
| Voxel LOD pyramid per generated column (levels 1–4, T1-59) | ≤ 0.1 ms (ADR-0023: 10–30 % of a column's generation is too much) | Measured (T1-59 part 2, cloud VM 4 vCPU, release, `lod` example `voxel_lod_size`, 1,024 columns, both builds, 1 run each): **0.14 ms per column** in batches of 64 columns, 0.28–0.31 ms p50 one column at a time ➔ not met yet (follow-up: square batches, packing without `Section::from_blocks` per ancestor); one edited section p50 15–17 µs, p99 40–50 µs ➔ well within the ≤ 1 ms per edit of `lod.md` |
| Vertices of the voxel LOD rings (levels 1–4) at far view 256 around 12 chunks of full data (T1-59 step 5a) | ≤ 3 M vertices (48 MiB) with enclosed air filled ([ADR-0024](../adr/0024-enclosed-air-in-voxel-lod.md), accepted 2026-12-12). The first estimate (`lod.md` "Budget": ≈ 4 MB of meshes up to 64 chunks) was more than an order of magnitude low | Measured (owner's laptop, Ryzen 7 3750H, release, `lod` example `voxel_lod_mesh`, 4,096 columns, seed 7, 1 run each): **11.00 M vertices (168 MiB at 16 bytes)** in `classic`, 11.15 M (170 MiB) in `classic_plus`, with the sections as the mip rule gives them: 87–91 % is the walls of caves nobody sees from outside. With the enclosed air filled, the shipped rule: **2.84 M (43 MiB)** and **1.97 M (30 MiB)**; height tiles of the same view: ≈ 2.5 M. As the client takes them (whole 256 × 256-block squares, each at the level of its center, `lod::ring_squares`): about **2.45 M (37 MiB)** in `classic`, 529 squares, estimated from the numbers per 1,000 columns. One section meshed: p50 0.005–0.03 ms, p99 ≤ 0.11 ms ([lod.md](../architecture/lod.md)) |
| Voxel LOD rings generated ahead (T1-59, ADR-0023 decision 6) | ADR-0023 estimated about 11–23 s of 4 threads for the 116,000 columns of a view of 12 | Measured (owner's laptop, Ryzen 7 3750H, Windows, release, `server` test `voxel_lod_ahead::rings_are_generated_ahead_at_a_measured_rate`, 3 threads, nobody in the world, 1 run each): **81 columns/s** with 8 columns in flight and **628 columns/s** with 64 (64 level-4 footprints, 16,384 columns, in 26.1 s). The limit is a rate per 100 ms: an ahead column crosses two tick boundaries before its place is free. So about 3 minutes for the whole rings and about 45 s for those of levels 1–3: not the estimate, which counted the pyramid only. |
| Enclosed air of a section column, found on the server's voxel LOD thread before it is served (ADR-0024) | Within the ≤ 1 ms per edit of `lod.md` (an edit touches four columns, one per level; the ADR estimated ≈ 0.2 ms) | Measured (owner's laptop, Ryzen 7 3750H, release, `lod` bench `enclosed_air`, classic seed 7, 16 × 16 columns, 64 / 16 / 4 / 1 columns per iteration, criterion 100 samples, 1 run): **58 µs** at level 1, **37 µs** at level 2, **24 µs** at level 3, **13 µs** at level 4 per column, finding it; filling it 33 / 16 / 6 / 1 µs (example `voxel_lod_mesh`): about **0.19 ms per edit** before the encoding ➔ met on the laptop |
| Far pass CPU per frame (cull, sort, record; T1-61) | No budget yet; the GPU-driven path must not grow with the far node count | Measured (cloud VM, lavapipe, `client` example `far_cpu`, 400 frames, 2–3 runs, p50): rings 117–121 µs at far view 256, 121–126 µs at 512, 128–146 µs at 1,024; with the CPU screen-space selection 143–208 µs ([lod.md](../architecture/lod.md)). Laptop numbers missing |
| Entity handoff between nodes | ≤ 50 ms p99, 0 dupes | Target (stage 6) |
| Network CPU | ≤ 1 core per 10,000 packets/s | Hypothesis |
| Nearest 3×3 columns at 2% loss, RTT 100 ms | ≤ 1 s | Measured (VM, T0-11 spike, 8 KB random columns, BBR: 0.46–0.77 s over 6 seeds; quinn's default Cubic misses it — 1.13 s worst; [details](../research/net-quic-spike-2026-11-19.md)) |
| Entity-delta latency while columns stream (2% loss, RTT 100 ms) | not blocked by chunk streams | Measured (VM, T0-11 spike, BBR: p95 52–58 ms ≈ the 50 ms one-way path delay; [details](../research/net-quic-spike-2026-11-19.md)) |
| Nearest 3×3 **controllable** after connecting (received, lit, meshed) at 2% loss, RTT 100 ms | ≤ 1 s | Measured (cloud VM, release, T2-02, 10 seeds): 0.51–0.74 s for 9 seeds, **1.28 s for 1** (tail loss in the login burst). Mostly met; see [networking-protocol.md](../architecture/networking-protocol.md#server-and-client-t2-02) |
| Login to control over LAN | ≤ 5 s | Not measured on the laptop yet (owner); loopback without loss on the VM: 0.52 s |
| Traffic per player, steady state | ≤ 50 kbit/s (≤ 20 moving entities nearby) | Measured (T2-03, cloud VM, loopback, 10 s after warm-up): an observer with 20 bots walking nearby receives **27.4 kbit/s** of QUIC UDP payload, sends 15.7 kbit/s; UDP/IP headers add ≈ 28 B per packet (≈ 4–5 kbit/s). Met. T2-09 VM trial (200 bots, 1 run, 4 vCPU): on a fresh world the server's `LodSectionsChanged` announcements put the busiest non-streaming bot at 68 kbit/s with headers (**over**), 31 kbit/s with voxel LOD generation ahead off; the exit run is pending ([report](../../task-reports/t2-09-stage-2-exit-measurement.md)) |
| Traffic per moving grid in view (capability `moving_grids`) | no target yet | Measured (T4-05, `protocol` test `a_grid_pose_costs_about_twenty_bytes`, encoded size, deterministic): one pose is **≈ 21 B** in the entity datagram, sent every tick while moving ➔ **≈ 3.3 kbit/s** of payload per moving grid (16 grids, the datagram's limit: ≈ 53 kbit/s); a still grid sends one a second. The storage record goes once, and again after block changes |
| Node RAM, 500 scattered players | ≤ 16 GB | Hypothesis |

### T0-09 measurements (2026-11-20)

Same machine and toolchain as T0-07 (ASUS TUF FX505DU, Ryzen 7 3750H, 8 logical CPUs, Windows 11 build 28000, physical; Rust 1.97.1). Region prototype: flat world 64 × 8 sections, scripted wandering bodies (4 blocks/s, turn every 32 ticks). Full tick = PreTick + Simulate + Exchange; pool of `min(regions, logical CPUs)` threads. 3 runs × 1 000 ticks (+100 warmup), release profile; Criterion tick benchmarks with 30 samples, 1 s warmup, 3 s measurement. Raw outputs in [docs/research/sim/](../research/sim/), tables and interpretation in the [T0-09 summary](../research/sim-regions-2026-11-20.md).

| Configuration | p50 (3 runs) | p99 (3 runs) | Criterion tick estimate |
| --- | --- | --- | --- |
| 100 bots, 1 region | 0.003–0.005 ms | 0.016–0.035 ms | 4.8651 µs |
| 500 bots, 1 region | 0.018–0.022 ms | 0.054–0.062 ms | 21.358 µs |
| 2 000 bots, 1 region | 0.056–0.060 ms | 0.180–0.206 ms | 66.573 µs |
| 100 bots, 8 regions | 0.003–0.004 ms | 0.016–0.020 ms | 4.7017 µs |
| 500 bots, 8 regions | 0.013–0.014 ms | 0.066–0.071 ms | 19.537 µs |
| 2 000 bots, 8 regions | 0.029–0.045 ms | 0.151–0.269 ms | 45.038 µs |

All configurations are far under the 25 ms tick budget with this load. This measures the region machinery with light kinematic bodies, **not** player capacity; the 500-player / 16-core Target above stays unverified (this machine has 8 logical CPUs). 8 regions give ≈ 1.5× p50 speedup at 2 000 bots with comparable p99 — exchange and pool synchronization dominate the tail at this load. CPU frequency was not pinned and background activity was not controlled.

## Mods

| What | Value | Status |
| --- | --- | --- |
| Batched hook dispatch | ≤ 1 µs | Met inside a hook scope on the VM: 0.159 µs; 1.30 µs for a call outside a scope (was 3.35 µs; T3-01 below); laptop run pending. Last laptop figure, before T3-01: 2.2675–2.2873 µs end-to-end empty hook on Ryzen 7 3750H, Windows (T0-13, 2026-11-20; includes the owner-approved per-call thread-priority elevation, ≈ +1 µs over the same-session baseline 1.2994 µs); T0-07 below |
| Event in a batch | ≤ 5 ns | `message` events through `on-messages` on the VM: 3.9 ns (met); the other event kinds ≈ 18 ns and string messages through `on-events` 129 ns are over (open question 29; T3-01 below); laptop run pending. Last laptop figure, before T3-01: 308.27 ns/event in a 1,000-string-event batch on the same machine; T0-07 below |
| Epoch cost | ≤ 10% | Measured (VM: 0–9%; earlier research, not remeasured in T0-07) |
| Deadline-to-interruption overrun | ≤ 1 ms p99 on a quiet desktop (measured, not a CI assertion); CI functional bound ≤ 10 ms — owner decision, open question 11 | Measured (bare-metal Ryzen 7 3750H, Windows, 3 runs × 1,000 interruptions per condition, 2026-11-20: quiet p99 0.633–0.637 ms, max ≤ 2.961 ms; all cores busy p99 0.534–0.539 ms, max ≤ 4.038 ms; 20/20 debug functional runs under load passed with maxima 356–973 µs; T0-13 below) |
| Cold start of a mod with cache | ≤ 50 ms | Met on the VM (T3-02 below): 0.60–0.64 ms with a warm compile cache for the 127 KB hello component (3.5–3.8 ms including a new engine), 3.6–3.7 ms for a generated 983 KB component; without a cache 12 ms and 177–179 ms; laptop not measured |
| Default mod | 0.5 ms per tick per region, 32 MB | Target |

### T3-02 measurements (2026-12-26)

Cloud VM, 4 vCPU Xeon 2.1 GHz, KVM, Linux; Rust 1.97.1, Wasmtime 50.0.2; 3 runs of 20 samples, no other build running; laptop not measured. Command: `cargo bench -p modhost --bench hooks -- modhost_cold_start`. "Warm cache" means the compiled component is on disk, and the files are in the OS page cache too (a first start after a reboot also reads the disk).

| Benchmark (`modhost_cold_start`) | Result (3 runs) |
| --- | --- |
| hello mod, no cache: load, instantiate, `init` | 12.0–12.4 ms |
| hello mod, warm cache | 0.60–0.64 ms |
| hello mod, warm cache, new engine (as after a restart) | 3.46–3.83 ms |
| generated 983 KB component, compile only, no cache | 177–179 ms |
| generated 983 KB component, warm cache | 3.6–3.7 ms |

The empty hook in the same session was 1.34–1.37 µs outside a scope and 162–168 ns inside one (T3-01: 1.30 µs and 159 ns in another session; not compared side by side).

### T3-03 measurements (2026-12-26)

Cloud VM, 4 vCPU Xeon 2.1 GHz; release without debug info; another agent's builds and tests were running at times (load average 3–6), so these are upper values. `cargo run -p server --release --example mod_tick -- <probe.wasm>`: one world, 64 standing players in 8 regions, 600 warm-up ticks, then 2,000 ticks back to back; 3 runs per side, alternating. The test mod (`hello-mod`, feature `probe`) runs one system per region tick that reads and writes a counter and reads one block, and one more every 5th tick.

| Tick, ms (3 runs) | mean | p50 | p99 |
| --- | --- | --- | --- |
| No mods | 0.317 / 0.341 / 0.340 | 0.285 / 0.310 / 0.308 | 0.608 / 0.634 / 0.615 |
| With the test mod | 0.410 / 0.417 / 0.446 | 0.379 / 0.379 / 0.414 | 0.765 / 0.810 / 0.802 |

- Time inside the mod's hooks, per region: mean 5.6–12.3 µs per tick (the three regions printed). 1–3 region ticks per run went over the 0.5 ms soft budget (515–646 µs), none failed.
- Allocations without mods: a temporary `dhat` counter (not committed) over three windows of 201 warm ticks, two players in two regions, gave 19,035 / 19,007 / 19,025 blocks both with the server sources of the base commit and with T3-03. The first version of T3-03 added 7 blocks per autosave; fixed.
- Not measured: the laptop, many mods, a mod with heavy world access, the cost of saving large component sets (all values are cloned and written every 30 s) and of placing them again when territories change.

### T3-01 measurements (2026-12-26)

Cloud VM (virtual machine): 4 vCPU Intel Xeon (Sapphire Rapids, KVM), 16 GiB, Linux 6.18, Rust 1.97.1, Wasmtime 50.0.2, Criterion 0.8.2, release with thin LTO, run as root (so raising the thread priority succeeds). Before and after binaries of the same session, alternated, 3 runs each with 30 samples, 1 s warmup, 3 s measurement, load average ≈ 0.9 (only the benchmark); the table gives the median of the three point estimates.

| Benchmark (`modhost`) | Before | After |
| --- | --- | --- |
| `empty_run_system` | 3.35 µs | 1.30 µs |
| `empty_run_system_in_scope` (`ModHost::hook_scope`) | — | 0.159 µs |
| `on_events_1000_strings` | 132.6 µs (133 ns/event) | 129.1 µs (129 ns/event) |
| `on_messages_1000` (prebuilt batch) | — | 3.92 µs (3.9 ns/message) |
| `push_and_on_messages_1000` (host fills the batch too) | — | 14.5 µs (14.5 ns/message) |
| `set_blocks_4000` | 99.8 µs | 98.2 µs |
| `modhost_cold_start` (3 runs) | 12.3–12.6 ms | 12.4–13.7 ms |

Profile (parts timed one by one on the same VM while another build was running, median of 7 rounds, so they do not add up exactly):

| Part | Cost |
| --- | --- |
| Priority raise + restore, old code (4 system calls) | 2.11 µs |
| Priority raise + restore, new code (from the two empty-hook benches) | ≈ 1.1 µs |
| Empty component call, wasmtime concurrency support on (the old default) | 420 ns |
| Empty component call, concurrency support off | 53 ns |
| `Instant::now` | 29 ns |
| Watchdog in-flight enter + exit | 32 ns |
| Transaction begin + epoch deadline + commit (empty) | 10 ns |
| `on-events`, per event with no string or list | 18 ns |
| `on-events`, per `message` event (two guest allocations each) | 125 ns |
| `on-messages`, per message, delivery only | 2.1 ns |

Interruption latency (the T0-13 test, 1,000 interruptions per run, 3 runs per cell, deadline-to-return overrun):

| Condition | Binary | p99 (3 runs) | max (3 runs) |
| --- | --- | --- | --- |
| Quiet (load ≈ 1, the test itself) | before | 0.303 / 0.309 / 0.310 ms | 0.365 / 1.100 / 0.461 ms |
| Quiet | after | 0.304 / 0.306 / 0.312 ms | 0.401 / 0.373 / 0.475 ms |
| Quiet | after, hook scope | 0.314 / 0.316 / 0.337 ms | 0.470 / 0.381 / 0.360 ms |
| All 4 vCPUs busy (`cpu_load`) | before | 0.269 / 0.273 / 0.283 ms | 8.972 / 1.687 / 2.980 ms |
| Loaded | after | 0.267 / 0.271 / 0.284 ms | 0.276 / 3.135 / 2.366 ms |
| Loaded | after, hook scope | 0.268 / 0.269 / 0.273 ms | 2.764 / 1.246 / 1.496 ms |

An earlier quiet round that shared the machine with another agent's build (load ≈ 3) gave p99 0.30–0.32 ms before and 0.31–0.73 ms after (one run of six at 0.73 ms); it is reported here and was repeated on the idle machine above.

### T0-07 measurements (2026-11-19)

Machine: ASUS TUF Gaming FX505DU, AMD Ryzen 7 3750H (4 cores / 8 logical processors), approximately 13.94 GiB usable RAM, Windows 11 build 28000; physical machine, not a VM. Rust 1.97.1, Wasmtime 50.0.2, wit-bindgen 0.63.0, Criterion 0.8.2. Release profile with thin LTO and one codegen unit. CPU frequency was not pinned and background activity was not controlled; these are development measurements, not a production capacity guarantee.

Three consecutive Criterion runs, each with 30 samples, 1 s warmup and 3 s requested measurement time per benchmark:

```bash
cargo bench --workspace --bench hooks -- --sample-size 30 --warm-up-time 1 --measurement-time 3
```

| Benchmark | Run 1 estimate [95% CI], µs | Run 2 estimate [95% CI], µs | Run 3 estimate [95% CI], µs |
| --- | --- | --- | --- |
| `modhost/empty_run_system` | 1.1604 [1.1388, 1.1835] | 1.1396 [1.1259, 1.1555] | 1.1508 [1.1324, 1.1733] |
| `modhost/on_events_1000_strings` | 324.83 [314.61, 339.71] | 308.14 [303.96, 313.26] | 308.27 [303.26, 313.10] |
| `modhost/set_blocks_4000` | 148.17 [142.90, 155.25] | 139.88 [137.41, 142.29] | 137.84 [135.53, 140.83] |

The median of the three point estimates is 1.1508 µs/hook, 308.27 µs/event batch (308.27 ns/event), and 139.88 µs/block batch (34.97 ns/change). These are not per-call latency percentiles. The run-to-run range exceeds 5% for events and blocks; do not interpret differences at that scale as an optimization result.

The engine, pre-linked component, instance, initialization and host event construction are outside the timed loop. Measurements include the epoch-enabled hook wrapper, canonical ABI work, guest execution, host imports, validation and transaction commit. Each event is a `Message` with a 13-byte channel and 4-byte payload; the guest consumes the strings and writes a byte count to a host component. The block benchmark alternates two registered states so that every iteration changes 4,000 blocks rather than repeating no-op writes.

**Documented deviations:** the empty hook is approximately 15.1% above its target; the measured event path is approximately 61.7 times the event target. Owned string/list marshalling, allocation and guest/host work are included, unlike the earlier VM experiments (approximately 0.4 µs/component call and 3.6 ns/element of `list<u32>`). Those experiments are not comparable before/after measurements of this implementation. The targets remain unchanged; the spike is not allocation-free, and it does not establish the default 0.5 ms budget for every hook.

**Interruption:** `park_timeout(200 µs)` initially produced 4.7229 ms and 4.3402 ms overruns on Windows. Switching the watchdog to `thread::sleep(200 µs)` uses the platform's high-resolution sleep timer. With that correction, one repeated test during concurrent compilation still failed at 1.5101 ms. After compilation finished, three complete integration-suite repetitions (10 interruptions each) passed with maxima 689.4, 458.4 and 593.2 µs. A further ten focused repetitions (100 interruptions total) passed with maxima 604.6, 476.9, 550.6, 565.9, 603.0, 444.1, 562.8, 579.2, 583.7 and 534.1 µs. Each uses a 10 ms hook budget and requires all 4,000 writes to be staged before the infinite loop, then discarded while another worker continues the tick. The strict 1 ms assertion remains enabled; quiet passes do not resolve the observed failure under load or prove an OS scheduling guarantee. T0-07 remains in progress pending that acceptance criterion; the follow-up is [T0-13](../../tasks/stage-0/T0-13-modhost-interruption-latency.md).

See the [T0-07 report](../../task-reports/t0-07-wit-and-modhost-spike.md) for verification and limitations.

### T0-13 measurements (2026-11-20)

Same machine and toolchain as T0-07 (ASUS TUF FX505DU, Ryzen 7 3750H, 8 logical CPUs, Windows 11 build 28000, physical; Rust 1.97.1, Wasmtime 50.0.2). Release profile, 100 ms hook budget so every interruption is epoch-driven; "quiet" = heavy applications closed by the owner, background activity not controlled; "loaded" = a spin thread on every logical CPU. Evidence: `research/modhost/run-latency.cmd`, raw outputs and per-interruption samples in [docs/research/modhost/](../research/modhost/), diagnosis and kept/rejected optimizations in the [T0-13 report](../../task-reports/t0-13-modhost-interruption-latency.md).

Three runs per condition, 1,000 interruptions each, deadline-to-return overrun:

| Condition | p50 (3 runs) | p99 (3 runs) | max (3 runs) |
| --- | --- | --- | --- |
| Quiet | 0.327 / 0.324 / 0.353 ms | 0.633 / 0.633 / 0.637 ms | 2.070 / 1.340 / 2.961 ms |
| All cores busy | 0.301 / 0.300 / 0.312 ms | 0.539 / 0.534 / 0.534 ms | 0.694 / 4.038 / 0.984 ms |

The quiet-desktop p99 ≤ 1 ms target was met in all six runs (informational; under load it is expected to be fragile on other machines). The CI functional test (debug, ≤ 10 ms bound per owner decision No. 11) passed 20/20 consecutive runs under full CPU load with per-run maxima 356.4–973.2 µs.

Same-session baseline reference (original always-ticking watchdog, backtraces on, normal priorities): quiet p99 1.019 ms / max 26.041 ms; loaded p99 35.199 ms / max 78.794 ms. The kept reductions are interruption backtraces off, raised watchdog priority, per-call worker-thread priority elevation (owner-approved; ≈ +1 µs per hook, three syscalls) and in-flight gating of the watchdog (no idle wakeups); a 100 µs tick was measured and rejected (no gain, +5% empty-hook cost). Final empty-hook bench on the idle machine: 2.2873 and 2.2675 µs (two runs, 30 samples each) vs the same-session baseline 1.2994 µs; a first post-load measurement of 3.5844 µs was discarded as a machine-state outlier and re-measured. Breakdown: watchdog wake dominates (p50 ≈ 0.3 ms), trap/unwind ≈ 13–15 µs p50, measuring-thread preemption is reported separately (post-return max up to ≈ 35 ms under load while the engine-internal overrun stayed ≤ 4.038 ms).

Earlier "VM" figures — 2 vCPU Xeon 2.1 GHz, noise ±30%: `docs/research/optimization-tests.md`.
