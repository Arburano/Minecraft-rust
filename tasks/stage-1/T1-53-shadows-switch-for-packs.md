# T1-53. Shadows and anti-aliasing switches for shader packs

- **Status:** needs-owner (design and ADR-0021 "Proposed", 2026-12-07, cloud autopilot)
- **Depends on:** — (follow-up of T1-48)
- **Owner:** agent (cloud autopilot) + owner decision

## Goal

"Shadows" and "Anti-aliasing" on the Advanced graphics page also apply to a version 2 shader pack. The Weak PC preset turns them off instead of dropping the pack.

## Design

[`render-graph.md`, "Shadows and anti-aliasing switches (T1-53, design)"](../../docs/architecture/render-graph.md). Shadows need no contract change. Anti-aliasing does: the engine cannot tell which pack pass is TAA. [ADR-0021](../../docs/adr/0021-optional-pack-passes.md) (Proposed) adds `when = "…"` to `[[pass]]`, valid only for in-place passes, and `pack_frame.settings`.

## Question for the owner

Accept ADR-0021 (`when` on passes plus `pack_frame.settings`), choose jitter-only for anti-aliasing (no contract change; the TAA pass still costs its time), or drop the anti-aliasing part?

## Plan after the decision

1. Shadows off: skip the shadow stage and `prepare_shadows`, clear `shadowtex0` to "no occluder"; Weak PC keeps the pack.
2. Anti-aliasing: zero jitter, plus skipping `when` passes if ADR-0021 is accepted (validation, `packs.md`, `sunlit-shadows` marks its TAA pass).
3. Golden images on software Vulkan for both switches; the cost labels stay judgments (T1-52 measures them).
4. Report in `task-reports/t1-53-shadows-switch-for-packs.md`.
