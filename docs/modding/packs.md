# Resource, texture and shader packs

[ADR-0014](../adr/0014-resource-and-shader-packs.md); implemented in T1-19.

Packs are optional files the player puts into their data folder: `%APPDATA%\voxel-engine`, `~/Library/Application Support/voxel-engine` or `~/.local/share/voxel-engine` (the folder is named after the working title, open question 15). The game ships no packs. In the menu, **Settings → Resource packs… / Shader pack…** (also on the pause screen in a world) enables and orders them; changes apply at once, without a restart. Start with `--safe-mode` to turn all packs off.

## Resource and texture packs

`<data>/resourcepacks/<pack>/` (a folder) or `<data>/resourcepacks/<pack>.zip`:

```text
pack.toml                     name = "…", description = "…"
assets/<namespace>/textures/<path>.png
```

- **The community format works as is:** a `pack.mcmeta` instead of `pack.toml`, with `assets/minecraft/textures/block/*.png`. A texture pack is a resource pack that only has textures.
- **The stack:** enabled packs in the player's order (the top one wins), then the player's own licensed installation (T1-14), then our fallback textures. A file missing in a pack falls through to the layer below, so partial packs work.
- **HD:** all layers take the size of the largest texture found (a power of two, 16–256 px). Smaller ones are scaled up without smoothing, so pixel art stays sharp.
- **Block textures:** the block files name the textures per face (`textures = { top, bottom, side, north/south/east/west, side_overlay, all }`) and the gray textures' tints (`tint = { … = "grass" | "foliage" | "water" }`); see [datapacks.md](datapacks.md).
- **Not read yet:** models, sounds, translations, fonts; animated textures use their first frame.

## Shader packs (hook interface version 1)

`<data>/shaderpacks/<pack>/` or `.zip`:

```text
shaderpack.toml               name, description, hook_version = 1, [[option]] sliders
shade.wgsl                    terrain hooks (any subset)
post.wgsl                     full-screen post pass (optional)
```

At least one of `shade.wgsl` and `post.wgsl` is required.

A shader pack changes how the world **looks**, not how geometry is built. Quad decoding, culling and draw submission stay the engine's, so render paths B, Bi and C and the frame budgets hold with any pack. Every file is validated when the pack is applied. On an error the game prints it (with the line) to the console, shows a notice and keeps the built-in look.

### `shaderpack.toml`

```toml
name = "Warm glow"
description = "…"
hook_version = 1          # this game: 1; another version is refused
[[option]]                # up to 8; pack_option(0) is the first
id = "warmth"
label = "Warmth"
min = 0.0
max = 1.0
default = 0.5
```

The values the player sets are stored in `settings.toml` per pack.

### Terrain hooks (`shade.wgsl`)

Define any of these; the engine's built-in version is used for the rest. The built-in versions reproduce the default look exactly.

```wgsl
fn pack_light_curve(level: f32) -> f32                       // light level 0..15 → brightness
fn pack_surface(s: Surface) -> vec3<f32>                     // the lit color of a block face
fn pack_fog(rgb: vec3<f32>, world: vec3<f32>, eye: vec3<f32>,
            sky: vec3<f32>, start: f32, end: f32) -> vec3<f32>
```

Available to pack code:

- `struct Surface { albedo: vec4<f32>, normal: vec3<f32>, world: vec3<f32>, block_light: f32, sky_light: f32, daylight: f32 }`. Light levels are 0–15; `daylight` is 0–1. With smooth lighting on (T1-36) the light levels are the smooth, fractional values, and the engine multiplies what `pack_surface` returns by the ambient occlusion factor (0.55–1.0) before the fog. `smooth_light(world, normal) -> vec3<f32>` (block, sky, AO) is callable from pack code too, also from a version 2 pack's `pack_fragment`.
- `pack_option(i: u32) -> f32` and `pack_time() -> f32` (seconds since the world opened).
- `camera.view_proj`, `camera.position.xyz` (the eye), `camera.fog.xy` (start, end) and `camera.sky.rgb`.
- `camera.view_proj_rel` and `camera.origin.xyz` (`vec4<i32>`): the camera-relative projection and the whole block it is relative to (T4-07). `world - vec3<f32>(camera.origin.xyz)` is precise only near the origin; far from it (space, ±10⁶ blocks) `world` itself has lost precision, so packs that need exact positions there should wait for the relative position in `Surface` (follow-up).
- Your own helper functions, named so they do not clash with the engine's: prefix them with your pack's name.

### Post pass (`post.wgsl`)

```wgsl
fn pack_post(color: vec3<f32>, uv: vec2<f32>, depth: f32) -> vec3<f32>
```

It runs once per pixel over the rendered world, before the UI. `depth` is the raw depth buffer value (0 near … 1 far). `pack_option` and `pack_time` work here too.

### Example

[`docs/examples/shaderpacks/warm-glow/`](../examples/shaderpacks/warm-glow/): a warmer light curve, saturation, smoother fog and a vignette with three sliders. Copy the folder into `<data>/shaderpacks/` and choose it under Settings → Shader pack.

## Versioning

The hook interface has a version (`hook_version`). A change that breaks packs raises it, and packs for an older version are refused with a clear message rather than drawn wrongly. New hooks (for example shadows, reflections or water) are added in later versions with their own budgets. Hook version 2 — a render graph with G-buffer, deferred and composite stages, vertex hooks and up to 32 options — is specified in [render-graph.md](../architecture/render-graph.md) ([ADR-0015](../adr/0015-programmable-render-graph.md)). Part 1 is implemented (T1-22): `hook_version = 2` packs with `[targets]`, `[[pass]]` in the `gbuffer_opaque`, `deferred`, `composite` and `final` stages, `pack_vertex` / `pack_fragment` / `pack_fullscreen`, and the `PackFrame` uniform. Part 2a adds sun shadows and TAA jitter:

- `[shadow]` with `resolution` (512–4096), `cascades` (1–4) and `distance`;
- an optional `shadow` pass whose `pack_vertex` displaces the casters;
- `shadowtex0` and `pack_shadow(world, normal)` in full-screen passes;
- `jitter = true` with `pack_frame.jitter`.

The player can turn optional effects off (T1-53, [ADR-0021](../adr/0021-optional-pack-passes.md)). Mark a `deferred` or `composite` pass with `when = "shadows"`, `"anti_aliasing"`, `"blur"`, `"light_rays"` or `"dynamic_light"` and it does not run with that setting off. Such a pass must write only targets it also reads, and nothing else may read a history target it writes. `pack_frame.settings` has one bit per setting that is on (1, 2, 4, 8, 16 in that order). With shadows off, `pack_shadow` returns 1 without any `when`. Shader packs change only the picture, never mechanics.

Part 2b adds blended water, block ids and the GPU cost on the settings tab:

- a `gbuffer_translucent` pass draws the water, blended onto targets written earlier; `depth1` is readable after it (details in [render-graph.md](../architecture/render-graph.md));
- `PackVertex` is `world`, `normal`, `layer` (texture layer) and `block_id`; `PackVaryings` and `PackFragment` carry eight `vec4` values, `v0` to `v7`;
- the manifest's `block_ids` lists the blocks the pack wants to tell apart, as block names (`"core:water"`) or block tags (`"#render:leaves"`, on the leaves of the base game), at most 64. `v.block_id` is the number of the first entry that matches the block, counting from 1, and 0 for every other block. Numbers of block states differ between builds, so there is no other way to name a block;
- a moving vertex must stay within `max_displacement`, and should depend only on its world position, so corners that neighbor faces share stay together. Faces are merged into large quads, so only their corners move; a small crack can show where a small face meets the middle of a large one;
- entities (boxes, until models exist) are drawn in the `gbuffer_opaque` pass through the same two hooks, with `layer = 0xffffffff`, `block_id = 0`, their color as `albedo` and no texture coordinates; they cast no shadows yet;
- while the pack runs, its settings tab shows the GPU time per stage (when the GPU can measure it). If the frames stay over 16.7 ms (the 60 FPS frame budget) for about two seconds, the game says so once and the tab offers the built-in look. It never switches by itself.

`setup` and colored shadows come later; a pack that declares them is refused with a message naming the pass and the built-in look stays. Examples:

- [`docs/examples/shaderpacks/sunlit-deferred/`](../examples/shaderpacks/sunlit-deferred/): G-buffer, deferred sun lighting with fog from depth, tone mapping and a vignette;
- [`docs/examples/shaderpacks/sunlit-shadows/`](../examples/shaderpacks/sunlit-shadows/): the same with sun shadows in three cascades and temporal anti-aliasing;
- [`docs/examples/shaderpacks/breeze/`](../examples/shaderpacks/breeze/): the same with waving leaves (`block_ids`) and tinted water (`gbuffer_translucent`).

Version 1 packs work unchanged.
