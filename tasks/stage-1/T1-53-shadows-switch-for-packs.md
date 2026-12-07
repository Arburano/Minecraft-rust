# T1-53. Shadows and anti-aliasing switches for shader packs

- **Status:** todo (ADR-0021 accepted by the owner 2026-12-07, option A)
- **Depends on:** — (follow-up of T1-48)
- **Owner:** agent (cloud autopilot) + owner decision

## Goal

"Shadows" and "Anti-aliasing" on the Advanced graphics page also apply to a version 2 shader pack. The Weak PC preset turns them off instead of dropping the pack.

## Design

[`render-graph.md`, "Shadows and anti-aliasing switches (T1-53, design)"](../../docs/architecture/render-graph.md). Shadows need no contract change. Anti-aliasing does: the engine cannot tell which pack pass is TAA. [ADR-0021](../../docs/adr/0021-optional-pack-passes.md) (Proposed) adds `when = "…"` to `[[pass]]`, valid only for in-place passes, and `pack_frame.settings`.

## Owner decision (2026-12-07)

Option A: ADR-0021 accepted, with every setting of its decision 1 (`shadows`, `anti_aliasing`, `blur`, `light_rays`, `dynamic_light`) and the rule that shader packs change only the picture. The dynamic-light page is T1-54, gamma is T1-55, and the audit of the other visual-only features is T1-56.

## Plan after the decision

1. Shadows off: skip the shadow stage and `prepare_shadows`, clear `shadowtex0` to "no occluder"; Weak PC keeps the pack.
2. `when` on passes for every ADR-0021 setting (validation: in-place passes only), `pack_frame.settings` bits, zero jitter with anti-aliasing off; "Shadows", "Anti-aliasing", "Blur" and "Light rays" on the Advanced graphics page (en, uk); `packs.md`; `sunlit-shadows` marks its TAA pass.
3. Golden images on software Vulkan for both switches; the cost labels stay judgments (T1-52 measures them).
4. Report in `task-reports/t1-53-shadows-switch-for-packs.md`.
