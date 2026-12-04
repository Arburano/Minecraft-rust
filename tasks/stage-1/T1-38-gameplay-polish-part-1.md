# T1-38. Gameplay polish, part 1

- **Status:** in-progress (cloud autopilot)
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
5. **Biome tints:** needs biome data on the client (per column, from the generator or the stream) and a tint in the mesh or shader. Larger; likely its own task (part 2). Write the design first.
