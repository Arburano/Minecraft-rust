# 0021. Optional shader-pack passes behind engine settings

Status: Proposed (T1-53, 2026-12-07; waits for the owner).

## Context

- The Advanced graphics page (T1-48) has "Shadows" and "Anti-aliasing". Today they only affect the engine's built-in look. With a version 2 shader pack, the only way to drop the pack's shadow cost is to turn the pack off. The "Weak PC" preset does exactly that.
- Shadows can be turned off by the engine alone, without changing the pack contract (design in `render-graph.md`, "Shadows and anti-aliasing switches (T1-53, design)"):
  - skip the `shadow` stage and the caster culling;
  - keep `shadowtex0` cleared to "no occluder", so `pack_shadow` returns 1 and a pack that samples the map directly sees light everywhere.
- Anti-aliasing cannot be turned off that way:
  - the engine can stop the jitter, but the TAA pass is the pack's own `composite` pass;
  - the engine does not know which pass it is, so it cannot skip it;
  - a pass skipped blindly could leave its targets holding the last frame (a smear) or undefined data.

## Decision (proposed)

1. **A pass may name an engine setting it depends on:** `when = "anti_aliasing"` (or `"shadows"`) in `[[pass]]`. With the setting off, the engine does not run that pass.
2. **Validation at load keeps a skipped pass harmless.** A pass with `when` must write only targets it also reads (an in-place pass such as TAA, a blur or a sharpen). Then skipping it leaves the previous pass's result, and the graph stays valid either way. Otherwise the pack is refused with a message naming the pass.
3. **Packs can read the settings.** `pack_frame` gains `settings: vec4<u32>` (x: shadows, y: anti-aliasing), so a pack can also change its own code paths. For example, a lighting pass can stop sampling `shadowtex0`.
4. **The change is additive within hook version 2.** Old packs without `when` behave as today, except that their shadow stage is skipped when shadows are off. Jitter is already a pack choice (`jitter = true`), and with anti-aliasing off the engine sends a zero jitter.
5. **"Weak PC"** keeps the pack and turns both settings off, instead of dropping the pack.

## Alternatives

- **Turning off only the jitter:** the TAA pass still runs, so it still costs time. The image without jitter is stable but keeps TAA's ghosting. This is cheap, but it does not save the cost the owner asked about.
- **A fixed pass name (`taa.wgsl`):** this is a hidden convention and breaks for packs that name their files differently.
- **Leaving it to pack options:** every pack would need its own switch, and the engine's preset could not set them.

## Consequences

- One new optional manifest key, one new rule at validation, and one new `pack_frame` field: `packs.md` and `render-graph.md` change.
- `docs/examples/shaderpacks/sunlit-shadows` marks its TAA pass `when = "anti_aliasing"`, which gives a golden-image test for both switches.
