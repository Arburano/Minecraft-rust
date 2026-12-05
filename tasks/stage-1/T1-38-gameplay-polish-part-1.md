# T1-38. Gameplay polish, part 1

- **Status:** needs-owner (cloud part done; laptop look check)
- **Depends on:** —
- **Owner:** agent (cloud) + laptop (look check)

## Goal

Owner queue (autopilot): first check what exists, then add the missing pieces:

- block highlight (an outline of the targeted block);
- hold to dig, with break time and cracks once hardness exists (otherwise repeat with a delay);
- biome tints for grass and leaves.

## What exists (survey, 2026-12-04)

- **Target:** `Session::target()` (`crates/client/src/session.rs`) raycasts the block under the crosshair (`sim::raycast`). Nothing draws it: no outline, no highlight pass in `render`.
- **Digging:** `MouseButton::Left` on press calls `Session::dig()` once (`crates/client/src/app.rs`, `WindowEvent::MouseInput`). The block breaks at once. Holding the button does nothing more, and no release event is handled.
- **Hardness:** block files have `hardness = …` (20 of 22 base-game blocks; `torch` and `water` have none). `BlockDef::from_toml` parses it and drops it (`let _ = (&raw.hardness, …)` in `crates/world/src/registry.rs`). `BlockProps` has no hardness; it is `Eq + Hash`, so a float field does not fit there.
- **Tints:** `crates/client/src/textures.rs` tints gray textures with a fixed color per tint name (`tint_color`: "grass", "foliage", …), baked into the texture array. `worldgen::config::Biome` exists, but no biome reaches the client or the shader.

## Plan

1. **(done)** **Hardness in the registry:** keep it out of `BlockProps`; store it per state in a separate table, `Registry::hardness(id) -> Option<f32>` (`None` = cannot be dug by hand time rules: instant for missing, as now). Test: parsed values from the base game.
2. **(done)** **Hold to dig** (`crates/client`, `digging.rs`; open question 24): a `Digging` state (target block, progress 0..1). `Session::dig_tick(dt, held)`: break time `= 1.5 · hardness` s (`// OPEN-QUESTION:` for the formula and tools until decided; add a row in `docs/open-questions.md`); the block breaks when progress reaches 1; changing target resets; hardness 0 or none breaks at once. `app.rs` tracks the button held (press and release). Tests on the timing without a window.
3. **(done, look check pending)** **Cracks:** (`Session::crack()` → 0..=9, drawn by `render::outline` as a procedural pattern, no texture) progress in 10 stages handed to the renderer as the target's crack stage; drawn with the outline (step 4).
4. **(done, look check pending)** **Outline:** a line pipeline in `render` drawing the 12 edges of the target's box (collision box) slightly inflated, depth tested. Look check on the laptop → `needs-owner` part.
5. **Biome tints → follow-up T1-46 (design below).** Too large for this task: it touches the generator, the column format, the stream and the shader.

## Design: biome tints (for T1-46)

- **Data.** Each biome in the generator's data file gets `grass_tint` and `foliage_tint` (sRGB hex). The current fixed colors in `textures.rs::tint_color` become the defaults, so a biome without them looks as today.
- **Where the biome lives.** The generator already picks a biome per column cell. Keep a 16×16 `u8` biome index per column (256 B) in `Column`, saved with the column and sent in `ColumnPayload` (a format and protocol version bump). The index points into the build's biome list, which the client gets from the same mod data.
- **Blend.** Tint per block column = the average of the tints in a 5×5 neighbourhood (smooth borders), computed on the client when a column and its neighbours are present.
- **Shader, not the quad.** Same reason as the light (`meshing-and-rendering.md`, "Quad format"): a tint in the quad would stop greedy merging at every border. Instead a 2D tint atlas (RGBA8, one texel per block column, two layers: grass and foliage) around the camera, like the 3D light atlas, and a per-texture-layer flag `tint: none | grass | foliage` read in the fragment shader. The texture array then stores tinted textures **untinted** (gray), and the shader multiplies.
- **Cost.** 256 B per column in RAM, on disk and on the wire before compression (a few bytes after zstd for one-biome columns); one extra texture fetch per fragment on tinted layers only.
- **Tests.** Biome index round trip (store, protocol); the blend on a two-biome border; shader validation; a look check on the laptop.
- **Far LOD.** Its per-sample colors take the column's tint too (T1-44 can use the same atlas).

## Result

- Hold to dig: `crates/client/src/digging.rs` (pure timing state, unit tests), `Session::dig_tick` / `Session::crack`, the left button held in `app.rs`, a session test that digs the ground with simulated frames. Break time `1.5 s × hardness` by hand is open question 24.
- Outline and cracks: `crates/render/src/outline/` (24-vertex line list and a 36-vertex crack overlay with a procedural Voronoi pattern, no texture), drawn after the entity boxes in `view.rs`. Not drawn through shader-pack render graphs yet (entity boxes are not either).
- Biome tints: designed above, moved to T1-46.
- **Laptop check (owner):** the outline is visible but thin on all GPUs (wgpu lines are 1 px); the cracks look acceptable and do not z-fight; holding the button feels right (dirt ≈ 0.75 s, stone ≈ 2.25 s if its hardness is 1.5).
- Report: [task-reports/t1-38-gameplay-polish-part-1.md](../../task-reports/t1-38-gameplay-polish-part-1.md).
