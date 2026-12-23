# T1-63. Screen-space ambient occlusion (SSAO)

- **Status:** needs-owner (code, tests and docs done; the owner: look check of the setting and its strength, and GPU ms per mode on the laptop; report `task-reports/t1-63-ssao.md`)
- **Depends on:** — (works with today's far view; better after T1-59)
- **Owner:** agent (cloud autopilot); look and GPU cost on the laptop → `needs-owner`

## Goal

Simplified far geometry does not look flat and blends with the detailed near world: creases, valleys and the feet of walls get soft shadow.

Owner request (2026-12-07), from the [Voxy review](../../docs/research/voxy-review-2026-12-07.md): SSAO (its `SSAO` and `ssao.comp`, modes auto / basic / better / best). Ideas only, never code.

## Design

- **Pass.** A compute pass after the opaque terrain and far passes, before fog and translucents. It reads depth and reconstructs normals from depth, or uses a normal target if the render graph has one.
  - **Samples:** a hemisphere kernel with per-pixel rotation.
  - **Blur:** a bilateral blur that respects depth edges.
  - **Size:** half resolution on the lower modes.
- **Applies to:** the far view and the near terrain, so both look alike. Near terrain already has vertex AO (T1-36), so the near SSAO strength is lower to avoid double darkening; the ADR-0021 / T1-56 audit decides the defaults.
- **Setting "Ambient occlusion (screen space)":**
  - modes: off, low, medium, high;
  - Weak PC preset: off;
  - it is a visual-only switch, so it follows ADR-0021 decision 6 (T1-56);
  - English and Ukrainian strings.
- **Version 2 shader packs.** A pack that draws its own AO turns the built-in one off; the design says how a pack declares it (`when` from ADR-0021, or a pack flag).
- **Path C / no compute:** a fragment-shader variant, or off.

## Deliverables

- **Code:** the pass, the setting, pack interaction, F3 timing.
- **Tests:** golden images on software Vulkan for each mode (reference scene, T1-21); off is bit-identical to before.
- **Benchmarks:** GPU time per mode at 1080p (laptop → `needs-owner`). Cost labels in the settings stay judgments until T1-52 measures them.
- **Docs:** `render-graph.md`, `client-menu-and-updater.md` (setting), `performance-budgets.md`.
- **Report:** `task-reports/t1-63-ssao.md`.
