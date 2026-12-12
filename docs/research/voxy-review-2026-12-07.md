# Voxy review: how it gets smooth far terrain, and what we take (2026-12-07)

Owner request (2026-12-07): analyze the Voxy mod ("it works perfectly") and say how we can reach the same quality and smoothness.

**Source of the facts.** The owner's copy of `voxy-0.2.20-beta.jar` (Fabric mod for the other game, author "Cortex", commit `5bf3335`). Its `fabric.mod.json` declares **All-Rights-Reserved**, so Voxy is like OptiFine in `docs/legal.md`: **ideas only, never code**. The bytecode was **not decompiled** and its shader sources were **not read**. What is below comes from the archive's structure: package and class names, shader file names, bundled libraries, the configuration strings in its language file, and its dependencies. Architecture read from names is an inference and is marked as such; nothing was run, so there are no measured numbers here.

## 1. What the archive shows

| Area | What is there | What it suggests (inference) |
| --- | --- | --- |
| World data | `common/world`: `WorldEngine`, `WorldSection`, `ActiveSectionTracker`, `SaveLoadSystem3`, `WorldUpdater`; `common/voxelization`: `VoxelizedSection`, `WorldConversionFactory`, `WorldVoxilizedSectionMipper`, `ILightingSupplier` | A true 3D voxel LOD: sections of voxels with mip levels built from full sections, light kept with them |
| Where data comes from | `common/world/service`: `VoxelIngestService`, `SectionSavingService`; option "Chunk Ingest: convert new chunks into LoDs"; `commonImpl/importers` | Every chunk the client loads is converted and kept; existing saves can be imported |
| Storage | `config/storage`: LMDB, RocksDB, Redis, in-memory; `config/compressors`; bundled zstd, LZ4, XZ | A persistent key-value store of compressed sections: the far view is there at once on the next visit |
| Selection | `rendering/hierachical`: `HierarchicalOcclusionTraverser`, `NodeManager`, `AsyncNodeManager`, `NodeStore`, `NodeChildRequest`, `NodeCleaner`; shaders `lod/hierarchical/traversal_dev.comp`, `queue.glsl`, `screenspace.glsl`, `cleaner/*`; option "Pixels² of subdivision size: maximum screen-space AABB before subdividing to smaller LoDs" | A tree of nodes walked **on the GPU**; a node is split while its projected size on screen exceeds a pixel threshold, so the level follows the **screen-space error**, not fixed rings. Children are requested asynchronously; unused nodes are cleaned |
| Occlusion | `shaders/hiz/hiz.comp`, `lod/gl46/cull/raster.*` | A hierarchical-Z depth pyramid; nodes and sections hidden behind nearer geometry are culled before drawing |
| Geometry | `rendering/building`: `RenderGenerationService`, `RenderDataFactory`, `BuiltSection`, `OccupancySet`; `section/geometry`: `BasicSectionGeometryManager`, `BasicAsyncGeometryManager`; `GeometryCache`; shaders `quad_format.glsl`, `quads.frag`, `quads3.vert` | Meshing to packed quads on worker threads, all sections in one large GPU buffer, a cache of built geometry |
| Draw | shaders `gl46/prep.comp`, `cmdgen.comp`, `util/prefixsum/*`, `scatter.comp`, `memcpy.comp`; `gl46/buildtranslucents.comp` | **GPU-driven drawing**: a compute pass writes the draw commands of visible sections (prefix sums), then one multi-draw-indirect call draws them; translucent quads are gathered separately |
| Look of blocks | `model/bakery`: `SoftwareRasterizer`, `SoftwareModelTextureBakery`; `ColourDepthTextureData`, `MipGen`, `ModelStore`; `block_model.glsl` | Each block model is rendered (in software) into small color + depth images per face, with mips: far blocks keep their textures and shapes, not one average color |
| Meeting the near terrain | `post/setup_stencil_depth.frag`, `depth_copy.frag`, `blit_texture_depth_cutout.frag`; option "Fog and fade: fog and fade / fog only / fade only / off" | The LOD is drawn only where the near terrain is not, by depth and stencil, and the hand-over is a fade, not a hard edge |
| Extras | `post/ssao.comp`, option "SSAO mode: auto / basic / better / best"; `lod/lighting.glsl` | Screen-space ambient occlusion over the LOD; light (sky and block) in the far view |
| Threads | `common/thread`: `UnifiedServiceThreadPool`, `MultiThreadPrioritySemaphore`, `ServiceManager`, `PerThreadContextExecutor`; options "Service threads", "Use sodium threads: can reduce stuttering when moving quickly" | One pool for all background services with priorities; the render thread only uploads and draws |

## 2. Why it feels smooth (inference)

1. **The data is already there.** Everything once seen is stored, compressed, on disk. Flying back over known land draws at once; only new land waits.
2. **No ring borders.** The level is chosen per node by its size on screen, so detail changes gradually and is the same in every direction; there is no ring edge that pops when the player crosses a boundary.
3. **Never a hole.** A parent node stays drawn until its children's geometry is on the GPU.
4. **The CPU does little per frame.** Culling, level choice and draw commands run on the GPU; one indirect draw for all sections. The frame time does not grow with the number of sections.
5. **Background work has priorities and a budget,** so meshing and ingest never stall a frame.
6. **The far view looks like the near one:** real 3D shapes (cliffs, overhangs, arches, buildings, trees), block textures, light, SSAO, and a fade at the seam.

## 3. Where we are (T1-28 … T1-43, `docs/architecture/lod.md`)

| | Voxy (inferred) | Us today |
| --- | --- | --- |
| Shape | 3D voxels, mip levels | **2.5D height tiles** (top block and height per sample); tree crowns drawn on top. No overhangs, caves openings, arches, bridges |
| Source | the real loaded world, edits included, at every level | the server's generator 2D pass + edited column surfaces (T1-43). Server is the source (ADR-0011) |
| Persistence | on-disk store, instant on return | no client disk cache yet (in the design, not done) |
| Level choice | screen-space error per node, GPU traversal | fixed power-of-two rings around the player |
| Culling | HiZ occlusion + frustum | frustum only |
| Draw | GPU-built commands, one indirect draw | one vertex buffer and draw per tile |
| Block look | baked per-face textures with mips | one averaged color per face (T1-33); textures are T1-44 (todo) |
| Seam with near terrain | depth/stencil composite + fade | ready mask + depth hand-over (T1-32, T1-39), fog at the far view distance |
| Light, AO | yes | sky light only, no AO |
| Meshing | worker threads with priorities | main thread, ≤ 1.5 ms per frame |

Our own first design (`lod.md`, "Model") already is the Voxy model: LOD *n* is a 16³ palette section of 2ⁿ-block voxels, meshed by the same mesher. The height tiles were the quick way to 256–1024 chunks (T1-28, T1-31). Voxy confirms the original plan.

## 4. What we take, within our rules

ADR-0011 keeps: **the server computes LOD**, the client never generates it (no seed on the client). That does not stop any idea above: the server builds the voxel pyramid from the columns it has (generated and edited), and the client caches what it received. Voxy's client-side ingest of loaded chunks is the one idea we do not take as is; if wanted, it needs a new ADR (it would leak nothing the client does not already have, but it would split the source of truth).

Proposed work, in order (each a task; owner decides):

| # | Task | Idea from Voxy | Notes |
| --- | --- | --- | --- |
| 1 | **Client disk cache of LOD** (key: world, dimension, level, position, version; invalidated by `LodChanged`) | the persistent store | Smallest step with the most felt effect: instant far view on return. Already in `lod.md`, not done |
| 2 | **Meshing far geometry on workers** with priorities and an upload budget | the service pool | Removes the 1.5 ms main-thread mesh slice; uses the T1-50 upload budget |
| 3 | **Voxel LOD sections (3D)**: server pyramid of 16³ sections at levels 1–4 from real columns, sent like columns; the mesher meshes them; height tiles stay beyond the voxel levels | true 3D LOD | ADR first ("Proposed"): format, server memory and disk, cost per edit (≤ 5 ancestors per level, as T1-43). Biggest visual gain: cliffs, overhangs, buildings far away |
| 4 | **Selection by screen-space error**: a quadtree/octree of nodes, split while the projected size exceeds N pixels², parent kept until children are on the GPU | hierarchical traversal | First on the CPU (cheap for a few thousand nodes); a GPU traversal only if measurements ask for it |
| 5 | **GPU-driven far draw**: all far meshes in one buffer, a compute pass for frustum + HiZ occlusion that writes indirect commands, one multi-draw-indirect | cmdgen + HiZ | Needs compute and indirect draws: check on Vega 10 and the GTX 1660 Ti; path C (GL ES) keeps today's renderer. Before/after benchmark (rule 3) |
| 6 | **Block textures in the far view** | the model bakery | = T1-44. Our texture arrays already have mips; non-cube models (fences, torches) can be baked to per-face images later |
| 7 | **Fade at the seam** between near terrain and far view (dithered or alpha over a few blocks), as a setting like "fog and fade / fog / fade / off" | fog and fade | Complements the T1-32 ready mask |
| 8 | **Far light and AO**: block light kept in voxel LOD sections; SSAO as a graphics option (off on Weak PC) | lighting, SSAO | After 3. SSAO must be a visual-only switch (ADR-0021 decision 6, T1-56) |

**What to measure** (honest numbers, rule 7): frame time and 1% lows on the bench route with far view 256 and 512, before and after 2, 4 and 5; time to a full far view on a return visit, before and after 1; holes and pops counted on the screenshot route of 8 viewpoints (`lod.md` target: 0 visible holes).

## 5. What we do not take

- Any code, shader or asset from the jar (All-Rights-Reserved).
- Its storage engines (LMDB, RocksDB, Redis): our region files and zstd already cover a client cache; a new dependency only with a reason (rule 5).
- Client-side LOD generation from loaded chunks, unless an ADR changes ADR-0011.
