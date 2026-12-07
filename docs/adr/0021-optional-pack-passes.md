# 0021. Optional shader-pack passes behind engine settings

Status: Accepted (owner, 2026-12-07: option A, with two additions: every visual-only feature gets an off switch, and shader packs change only the picture; decisions 6 and 7).

## Context

- The Advanced graphics page (T1-48) has "Shadows" and "Anti-aliasing". Today they only affect the engine's built-in look. With a version 2 shader pack, the only way to drop the pack's shadow cost is to turn the pack off. The "Weak PC" preset does exactly that.
- Shadows can be turned off by the engine alone, without changing the pack contract (design in `render-graph.md`, "Shadows and anti-aliasing switches (T1-53, design)"):
  - skip the `shadow` stage and the caster culling;
  - keep `shadowtex0` cleared to "no occluder", so `pack_shadow` returns 1 and a pack that samples the map directly sees light everywhere.
- Anti-aliasing cannot be turned off that way:
  - the engine can stop the jitter, but the TAA pass is the pack's own `composite` pass;
  - the engine does not know which pass it is, so it cannot skip it;
  - a pass skipped blindly could leave its targets holding the last frame (a smear) or undefined data.

## Decision

1. **A pass may name an engine setting it depends on:** `when = "<setting>"` in `[[pass]]`. With the setting off, the engine does not run that pass. The settings are a fixed engine list that grows only through this ADR's successors:
   - `shadows`;
   - `anti_aliasing`;
   - `blur` (motion blur, depth of field, bloom);
   - `light_rays` (volumetric light, god rays);
   - `dynamic_light`.
2. **Validation at load keeps a skipped pass harmless.** A pass with `when` must write only targets it also reads (an in-place pass such as TAA, a blur or a sharpen). Then skipping it leaves the previous pass's result, and the graph stays valid either way. Otherwise the pack is refused with a message naming the pass.
3. **Packs can read the settings.** `pack_frame` gains `settings: u32`, one bit per setting in the order of decision 1, so a pack can also change its own code paths. For example, a lighting pass can stop sampling `shadowtex0`.
4. **The change is additive within hook version 2.** Old packs without `when` behave as today, except that their shadow stage is skipped when shadows are off. Jitter is already a pack choice (`jitter = true`), and with anti-aliasing off the engine sends a zero jitter.
5. **"Weak PC"** keeps the pack and turns every setting of decision 1 off, instead of dropping the pack.
6. **Every visual-only feature can be turned off** (owner, 2026-12-07). A feature that changes how the game looks but not how it plays has an off switch on the Advanced graphics page, with a cost label: shadows, blur, light rays, dynamic light, clouds, weather particles, animated textures, and so on. Light that *is* a mechanic (for example, a mob seen only by its glow) is a separate category: [open question 25](../open-questions.md).
7. **Shader packs change only the picture** (owner, 2026-12-07): light, shadows, light rays, colored light, color grading, effects. They never change mechanics. They have no access to world or gameplay state beyond the read-only frame inputs, and vertex displacement stays within `max_displacement`, so collisions, reach and visibility for gameplay do not depend on the pack.

## Alternatives

- **Turning off only the jitter:** the TAA pass still runs, so it still costs time. The image without jitter is stable but keeps TAA's ghosting. This is cheap, but it does not save the cost the owner asked about.
- **A fixed pass name (`taa.wgsl`):** this is a hidden convention and breaks for packs that name their files differently.
- **Leaving it to pack options:** every pack would need its own switch, and the engine's preset could not set them.

## Consequences

- One new optional manifest key, one new rule at validation, and one new `pack_frame` field: `packs.md` and `render-graph.md` change.
- `docs/examples/shaderpacks/sunlit-shadows` marks its TAA pass `when = "anti_aliasing"`, which gives a golden-image test for both switches.
