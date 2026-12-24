# Meshing and rendering

Crates: `mesh`, `render`. ADR: 0003 (own renderer on wgpu), 0005 (32³ mesh chunk + 2×2×2 batches).

## Pipeline

```text
block edit ─► masks (incremental) ─► re-mesh queue (Interactive priority)
new chunk  ─► gather 34³ + masks  ─► queue (Visible / Prefetch)
                        │
                        ▼
              fast_mesh 32³ (binary-greedy-meshing 0.6.4)
                        │  u64 quads, 6 lists by face direction
                        ▼
        copy into the 64³ render batch (offset +0/+32 on each axis)
                        │
                        ▼
         slab allocator in a large GPU buffer ─► draw
```

## Meshing

- Crate: `binary-greedy-meshing` 0.6.4, `Mesher<32>`, the `fast_mesh` method with precomputed masks.
- Input: a 34³ buffer (32³ + 1 block of padding on each side from neighbors). The 8 core sections are gathered word by word (`Section::unpack_into`, see world-storage.md); the 1-block-thick padding shell (6 536 cells) is read with per-cell `get` — unpacking whole 4 096-cell sections for a ≤ 256-cell sliver measured ≈ 3× slower (T0-04). Uniform sections are filled without unpacking, with whole bit-range mask updates.
- Opacity and transparency masks are maintained incrementally on `set_block` (target ≤ 20 ns per edit). Building from scratch happens only on chunk load.
- Empty and solid mesh chunks are skipped by section flags; the mesher is not called. "Solid" means every section in the 4×4×4 neighborhood is fully opaque (a solid core with air padding still meshes its boundary faces).
- An edit on a mesh chunk border affects neighbors (padding): up to 4 mesh chunks (up to 8 with diagonal AO). `mesh::affected_mesh_chunks` computes the dirty set.
- Non-cubic models (stairs, fences, plants) take a separate path: precomputed model templates, instances. No greedy merging.
- Mesher boundary (ADR-0016, T1-23): `mesh::ChunkMesher` takes the gathered padded chunk (`MeshInput`: voxels + masks) and writes render buckets (`MeshChunkQuads`: the 6 quad lists and the `models` list of `ModelInstance`s). `MeshChunkBuilder<M>` is generic over the mesher, so dispatch is once per mesh chunk and the per-cell loop stays monomorphic; `CubicGreedyMesher` (the `fast_mesh` path above) is the only implementation and the default. A block selects its mesher with the registry property `mesher` (`world::MesherKind`, default and only value `cubic`). Physics, raycasts and the server never read mesh output — they use the registry collision shape (test `sim/tests/collision_source.rs`).
- Voxel LOD sections (T1-59, ADR-0023; `mesh::section`): `SectionInput` gathers one 16³ section and the slice of its six face neighbors that touches it into an 18³ buffer with the same ZXY order and masks, and `SectionMesher` runs the same binary greedy mesher at size 16 (`Mesher<16>`). A LOD mesh is per section, the unit of the protocol and of the client's cache; a missing neighbor is air, and a section that is opaque together with all six neighbors makes no quads. `lod::sections::SectionMesh` turns the quads into the far pass's colored triangles (`lod.md`).

Measured (VM 2 vCPU, ±30%, 62³ unit, pre-code research): `fast_mesh` 0.27 ms, masks from scratch 0.35 ms, `mesh()` 1.1 ms.

Measured (VM, T0-04, 32³ mesh chunk, seeded terrain corpus 4×2×4 chunks, 8.1% transparent; `mesh` bench `mesh_chunk`): gather + masks ≈ 60 µs, `fast_mesh` ≈ 42 µs, full build ≈ 99 µs, re-mesh after an edit ≈ 30 µs, mask update per edit ≈ 2.6 ns, mask rebuild ≈ 41 µs; ≈ 535 quads/chunk (4.2 KB). Bare-metal confirmation pending.

## Render batches (ADR-0005 decision)

- A 32³ mesh chunk produces quads with coordinates 0..31 (anchor planes and max corners reach 32). When copying into a 64³ batch we add an offset of 0 or 32 on each axis — a flip of bit 5 of each 6-bit coordinate field. Coordinates are stored modulo 64: a max-corner anchor field (positive face plane, or the far corner of Down/Right/Front) reading 0 means 64; such fields are always ≥ 1, so this is unambiguous. Min-corner fields never wrap.
- A batch = 8 mesh chunks, one range in the GPU buffer per face direction. Re-meshing one mesh chunk → re-copying the whole batch (`mesh::RenderBatch::pack_into`). Decided by the T0-05 benchmark (open question No. 8): full re-copy ≈ 1.6 µs vs ≈ 0.2 µs for the 8-sub-range variant (VM, 4 976-quad batch), both far under the 50 µs budget — the ~1.4 µs saving does not justify 48 ranges with per-slot counters. Bare-metal confirmation pending.
- Render buckets (ADR-0016, T1-23): a batch holds one range per bucket — `PackedVoxelQuads` (the 6 per-direction quad ranges above) and `ModelInstances` (block-model instances of all 8 slots, same 6-bit coordinate fields, so the same bit flip adds the offset). `SmoothMesh` and `WaterSurface` are declared (`mesh::RenderBucket`) and not implemented. `render::terrain` keeps a range per bucket for each resident batch, each from its own `RangeArena`; model instances are accounted for (`FrameStats::models_resident`) but not drawn until the block-model pipeline exists — no mesher produces them yet. Empty buckets cost nothing. No world format change (ADR-0016 decision 4).
- Number of draw commands: ≈ as for a 62³ unit (≈ 600 at 12 chunks without indirect), not ≈ 4,500 for separate 32³ ones.

## Biome tints (T1-46)

- Grass and leaves are tinted per biome in the fragment shader, not in the quad (a tint in the quad would stop greedy merging at every border, like light).
- The layer table entry (`state × face`) carries the texture layer in bits 0–27 and the tint kind in bits 28–29: none, grass, foliage, or grass on the side overlay only. Tinted textures from a source (installation or pack) are stored gray; the grass side keeps its dirt and stores the overlay's coverage in alpha (255 none … 128 full, so the opaque pass's alpha test keeps it). Fallback textures are drawn as they are.
- Tint atlas: a 1,024 × 1,024 two-layer RGBA8 sRGB texture (grass, foliage), one texel per block column, toroidal over world x and z (binding 8), 8 MiB. It starts with the default tints; the client uploads 16 × 16 texels per column (`TerrainRenderer::upload_tints`) when a column arrives and again for neighbours blended without it.
- Blend: each block column takes the average of the biome tints in the 5 × 5 block columns around it, two blocks into the neighbours (`client::tints::blend_column`), so borders fade over five blocks.
- Shader packs get the tinted albedo (the v2 geometry entry applies the same tint). Far-LOD colors and hotbar icons use the default tint on the CPU (`textures::default_tinted`); the far LOD does not take the biome tint yet (T1-44 can read the same atlas).
- Cost: one extra texel fetch per fragment on tinted layers only.

## Quad format (8 bytes)

| Bits | Field |
| --- | --- |
| 0–5, 6–11, 12–17 | x, y, z in the batch (0..63, modulo 64: a max-corner field of 0 means 64, see above) |
| 18–23, 24–29 | width, height (stored as is, 1..=32 within a mesh chunk) |
| 32–47 | block type / texture index (16 bits) |
| 48–55 | flat face light (reserve, if the 3D light texture is unavailable) |
| 61–63 | face direction (0 Up, 1 Down, 2 +X, 3 −X, 4 +Z, 5 −Z) — written only into the GPU copy at upload (T1-11), never by the mesher |
| rest | reserved (AO flags, animation) |

On the CPU the face direction is not stored in the quad — it is given by the list (6 ranges). The upload writes it into bits 61–63 of the GPU copy so that one draw can cover several neighboring direction ranges of a batch. Smooth light and AO are not put into the quad: greedy merging would break quads on every light change. The shader reads light from the sections' 3D light texture and computes both per fragment (T1-36, owner decision 2026-12-05).

## Capability probe (at client start)

We read `adapter.features()`, `limits()`, `get_downlevel_capabilities()` and choose a path:

| Path | Condition | What we do |
| --- | --- | --- |
| A. GPU-driven | `INDIRECT_EXECUTION` + compute + `MULTI_DRAW_INDIRECT_COUNT` (DX12, Vulkan 1.2+) | compute culling writes indirect arguments, 1–3 calls per pass |
| B. Vertex pulling | `DownlevelFlags::VERTEX_STORAGE` | CPU culling, a draw per render batch × direction, quads from a storage buffer, vertex from `vertex_index` (quad = `vertex_index / 6`); `first_instance` carries the render batch slot (direct draws only) |
| C. Fallback | no storage in the vertex shader (GL ES 3.0, old drivers) | the same 8 bytes as a per-instance `Uint32x2` attribute, 4 vertices per instance |

Stages 0–1 build B and C; A comes from stage 2, only after measurements (analysis §13.3). Capability dump on an iGPU and GTX 1050 (Vulkan, DX12, GL) — task T0-06; stage 0 evidence is taken on Radeon RX Vega 10 + GTX 1660 Ti instead (open question 12, T0-14), so GTX 1050 remains unverified. The [2026-11-19 laptop probe](../research/gpu/laptop-probe-2026-11-19.json) shows `VERTEX_STORAGE` and `TIMESTAMP_QUERY` on both adapters on all three backends, so both select path B; B/C measurements and the [summary](../research/gpu/summary-2026-11-19.md) are in T0-14.

Platform findings from T0-14 that the stage 1 renderer must handle:

- **Path choice:** on the Vega 10 iGPU path C was 25–32% faster than B on all backends (synthetic unit quads, non-indexed B). The default stays B until re-measured — [open question 13](../open-questions.md).
- **Vulkan on AMD switchable-graphics laptops:** `VK_LAYER_AMD_switchable_graphics` made Vulkan enumerate zero adapters; it worked only with `VK_LOADER_LAYERS_DISABLE=VK_LAYER_AMD_switchable_graphics`. Players cannot be asked to set environment variables, so backend selection must fall back (DX12 on Windows, then GL) when Vulkan returns no adapters, and must never assume Vulkan exists.
- **Selection (T1-05, `render::selection`):** `attempt_order` is a pure function over the enumerated adapters: backends by the user's choice, then `Vulkan → DX12 → GL` on Windows (`Vulkan → GL` on Linux, `Metal` on macOS), then any other backend that listed adapters; inside, adapters whose name matches the user's setting, then by GPU class (`HighPerformance`: discrete first — the default; `LowPower`: integrated first), then by name. Since T1-32 the order is: name match, then the user's backend (if chosen), then GPU class, then the default backend order, then name — so a discrete GPU listed only by DX12 beats an integrated GPU that Vulkan lists alone (the switchable-graphics layer can hide one GPU instead of both); the owner's laptop ran on the Vega 10 with the old order. `select_for_surface` also reports the adapters it considered and those that cannot present to the window; the settings list them and show why each unused GPU was not used. Software adapters come last of all. `select_device` enumerates each backend separately (an empty Vulkan does not hide DX12), tries device creation along that order and reports failed attempts. The user preference (`GpuPreference`: backend, adapter name, power) is serde-serializable for the client settings (T1-13). `gpu-select` prints the decision on a real machine.
- **Adapter order is not stable:** the NVIDIA "preferred GPU" program setting swapped DX12/Vulkan indices and made GL expose only the iGPU. Select adapters by type/capability/name, never by index.
- **GL on the AMD iGPU:** `gpu-probe` crashed at process exit (segfault, after valid output) while GL was on the Vega 10 ([note](../research/gpu/probe-crash-note-2026-11-19.txt)). The renderer's GL shutdown path needs a test on this driver.

## Culling

1. Frustum: CPU, by render batches (AABB), then by mesh chunks.
2. Face directions: draw only ≤ 3 directions facing the camera (per batch).
3. Cave culling: a visibility graph between mesh chunk faces (which faces are connected by air); BFS traversal from the camera. Target ≥ 50% of units discarded in a cave.
4. Hi-Z occlusion — only on path A and only after measurements; with a second pass for what was rejected by the previous frame.

## Terrain renderer (T1-11, `render::terrain`)

- **Quad buffer:** one GPU buffer for all render batches. `RangeArena` (first fit, coalescing free list) gives each batch one contiguous range holding its six direction lists back to back; replacing a batch frees and re-allocates its range. A full buffer is an error the caller handles (bigger buffer or lower distance); defragmentation is not needed at stage 1 sizes.
- **Batch slots:** up to 4,096 resident batches; a uniform array holds each slot's world origin. Path B passes the slot as `first_instance`, path C as `first_vertex / 4` (its instances are the quads). The indexed B variant (open question 13) pulls 4 vertices per quad with a shared `0 1 2 2 1 3` index buffer of 65,536 quads and `base_vertex = first quad × 4`.
- **Light:** a 512 × 512 × 128 `R8Uint` atlas of 8,192 bricks (16³, texel `block | sky << 4`, brick axes x, z, y so the section's YZX bytes upload as is) plus a toroidal 80 × 32 × 80 `R32Uint` indirection volume (64 × 32 × 64 until T1-31; it bounds the full-data render distance: `(MAX_RENDER_DISTANCE + 4) · 2 < 80`, so 32 chunks) of sections: bit 31 = brick slot, otherwise the section's uniform light (most sections: open sky or dark rock need no brick). Unknown sections read as open sky. The fragment shader takes the light of the cell in front of the face (flat light), or, with smooth lighting on, smooth light and ambient occlusion from the 3 × 3 cells in front of the face (T1-36, `lighting.md`, "Smooth light and AO").
- **Textures:** one `texture_2d_array` with the asset pipeline's mips; a `state × direction → layer` table in an `R32Uint` texture; repeat sampler, world-space UVs, alpha test at 0.5.
- **Culling per frame (`prepare`):** frustum per batch AABB, then face directions (`visible_face_mask`, at most 3 when the camera is outside the box), neighboring visible directions merged into one draw. Cave culling: the loader computes `mesh::ChunkVisibility` (which of a mesh chunk's 6 faces are connected through non-opaque cells, a 36-bit matrix) in each mesh job; `cave_visible` walks from the camera's mesh chunk through connected faces, never stepping back against a direction already taken, limited by the frustum and the render distance. Its result (as a set of batches) can be passed to `prepare`.
- **Translucent layer (T1-41):** blocks with `render_layer = "translucent"` (water) are split from the opaque quads after meshing (`MeshChunkQuads::split_translucent`) and stored after them in the batch's quad range. `prepare` builds one translucent draw per visible batch (all six directions, no face-direction culling), batches sorted back to front by the distance of their center; `render_translucent` draws them after the opaque terrain and entity boxes with alpha blending, depth test on, depth write off (`fs_translucent`, the texture's alpha). Quads inside one batch are not sorted. Packs with their own G-buffer draw the translucent layer through their opaque pipeline until `gbuffer_translucent` exists.
- **Quality profiles:** `QualityProfile::{Low, Default, High, Ultra}` = 8 / 12 / 16 / 24 chunks, fog start, mipmaps; render distance is never below 8. The settings' slider (T1-30) overrides the profile's distance (`Settings::render`), within `MIN_RENDER_DISTANCE..=MAX_RENDER_DISTANCE` (8–32 since T1-31), and changes it in a running world. Since T1-31 the settings screen has only the slider; the profile stays in the settings file for fog and mipmaps. Since T1-50 `mipmaps` is used: off clamps the block sampler to the full-size mip level (`TerrainRenderer::set_mipmaps`), and the setting `texture_filtering` overrides the profile.
- **Shader packs (T1-19):** the fragment code calls the hooks `pack_light_curve`, `pack_surface` and `pack_fog` (`terrain::hooks`; the built-in versions were bit-identical to the T1-11 code; since T1-47 the built-in fog uses the horizontal distance, as the far LOD does, so terrain seen from high above is not fogged out). A pack may replace any of them, and `set_shader_pack` validates and rebuilds the pipeline in place. Pack options and time arrive at binding 7 (`pack_option`, `pack_time`). The post pass (`terrain::post`) renders the world to an off-screen target and runs the pack's `pack_post` with color and depth. `set_textures` swaps the block textures and the layer table without re-uploading anything. See `docs/modding/packs.md`.
- **Example:** `cargo run --release -p client --example screenshot -- [radius] [out.bmp] [B|Bi|C]` renders a generated world offscreen (works on software Vulkan); `FRAMES=n` adds timed frames with GPU timestamps for the laptop measurement.

## Textures

- Texture arrays (`texture_2d_array`) instead of an atlas; a separate array for each texture size (16, 32, 64…). The default wgpu limit is 256 layers; more — several arrays or a higher limit if the adapter allows.
- Mipmaps are generated during asset conversion (not at runtime). This is the "smaller texture farther from the player" (PRD §14, No. 5). The 2×2 box filter weights color by alpha, so transparent texels (leaves, glass) do not darken edges (`assets::Rgba8Image::mip_chain`).
- `assets::TextureSet` keeps one array per size, splits at 256 layers, and loads lazily: `require(name, load)` converts a texture on first use and reports new layers (`take_added`) for upload.
- BC7 compression — only for HD packs.

## Render graph and profiles

Passes: opaque → transparent (sorted by batches from farthest) → water → entities → particles → UI. Optional: shadows, SSAO, clouds, fog. The Low profile turns optional passes off first; render distance is not below 8 chunks on any profile (PRD §14).

Accepted (2026-11-27), not implemented yet: a programmable render graph that shader packs can extend (shadow, G-buffer with MRT, deferred, translucent, composite stages, vertex hooks with bounded displacement) — [ADR-0015](../adr/0015-programmable-render-graph.md), [render-graph.md](render-graph.md). Render buckets by geometry type and the `ChunkMesher` trait ([ADR-0016](../adr/0016-geometry-agnostic-meshing.md)) are in place since T1-23 (see "Meshing" and "Render batches"); only the cubic mesher and the quad pipeline draw anything. Until T1-22 lands, the passes above are what is built.

## Budgets

- 60 FPS on an iGPU / GTX 1050 at 12 chunks; GPU frame ≤ 8 ms for geometry (T0-06).
- Command recording CPU ≤ 1 ms per frame.
- The main unmeasured risk: vertex throughput on an iGPU (≈ 0.5 million quads = 3 million vertices per frame, estimate).

## Gamma (T1-55)

The "Gamma" setting (50–150 %) is a last pass over the finished image, built-in and shader-pack output alike, before the UI (`render::gamma`). At 100 % the pass and its off-screen image are not used.

## Look-only features and their switches (T1-56, ADR-0021 decision 6)

Every feature that changes how the game looks but not how it plays. Weak PC turns each one off (brightness and gamma are neutral values, not features).

| Feature | Switch |
| --- | --- |
| Smooth lighting, ambient occlusion, screen-space AO | Advanced graphics |
| Distance fog | Advanced graphics (kept on by Weak PC: without it the world ends in a hard edge) |
| Biome colors of grass and leaves | Advanced graphics |
| Smooth zoom | Advanced graphics |
| Voxel far view, textures in the far view | Advanced graphics |
| Translucent water, texture filtering | Advanced graphics |
| Shader-pack shadows, anti-aliasing, blur, light rays | Advanced graphics |
| Dynamic light | Dynamic light page |
| Shader pack | Shaders tab (Weak PC keeps the pack, its effects off) |

Not switches: the block outline and digging cracks (they show what the player is aiming at and how far digging is), the HUD (F1), far view distance and far detail (distance settings). Clouds, weather particles, animated textures, view bobbing, hand sway and break particles do not exist yet; each gets its switch in the task that adds it.
