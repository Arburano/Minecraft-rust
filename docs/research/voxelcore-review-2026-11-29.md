# VoxelCore review: a base for us, or a source of ideas? (2026-11-29)

Owner request (2026-11-29): does [VoxelCore](https://github.com/MihailRis/voxelcore) fit our requirements? Would it be easier to take it as a base and extend it than to continue our own engine? What can we take from it?

**Source of the facts.** A shallow clone of the public repository at commit `f8df0bc` (release 0.33, 2026-11-29), read on the cloud VM: the README, `doc/en/`, `CHANGELOG.md`, `LICENSE` and parts of `src/`. Nothing was built or run, so no performance numbers here are measured by us. Statements about its design come from its own code and documentation at that commit.

## 1. What VoxelCore is

| Aspect | VoxelCore (at `f8df0bc`) |
| --- | --- |
| Language, size | C++, ≈ 90,000 lines in `src/` (`.cpp` + `.hpp`) |
| Rendering | OpenGL through GLFW and GLEW, GLSL shaders (`res/shaders`) |
| Mods | Content packs (`package.json`): blocks, items, entities, generators, UI, Lua scripts (LuaJIT) |
| Mod isolation | Lua states. The standard libraries are opened and `io` is removed; LuaJIT `ffi` is available to content scripts and removed only for generator scripts (`lua_engine.cpp`). With `ffi`, a script can reach native memory, so a pack is trusted code |
| Multiplayer | None as a game feature. `src/network` provides sockets and HTTP (curl) for scripts, not a game server with authority, replication and prediction |
| Threads | Chunk meshing on a thread pool (`ChunksRenderer`). Chunk creation, generation (`generator->generate`) and lighting are called from `ChunksController` on the update loop, up to 128 work items per frame |
| World generation | TOML + Lua generator: biomes with up to 4 selection parameters, a heightmap API in Lua, fragments (prefab structures), small and wide structures, "structural air", reduced-resolution biome and height maps (`biomes-bpd`, `heights-bpd`) |
| Content features | Block models, entities with skeletons and an animation format (VCA), rigging, particles, 3D text, weather and precipitation, XML UI layouts, skybox, clouds, SSAO |
| Packaging | "Projects" (`project.toml`): the application's name, its content packs, the permissions granted to scripts, its main menu |
| Data merging | "Combined arrays/objects": several packs add to one TOML or JSON list or object instead of replacing it |
| License | MPL-2.0: copyleft per file. A copied file stays MPL and its source must be offered; new files of ours may keep their own license |
| Activity | Active: release 0.33 on 2026-11-29; documentation in English and Russian |

## 2. Against our requirements (PRD)

| Our requirement | Where it is in our docs | VoxelCore | Gap if we took it as a base |
| --- | --- | --- | --- |
| Online game: servers with regions and shards, authority, prediction, 200 bots on 8 cores | PRD §8, ADR-0008/0009, stage 2 | No game server | The whole server, protocol, replication and client prediction must be written. We have it working: regions, QUIC, prediction, embedded single-player, dimensions |
| No frame spikes over 33 ms; multithreaded by default | PRD §3, §14 | Generation and lighting run on the update loop under a per-frame work cap | They must move to workers. We have done that, and measured on the laptop (T1-15, T1-25) |
| Mods sandboxed, with budgets and fuel; safe to download from a server | PRD §5, ADR-0006 | Lua with `ffi`: a pack is native code with full access | Replacing the scripting means rewriting every content API; sandboxing LuaJIT with `ffi` off breaks the existing packs |
| Render distance ≥ 8 / 12 / 16 chunks, LOD to 32–64 | PRD §14, ADR-0011 | A load distance setting; no LOD rings | LOD and GPU-driven paths must be added to an OpenGL renderer |
| Shader packs that own the frame graph | ADR-0015, T1-22 | Fixed passes in OpenGL | A render graph and a WGSL/wgpu backend: effectively a new renderer |
| Moving structures (Create-like grids with physics) | ADR-0019, T4-03 … T4-06 | No | The same work as in our plan, plus fitting it into a foreign codebase |
| Several dimensions, space, instances | dimensions.md, T4-02, T4-07, T4-09 | No dimensions in its code or docs at this commit | Our T4-02 is done; theirs would start from zero |
| Rust, wgpu, bevy_ecs, wasmtime | PRD §2, ADR-0002/0003/0006 | C++, OpenGL, LuaJIT | Two languages in one project, or a full port |
| Builds of mods with capabilities | ADR-0017/0018 | Projects + content packs: close in spirit | Ideas fit; see §4 |

## 3. Verdict: continue our own engine

**Taking VoxelCore as a base would be harder, not easier.** It is ahead of us in content: block models, animated entities, particles, UI and scripting are already there. But what we would have to add to it is exactly the hard core of our plan:

- the online server with regions and sharding;
- the sandboxed mod runtime;
- off-main-thread generation and lighting;
- LOD;
- the render graph;
- moving grids.

These are architectural, not features to bolt on. Each touches every subsystem: entity storage, the tick, threading, the mod API, the renderer. In VoxelCore each would mean rewriting large parts of a 90,000-line C++ codebase written for a single-player game, and keeping MPL on every file we change.

What we have now (≈ 54,000 lines of Rust) already covers that core:

- the server with regions;
- the QUIC protocol with prediction;
- single-player through the same server;
- dimensions;
- capabilities per build;
- the render graph (part 1);
- the WASM mod contract;
- the measured frame budget on the target laptop.

What we lack, content, is the part that is cheapest to add on our architecture and the part where VoxelCore's ideas help most.

**When the answer would change:** if the goal became a single-player sandbox with trusted Lua mods and no server, VoxelCore would be the faster path. That is not the PRD's goal (PRD §1, ADR-0001).

## 4. What we take (ideas only; no code or assets, MPL-2.0 and `docs/legal.md`)

| Idea | Where it goes | Status |
| --- | --- | --- |
| **Projects**: a build also names the game (window title, main menu look, default build in the menu), not only its mods | [T1-27](../../tasks/stage-1/T1-27-build-presentation-and-merged-data.md) part 1; ties to open question 15 (the game's name) | Task |
| **Merged data lists** ("combined arrays/objects"): several mods add biomes, ores, structures or trees to one generator's lists instead of one provider owning the whole file | T1-27 part 2, after [open question 23](../open-questions.md) | Owner decision |
| Dependency levels (`!`, `?`, `~`) and version operators | Already covered: our `[dependencies]` has semver requirements and `optional = true` (its version is checked only when the mod is present) | No change |
| Generator: reduced-resolution biome and height maps, prefab fragments, small vs wide structures, "structural air" that carves under a structure | [T1-17](../../tasks/stage-1/T1-17-worldgen-modes.md) part 2 (notes added) | Backlog |
| Heightmap operations exposed to generator mods | Stage 3 mod API (worldgen hooks) | Later |
| Skeletons, rigging and an animation format for entities | Mobs (stage 4 content) | Later |
| `random_ticks` / `block_ticks` as world parameters | Block mechanics in the simulation (20 TPS within the simulation distance, PRD §14) | Later |
| Particles, 3D text, weather and precipitation, XML-like UI layouts | Render graph passes (T1-22) and the stage 3 UI API | Later |
| A per-pack "engine use recommendations" page for modders | `docs/modding/` when the stage 3 API is published | Later |

**What we do not take:** LuaJIT scripting (ADR-0006 chose WASM components for isolation and budgets), the OpenGL renderer, the lighting implementation (ours is incremental and measured, T0-08, T1-16).
