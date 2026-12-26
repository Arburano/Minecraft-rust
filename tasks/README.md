# Tasks

The backlog is split by stage of the roadmap ([docs/process/roadmap.md](../docs/process/roadmap.md)). Each task is a separate file with its goal, links to specifications, deliverables and acceptance criteria.

## How to work with tasks

1. Take a task with status `todo` whose dependencies are all met: `done`, or `needs-owner` with only an owner check left (not an owner decision; `tasks/autopilot/README.md`, "Claiming a task").
2. Change the status to `in-progress` in the task file and in the table below, in the same PR as the code (or in a separate first commit on the branch).
3. A task is closed when all acceptance criteria are checked and CI is green. Status → `done`; the file links to the PR. When only the owner's check or decision is left, the status is `needs-owner (<what is left>)`.
4. Found new work? Add a file `T<stage>-<NN>-<slug>.md` using the same template; do not expand someone else's task.
5. If a task contradicts a specification or ADR, stop and record the question in [docs/open-questions.md](../docs/open-questions.md); do not resolve it silently.

## Stage 0

| Task | Name | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| [T0-01](stage-0/T0-01-ci-and-toolchain.md) | CI green and reproducible | — | human + agent | done |
| [T0-02](stage-0/T0-02-core-job-scheduler.md) | Job scheduler with priorities and cancellation | T0-01 | agent | done |
| [T0-03](stage-0/T0-03-world-palette-section.md) | 16³ section with palette | T0-01 | agent | done |
| [T0-04](stage-0/T0-04-mesh-chunk-32.md) | Gather, incremental masks and fast_mesh for the 32³ mesh chunk | T0-03 | agent | done |
| [T0-05](stage-0/T0-05-mesh-render-batches.md) | Render batches of 2×2×2 mesh chunks | T0-04 | agent | done |
| [T0-06](stage-0/T0-06-render-capability-probe.md) | GPU capability probe and vertex pulling prototype | T0-04 | agent writes, human runs on hardware | done |
| [T0-07](stage-0/T0-07-wit-and-modhost-spike.md) | WIT 0.1 and mod host spike | T0-01 | agent | done |
| [T0-08](stage-0/T0-08-light-incremental-bfs.md) | Incremental light add/remove | T0-03 | agent | done |
| [T0-09](stage-0/T0-09-sim-region-prototype.md) | Server regions prototype | T0-02 | agent | done |
| [T0-10](stage-0/T0-10-human-legal-and-azure.md) | Lawyer and Minecraft API access | — | human (not an agent) | in-progress (waiting for answers) |
| [T0-11](stage-0/T0-11-net-quic-spike.md) | QUIC transport spike | T0-01 | agent | done |
| [T0-12](stage-0/T0-12-worldgen-test-corpus.md) | Deterministic test terrain | T0-03 | agent | done |
| [T0-13](stage-0/T0-13-modhost-interruption-latency.md) | Mod interruption latency: split criterion, diagnose overrun | T0-07 (open question 11 answered) | agent | done |
| [T0-15](stage-0/T0-15-net-flaky-test.md) | Stabilize the flaky QUIC spike test | T0-11 | agent (cloud) | done |
| [T0-16](stage-0/T0-16-bare-metal-benchmarks.md) | Bare-metal confirmation of VM-only benchmarks | T0-03/04/05/08/12 | agent on the owner's laptop | done |
| [T0-17](stage-0/T0-17-stage-0-exit-and-stage-1-backlog.md) | Stage 0 exit review and stage 1 backlog | T0-15, T0-16 | agent prepares, owner approves | done |
| [T0-14](stage-0/T0-14-gpu-hardware-evidence.md) | GPU hardware evidence for T0-06 (Vega 10 + GTX 1660 Ti) | T0-06 implementation | agent + human runs on the laptop | done |

Recommended order for a single agent: T0-01 → T0-03 → T0-12 → T0-04 → T0-05 → T0-08 → T0-02 → T0-09 → T0-07 → T0-13 → T0-11 → T0-06 → T0-14.

### Stage 0 result (2026-11-21)

Stage 0 is closed by the owner's decision on the [exit review](../docs/research/stage-0-exit-2026-11-21.md): 14 budget rows met, 5 deviations kept as targets with follow-ups, 3 hypotheses moved to later stages. T0-10 stays open as an external dependency (lawyer, Microsoft); it does not block work — offline mode and own licensed assets are used meanwhile (open questions 4 and 5).

### Carry-over from stage 0 — where each item went

- Renderer backend/adapter selection with fallback, GL shutdown on AMD iGPU (T0-14) → **T1-05**.
- B vs C default on iGPU (open question 13), CPU recording statistic (open question 14) → **T1-11**.
- Bare-metal confirmation of VM-only numbers → done in T0-16.
- Section `get`/`set`, gather + masks misses on bare metal (T0-16) → **T1-04**.
- Client RAM hypothesis → **T1-15**.
- GTX 1050 targets unverified (open question 12) → noted in **T1-15**; stays open.
- **For stage 2:** bare-metal re-run of the T0-11 QUIC spike with a shaped link (bandwidth cap + jitter, `tc netem`) and BBR fairness on a shared bottleneck ([net-quic-spike](../docs/research/net-quic-spike-2026-11-19.md)); measure "Network CPU" and "Node RAM" (still Hypothesis).
- **For stage 3:** mod hook dispatch 2.27 µs vs ≤ 1 µs and 308 ns/event vs ≤ 5 ns (T0-07/T0-13 deviations) — optimization task before the stage 3 exit criterion "hook ≤ 1 µs with epoch"; disk compilation cache for mods (cold start measured only without a cache).

## Stage 1

Core and single-player world ([roadmap](../docs/process/roadmap.md), PRD §9). Exit: 60 FPS on the iGPU (Vega 10) at 12 chunks with 1% low ≥ 45, RAM ≤ 1.5 GB without LOD, 30 min of walking without spikes > 33 ms, start to menu ≤ 5 s.

| Task | Name | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| [T1-01](stage-1/T1-01-world-columns-registry.md) | World columns, block registry and ID table | T0-03 | agent (cloud) | done |
| [T1-02](stage-1/T1-02-world-save-format.md) | On-disk world format: save and load | T1-01 | agent (cloud) | done |
| [T1-03](stage-1/T1-03-worldgen-pipeline.md) | Terrain generator pipeline | T1-01, T0-12 | agent (cloud) | done |
| [T1-04](stage-1/T1-04-section-mesh-hot-paths.md) | Optimize section get/set and gather + masks | T0-16 | agent (cloud) + laptop confirmation | done |
| [T1-05](stage-1/T1-05-render-backend-selection.md) | Renderer backend and adapter selection with fallback | T0-14 | agent (cloud) + laptop checks | done |
| [T1-06](stage-1/T1-06-profiling-and-ci-benchmarks.md) | Profiler zones, Tracy and benchmarks in CI | T0-01, T0-02 | agent (cloud) + Tracy screenshot on the laptop | done |
| [T1-07](stage-1/T1-07-assets-fallback-and-cache.md) | Fallback asset set, asset cache and texture arrays | T0-01 | agent (cloud) | done |
| [T1-08](stage-1/T1-08-offline-mode.md) | Offline mode for client and server | owner decision (legal.md rule 7) | agent (cloud) | done |
| [T1-09](stage-1/T1-09-light-in-world.md) | Lighting integrated with the world | T1-01, T1-03 | agent (cloud) | done |
| [T1-10](stage-1/T1-10-loading-queue.md) | Chunk loading queue with priorities | T1-01, T1-03 | agent (cloud) + laptop | done |
| [T1-11](stage-1/T1-11-renderer-terrain.md) | Terrain renderer: upload, culling, texture arrays, profiles | T1-05, T1-07 | agent (cloud) + laptop | done |
| [T1-12](stage-1/T1-12-player-physics-and-editing.md) | Player physics, digging and placing blocks | T1-01, T1-09, T1-10 | agent (cloud) + laptop | done |
| [T1-13](stage-1/T1-13-client-app-and-menu.md) | Client application, main menu and single-player | T1-07, T1-08, T1-10, T1-11 | agent (cloud) + laptop | done |
| [T1-14](stage-1/T1-14-local-asset-import.md) | Import assets from a local licensed installation | T1-07 | agent (cloud) + laptop | done |
| [T1-16](stage-1/T1-16-light-fast-world-path.md) | Faster world-path lighting (same look) | T1-09 | agent + laptop | done (follow-ups: deep-shaft pass, persistent-grids ADR — see Stage 1 follow-ups) |
| [T1-17](stage-1/T1-17-worldgen-modes.md) | World generation modes: normal and extended (Tectonic as reference) | T1-03, T1-13 | agent + owner review | in-progress (parts 1 and 2 done: engines, `climate`, rivers, tunnels, frayed borders, build choice; owner: look review) |
| [T1-18](stage-1/T1-18-gameplay-slots.md) | Gameplay slots: replaceable movement profile and generator (ADR-0013) | T1-12, T1-13 | agent (cloud) | done (owner: feel review of `classic_agile`) |
| [T1-19](stage-1/T1-19-resource-and-shader-packs.md) | Resource, texture and shader packs (ADR-0014) | T1-11, T1-13 | agent (cloud) + laptop | done (owner checked on the laptop 2026-12-05) |
| [T1-15](stage-1/T1-15-stage-1-exit-harness.md) | Stage 1 exit measurement | T1-01 … T1-14 | agent + owner's laptop | needs-owner (laptop runs done 2026-11-27; owner: exit decision) |
| [T1-20](stage-1/T1-20-stage-1-exit-review.md) | Stage 1 exit review and stage 2 backlog | T1-15 | agent + owner | needs-owner (review written; owner: exit decision) |
| [T1-21](stage-1/T1-21-render-reference-scene.md) | Render reference scene and screenshot tests | T1-11, T1-19 | agent (cloud) + laptop | done (owner checked on the laptop 2026-12-05) |
| [T1-22](stage-1/T1-22-render-graph-hook-v2.md) | Programmable render graph and shader-pack hook version 2 (ADR-0015) | ADR-0015 (accepted 2026-11-27), T1-19, T1-21 | agent (cloud) + laptop | in-progress (part 1 done; part 2: shadows, translucent, TAA, timestamps) |
| [T1-23](stage-1/T1-23-mesher-trait-and-render-buckets.md) | Mesher trait and render buckets (ADR-0016) | ADR-0016 (accepted 2026-11-27), T1-11 | agent (cloud) | done (owner checked on the laptop 2026-12-05) |
| [T1-24](stage-1/T1-24-modular-base-game.md) | Modular base game: split `core` into modules and add builds (ADR-0017) | T1-13, T2-08 | agent (cloud) | done |
| [T1-25](stage-1/T1-25-frame-spike-attribution.md) | Frame spike attribution and fix | T1-15 | agent (cloud) + laptop | done |
| [T1-26](stage-1/T1-26-single-engine-spikes.md) | Single engine spikes left after T1-25 | T1-25 | agent (cloud) + laptop | done (owner checked on the laptop 2026-12-05) |
| [T1-27](stage-1/T1-27-build-presentation-and-merged-data.md) | Build presentation and merged data lists (VoxelCore review) | T1-24, T1-17; part 2: open question 23 | agent (cloud) | done |
| [T1-28](stage-1/T1-28-far-lod-256.md) | Far LOD to 256 chunks (height tiles) | T1-11, T2-02, T1-17 | agent (cloud) + laptop | needs-owner (cloud part done; owner check left) |
| [T1-29](stage-1/T1-29-pause-menu-and-render-distance-slider.md) | Pause menu and render distance slider | T1-13, T1-28 | agent (cloud) | done |
| [T1-30](stage-1/T1-30-live-render-distance-and-settings-screen.md) | Live render distance and the new settings screen | T1-29, T1-28 | agent (cloud) | done |
| [T1-31](stage-1/T1-31-far-view-1024-and-loading.md) | Far view to 1024 chunks, LOD under shader packs, frame cap, faster initial light | T1-30, T1-28, T1-16 | agent (cloud) | done |
| [T1-32](stage-1/T1-32-lod-under-loading-columns-and-gpu-choice.md) | LOD under loading columns, frame-rate-independent loading, GPU choice | T1-31 | agent (cloud) | done |
| [T1-33](stage-1/T1-33-lod-trees-zoom-and-vsync.md) | Trees in the far LOD, zoom, LOD colors, vsync at 30 FPS | T1-32 | agent (cloud) | done |
| [T1-34](stage-1/T1-34-light-window-fast-initial-light-and-loading.md) | Persistent light window, fast initial light, cheaper loading | T1-33 | agent (cloud) | done |
| [T1-35](stage-1/T1-35-light-edits-under-100-us.md) | Light edits ≤ 100 µs p95 (in-place export of relit cells) | T1-34 | agent (cloud autopilot) | done |
| [T1-37](stage-1/T1-37-main-thread-job-submission.md) | Longest main-thread job submission (light-job map built on the worker) | T1-34 | agent (cloud autopilot) + laptop | needs-owner |
| [T1-38](stage-1/T1-38-gameplay-polish-part-1.md) | Gameplay polish, part 1: block outline, hold to dig, cracks (biome tints → T1-46) | — | agent (cloud autopilot) + laptop | needs-owner |
| [T1-39](stage-1/T1-39-lod-depth-under-terrain.md) | LOD drawn over by ready terrain behind it: hand the LOD depth over to the terrain pass | T1-32 | agent (cloud autopilot) + laptop | needs-owner |
| [T1-40](stage-1/T1-40-menu-localization.md) | Menu localization: string tables in `core`, English and Ukrainian, language setting | — | agent (cloud autopilot) + laptop | needs-owner |
| [T1-41](stage-1/T1-41-translucent-pass.md) | T1-22 part 2b: translucent pass, setup hooks, GPU timestamps | T1-22 | agent (cloud autopilot) + laptop | needs-owner |
| [T1-47](stage-1/T1-47-terrain-from-high-above.md) | Terrain disappears when flying high | T1-39 | agent (cloud) | needs-owner (owner: look check) |
| [T1-49](stage-1/T1-49-hud.md) | HUD: hotbar with block icons, block names, debug screen, F1 | T1-38, T1-40 | agent (cloud) | needs-owner (owner: look check) |
| [T1-36](stage-1/T1-36-smooth-light-and-ao.md) | Smooth light and ambient occlusion in the fragment shader | T1-35 | agent (cloud) | needs-owner (owner: look and GPU cost) |
| [T1-48](stage-1/T1-48-graphics-settings.md) | Graphics settings for weak PCs: presets, simple and advanced pages, search, HUD scale | T1-36, T1-49 | agent (cloud) | needs-owner (owner: look check) |
| [T1-50](stage-1/T1-50-graphics-follow-ups.md) | Graphics follow-ups: GPU upload budget, translucent water switch, texture filtering | T1-48 | agent (cloud autopilot) | done (owner: laptop checks) |
| [T1-52](stage-1/T1-52-measurements.md) | Measurements: frame cost per graphics option; faster world-map `get_block` / `set_block` | T1-50 | agent (cloud autopilot) + laptop | needs-owner (laptop run of the option table) |
| [T1-46](stage-1/T1-46-biome-tints.md) | Biome tints for grass and leaves: biome index per column, tint atlas, shader | T1-38 | agent (cloud autopilot) + laptop | needs-owner (laptop look check) |
| [T1-43](stage-1/T1-43-edits-in-far-lod.md) | Edits in the far LOD: edited column surfaces in the tiles, `LodChanged`, saved surfaces | T1-28 | agent (cloud autopilot) | done |
| [T1-53](stage-1/T1-53-shadows-switch-for-packs.md) | Shadows and anti-aliasing switches for shader packs | T1-48 | agent (cloud autopilot) | needs-owner (look check) |
| [T1-57](stage-1/T1-57-crlf-shader-composition.md) | Shader composition must not depend on the checkout's line endings (Windows: the pack fails to load) | — | agent (laptop) | done |
| [T1-58](stage-1/T1-58-inventory-and-game-modes.md) | Inventory, items (blocks), survival and creative game modes, F4 switcher | T1-38, T1-49, T2-08 | agent (cloud) | done (owner: look and feel check) |
| [T1-59](stage-1/T1-59-voxel-lod-and-mips.md) | Voxel LOD sections and mips: real 3D far shapes, server pyramid L1–L4 (ADR first) | T1-43 | agent (cloud autopilot) + owner decision | needs-owner (laptop: frame time and look, `far-256` against `far-256-tiles`; part 2 code done 2026-12-22) |
| [T1-60](stage-1/T1-60-async-lod-geometry-and-buffer-arena.md) | Async far geometry: one GPU buffer arena, meshing on workers, never a hole, client disk cache | — | agent (cloud autopilot) | needs-owner (cloud part done; owner: frame-time check while flying) |
| [T1-61](stage-1/T1-61-gpu-driven-far-rendering.md) | GPU-driven far rendering: screen-space-error hierarchy, compute traversal, indirect draws | T1-60 | agent (cloud autopilot) + laptop | needs-owner (decide on GPU passes; look check) |
| [T1-62](stage-1/T1-62-hiz-occlusion-culling.md) | Hierarchical-Z occlusion culling for the far view | T1-61 | agent (cloud autopilot) + laptop | todo |
| [T1-44](stage-1/T1-44-textures-in-the-far-view.md) | Block textures in the far view | T1-39 | agent (cloud) + laptop | needs-owner (look check) |
| [T1-55](stage-1/T1-55-gamma-setting.md) | Gamma setting | — | agent (cloud) | done |
| [T1-54](stage-1/T1-54-dynamic-light-settings.md) | Dynamic light settings page (design and switches) | T1-53 | agent (cloud) | done |
| [T1-56](stage-1/T1-56-visual-only-switches.md) | A switch for every look-only feature | T1-53 | agent (cloud) | done |
| [T1-45](stage-1/T1-45-rgb-block-light.md) | RGB block light: proposal (ADR-0025) | T1-36 | agent (cloud) + owner | needs-owner (decision) |
| [T1-63](stage-1/T1-63-ssao.md) | Screen-space ambient occlusion, a visual-only setting | — | agent (cloud autopilot) | needs-owner (laptop: look, GPU ms per mode) |
| [T1-64](stage-1/T1-64-developer-launcher.md) | Developer launcher window: check for updates, pull and build, play (ADR-0022 Proposed) | — | agent (cloud) | done |
| [T1-65](stage-1/T1-65-launcher-tests-logs-reports.md) | Launcher: run tests, log every action, push reports and logs to the `test-reports` branch | T1-64 | agent (cloud) | needs-owner (check: first real report push) |
| [T1-66](stage-1/T1-66-game-test-mode.md) | Test mode: automatic flight benchmark in the real game (scenarios, speed, FPS chart, screenshots, report) | T1-65 | agent (cloud) | needs-owner |
| [T1-67](stage-1/T1-67-launcher-script-and-icon.md) | Development launcher with its own icon: a script that starts the client and a desktop shortcut | — | agent (laptop) | done |
| [T1-68](stage-1/T1-68-same-simulation-on-windows-and-linux.md) | The same simulation on Windows and Linux | T2-03 | agent (cloud) + owner check on Windows | needs-owner |
| [T1-69](stage-1/T1-69-flaky-edit-relight-test.md) | Fix the flaky relight in `client --test edit` | T1-35 | agent (cloud) | done |
| [T1-70](stage-1/T1-70-relight-follow-ups.md) | Relight follow-ups and a `climate` golden test | T1-69, T1-68 | agent (cloud) | done |

### Stage 1: order and parallel work

| Wave | Tasks that can run in parallel | Waits for |
| --- | --- | --- |
| 1 | T1-01, T1-04, T1-05, T1-06, T1-07, T1-08 | — |
| 2 | T1-02, T1-03, T1-11, T1-14 | T1-01 (T1-02, T1-03); T1-05 + T1-07 (T1-11); T1-07 (T1-14) |
| 3 | T1-09, T1-10 | T1-01 + T1-03 |
| 4 | T1-12, T1-13 | T1-09 + T1-10 (T1-12); T1-07, T1-08, T1-10, T1-11 (T1-13) |
| 5 | T1-15 | everything above |
| later | T1-16, T1-17 | after the main stage 1 tasks (owner decision 2026-11-22) |

Wave 1 tasks touch different crates (`world`, `mesh`, `render`, `engine-core`, `assets`, `auth`), so up to six agents can work at once; merge `main` before each PR and keep both sides' rows in shared files.

### Stage 1 follow-ups

- World map `get_block`/`set_block` are 2.8× / 2.4× the section access (VM, T1-01); the owner kept the 2× target (2026-11-22). Optimize when profiling shows map access in a hot path (physics, edits), e.g. a per-caller column cache or batched access APIs; re-measure on the laptop.
- Replaceable movement and world generation ("gameplay slots") — [ADR-0013](../docs/adr/0013-replaceable-movement-and-worldgen.md), accepted by the owner 2026-11-22 → [T1-18](stage-1/T1-18-gameplay-slots.md).
- External projects review (2026-11-26, [research](../docs/research/external-projects-review-2026-11-26.md)): "shader packs change everything, as Iris does" → [ADR-0015](../docs/adr/0015-programmable-render-graph.md) (accepted 2026-11-27) and T1-22; readiness for a non-cubic world → [ADR-0016](../docs/adr/0016-geometry-agnostic-meshing.md) (accepted 2026-11-27) and T1-23; visual checks → T1-21 (prerequisite for both); generation backpressure and lag-machine limits → T2-10.
- Modular base game and builds (owner request 2026-11-27) → [ADR-0017](../docs/adr/0017-modular-base-game-and-builds.md) and T1-24 (done): `core`, `movement`, `overworld`, planned `nether`, `end`, `mobs`; later modules (moving structures with collision, space, roles and permissions) are documented in [builds](../docs/modding/builds.md).
- Planned builds (owner, 2026-11-27): an industrial mod pack (giant flying constructions as in Create: Aeronautics, machines, planets, space, rockets) and an RPG build (giant world, zones, evolving dungeons, bosses, progression, skills) → [builds](../docs/modding/builds.md), [ADR-0018](../docs/adr/0018-engine-capabilities-per-build.md) (capabilities, accepted 2026-11-27), [ADR-0019](../docs/adr/0019-moving-block-structures.md) (moving structures, accepted 2026-11-27), [moving-structures](../docs/architecture/moving-structures.md), [dimensions](../docs/architecture/dimensions.md). Tasks: T4-01 … T4-10 (Stage 4 below).
- Frame spikes from the stage 1 exit runs (36–189 frames > 33 ms per 30 min, [review](../docs/research/stage-1-exit-2026-11-28.md)) → [T1-25](stage-1/T1-25-frame-spike-attribution.md).
- T1-16 leftovers (the owner accepted both options, 2026-11-22): an ADR for persistent per-region light grids (≤ 100 µs per edit), and a cheaper pass for sky changes reaching below the snapshot (≈ 10 ms on the VM). Chained slabs are preferred because they are exact and have no visible delay; spreading over frames is the fallback. Update 2026-12-04: the light grids are done as a persistent light window around edits ([ADR-0020](../docs/adr/0020-persistent-light-window.md), [T1-34](stage-1/T1-34-light-window-fast-initial-light-and-loading.md)); it also covers the roof over a deep shaft near the player (≈ 0.1–0.2 ms on the VM). The snapshot path, with its deep-run pass, stays as the fallback away from the window.

## Stage 2: network and server

The owner decided on 2026-11-23 to start stage 2 while the T1-15 laptop runs are pending. The stage 1 exit review (T1-20) is written once the numbers arrive. Exit criterion ([roadmap](../docs/process/roadmap.md)): 200 bots on 8 cores, tick ≤ 25 ms p99, ≤ 50 kbit/s per player, measured region capacity.

| Task | Name | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| [T2-01](stage-2/T2-01-protocol-messages.md) | Protocol crate: messages, versioning, handshake | T0-11, T1-08 | agent (cloud) | done |
| [T2-02](stage-2/T2-02-dedicated-server-world.md) | Dedicated server: world, join, chunk streaming | T2-01, T1-02, T1-03 | agent (cloud) | needs-owner (cloud part done; owner: LAN login time) |
| [T2-03](stage-2/T2-03-movement-prediction-replication.md) | Player movement: prediction, reconciliation, entity replication | T2-02, T1-12 | agent + owner's feel review | needs-owner (cloud part done; owner: feel review) |
| [T2-04](stage-2/T2-04-network-block-edits.md) | Block edits over the network | T2-02, T2-03 | agent (cloud) | done |
| [T2-05](stage-2/T2-05-headless-bots.md) | Headless bot clients and the load harness | T2-03, T2-04 | agent (cloud) | done |
| [T2-06](stage-2/T2-06-server-regions.md) | Regional multithreading on the real server | T2-02, T0-09 | agent (cloud) | needs-owner (cloud part done; owner: laptop run) |
| [T2-07](stage-2/T2-07-entity-sim-lod-pathfinding.md) | Entity simulation LOD and asynchronous pathfinding | T2-06 | agent (cloud) | done |
| [T2-08](stage-2/T2-08-multiplayer-menu-and-embedded-server.md) | Multiplayer menu and single-player on an embedded server | T2-02, T2-04 | agent + owner's playtest | needs-owner (cloud part done; owner: T1-15 route, LAN game) |
| [T2-10](stage-2/T2-10-server-overload-protection.md) | Server overload protection: generation backpressure and entity limits | T2-02, T2-03 | agent (cloud) | done |
| [T2-11](stage-2/T2-11-client-without-server.md) | The client without the server's code (`netcode` crate, `singleplayer` feature) | T2-08 | agent (cloud) | done |
| [T2-12](stage-2/T2-12-lod-changes-only-to-askers.md) | Far-LOD changes only to players that ask for far LOD | T2-09, T1-59 | agent (cloud) | done |
| [T2-09](stage-2/T2-09-stage-2-exit-measurement.md) | Stage 2 exit measurement | T2-01 … T2-08, T2-10 | agent + owner's machine | needs-owner (harness done; owner: exit run on 8 cores and decision) |

### Stage 2: order and parallel work

| Wave | Tasks | Waits for |
| --- | --- | --- |
| 1 | T2-01 | — |
| 2 | T2-02 | T2-01 |
| 3 | T2-03, T2-06 | T2-02 |
| 4 | T2-04, T2-07 | T2-03 (T2-04); T2-06 (T2-07) |
| 5 | T2-05, T2-08, T2-10 | T2-04 (T2-05, T2-08); T2-03 (T2-10) |
| 6 | T2-09 | everything above |

Stage 1 work that continues in parallel: T1-25 (frame spikes, proposed high priority), T1-17 part 2, the T1-19 and T1-21 laptop checks, T1-22, the T1-16 follow-ups, and gameplay polish (block highlight, hold to dig, transparent pass, block models, biome tints).

## Stage 3

Mod API v1 and the in-game launcher menu ([roadmap](../docs/process/roadmap.md), PRD §9). Exit: a test data mod and a WASM mod are installed automatically; hook ≤ 1 µs with epoch; a hung mod does not stop the server.

**Proposed backlog (T3-00): the owner approves it before any stage 3 code.**

| Task | Name | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| [T3-01](stage-3/T3-01-hook-cost.md) | Mod hook cost: ≤ 1 µs with epoch | T0-07, T0-13 | agent (cloud) + laptop | needs-owner (cloud part done; laptop run, open question 29) |
| [T3-02](stage-3/T3-02-production-host.md) | Production mod host: manifest, permissions, budgets, cache | T3-01, T1-24 | agent (cloud) | done |
| [T3-03](stage-3/T3-03-host-in-server.md) | Mods in the server tick | T3-02, T2-06 | agent (cloud) | done |
| [T3-04](stage-3/T3-04-sdk-and-api.md) | Mod SDK for Rust and API 0.2 | T3-03 | agent (cloud) | todo |
| [T3-05](stage-3/T3-05-engine-cli.md) | engine-cli: new, dev, test, bench, publish | T3-04 | agent (cloud) | todo |
| [T3-06](stage-3/T3-06-client-mods.md) | Client-side mods and component replication | T3-03 | agent (cloud) | todo |
| [T3-07](stage-3/T3-07-mod-sync.md) | Mod sync | T3-02, T2-08 | agent (cloud) + owner check | needs-owner (cloud part done; owner: check the mod sync screen) |
| [T3-08](stage-3/T3-08-updater.md) | Updater: signed updates with rollback | T1-13 | agent (cloud) + owner | needs-owner |
| [T3-09](stage-3/T3-09-registry.md) | Mod registry | T3-05, T3-07, open question 28 | owner decides first | blocked |
| [T3-10](stage-3/T3-10-microsoft-login.md) | Microsoft login and session tokens | T0-10 | agent (cloud) after T0-10 | blocked |
| [T3-11](stage-3/T3-11-stage-3-exit.md) | Stage 3 exit measurement | T3-01 … T3-08 | agent + owner | todo |

Order: T3-01 first; then T3-02 → T3-03 → T3-04 → T3-05; T3-06 after T3-03; T3-07 after T3-02; T3-08 any time. T4-10 and the WIT part of T4-04 wait for T3-04.

## Stage 4: engine capabilities for the planned builds (early backlog)

Engine work behind [ADR-0018](../docs/adr/0018-engine-capabilities-per-build.md) and [ADR-0019](../docs/adr/0019-moving-block-structures.md) (both accepted by the owner 2026-11-27, with the defaults of open questions 19–22). Gameplay modules (`contraptions`, `rocketry`, `machines`, `dungeons`, `skills`, …) are mods on top of these and get their own tasks with the mod API (stage 3). The rest of stage 4 (blocks, items, crafting, mobs) is planned later.

| Task | Name | Depends on | Owner | Status |
| --- | --- | --- | --- | --- |
| [T4-01](stage-4/T4-01-capabilities.md) | Engine capabilities per build | T1-24 | agent (cloud) | done |
| [T4-02](stage-4/T4-02-dimensions.md) | Dimensions | T4-01, T2-06, T2-08 | agent (cloud) | done |
| [T4-03](stage-4/T4-03-moving-grids-physics.md) | Moving grids: storage and physics | T4-01, T4-02 | agent (cloud) | done (follow-ups: laptop benchmark run, Rapier allocations) |
| [T4-04](stage-4/T4-04-grid-assembly-and-api.md) | Grid assembly, disassembly, splitting and the grids mod API | T4-03 (WIT part: stage 3 mod API) | agent (cloud) | engine part done; WIT part waits for T3-04 |
| [T4-05](stage-4/T4-05-riding-grids-and-network.md) | Riding grids and grid replication | T4-03, T2-03, T2-07 | agent (cloud) + owner feel review | needs-owner |
| [T4-06](stage-4/T4-06-grid-rendering.md) | Grid rendering | T4-03, T1-22 | agent (cloud) + laptop | renderer done; laptop numbers and owner review open |
| [T4-07](stage-4/T4-07-space.md) | Space and planets | T4-02, T4-03 | agent (cloud) | needs-owner (cloud part done; owner check left) |
| [T4-08](stage-4/T4-08-zones.md) | Zones | T4-01 | agent (cloud) | done |
| [T4-09](stage-4/T4-09-instances.md) | Instances | T4-02, T4-08 | agent (cloud) | done |
| [T4-10](stage-4/T4-10-progression.md) | Progression | T4-01, stage 3 mod API | agent (cloud) | todo |

Order: T4-01 first (can start now); then T4-02; then T4-03 and T4-08 in parallel; then T4-04, T4-05, T4-06, T4-07, T4-09; T4-10 with the stage 3 mod API.
