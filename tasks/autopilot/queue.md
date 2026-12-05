# Autopilot queue

Rules: [README.md](README.md). Take the first `todo` row whose dependencies are `done`. Change only the row of your own task.

| Id | Task | Depends on | Status | Session | Updated (UTC) | Next step |
| --- | --- | --- | --- | --- | --- | --- |
| T1-35 | **Light edits ≤ 100 µs p95.** The window's torch edit costs 108–168 µs p50 on the VM (T1-34). Pack only the touched cells lazily, or keep the window's sections as the source and pack on read. Measure with the `light` bench `world_light`, both modes. | — | done | https://claude.ai/code/session_01LdVRbxcFLMqajMLS8sDQ9C | 2026-12-04 20:11 | task-reports/t1-35-light-edits-under-100-us.md |
| T1-36 | **Smooth light and ambient occlusion in the mesher.** Per-vertex light averaged over the 4 cells around each corner, plus vertex AO as in classic voxel games. Same result for the greedy mesh (quads merge only with equal corners). Option in the settings; test, plus a benchmark of `fast_mesh` before and after. | — | needs-owner | https://claude.ai/code/session_01LdVRbxcFLMqajMLS8sDQ9C | 2026-12-04 20:19 | Decision needed: `meshing-and-rendering.md` ("Quad format") says smooth light and AO are *not* put into the quad, because greedy merging would break on every light change; light is read per fragment from the 3D light atlas. Options: (a) as the task says, per-vertex light + AO in the quad (spec change, fewer merges, new quad bits); (b) smooth light in the fragment shader by blending the 4 cells around each fragment from the atlas, AO from occupancy (the atlas texel has no spare bit: R16 texels or a second occupancy volume). (b) keeps the mesh and `fast_mesh` unchanged. Which one? Either needs a laptop look check. |
| T1-37 | **Longest main-thread job submission ≈ 5 ms** (`load_rate 16 3`, T1-34). Find which job it is (Tracy zones or timing per job kind), then fix it or split it, so no single submission exceeds 1 ms. | — | needs-owner | https://claude.ai/code/session_01LdVRbxcFLMqajMLS8sDQ9C | 2026-12-04 20:26 | Code done (light-job map built on the worker; submission total 130 → 40 ms on the VM). Laptop check: run `load_rate 16 3` and read "longest single job by kind"; the VM still shows 1.5–3 ms spikes on microsecond calls (scheduling, 4 vCPU). Report: task-reports/t1-37-main-thread-job-submission.md |
| T1-38 | **Gameplay polish, part 1.** First check what exists. Then add the missing pieces: block highlight (outline of the targeted block), hold to dig (with break time and cracks once hardness exists; otherwise repeat with a delay), biome tints for grass and leaves. | — | needs-owner | https://claude.ai/code/session_01LdVRbvH38GrKxrmAa86gbo | 2026-12-04 22:31 | Laptop look check: outline (1 px lines) readable, cracks without z-fighting, hold-to-dig timing (dirt 0.75 s, stone 2.25 s; formula = open question 24). Biome tints moved to T1-46. Report: task-reports/t1-38-gameplay-polish-part-1.md |
| T1-39 | **LOD drawn over by ready terrain behind it.** A column that is not ready, but whose LOD is nearer than ready terrain behind it, is drawn over by that terrain. The terrain pass does not test the LOD's depth (T1-32 follow-up). Fix it with a depth test or an ordering, and add a test. | — | needs-owner | https://claude.ai/code/session_01LdVRbvH38GrKxrmAa86gbo | 2026-12-04 22:36 | Laptop look check: with the far view on, a not-ready column’s LOD is no longer drawn over by ready terrain behind it; no LOD through terrain at ready-mask borders; frame cost of the depth hand-over pass. Report: task-reports/t1-39-lod-depth-under-terrain.md |
| T1-40 | **Menu localization.** String tables in the `core` mod data, an English and a Ukrainian table, and a language choice in the settings. Check `docs/open-questions.md` first. | — | needs-owner | https://claude.ai/code/session_01LdVRbyjskbGH1nXdpZBU8W | 2026-12-05 00:29 | Laptop look check in Ukrainian: Settings → World and textures → Language → uk → Back; long texts in the 180 px tab column and the pause buttons (or `MENU_PREVIEW_LANG=uk MENU_PREVIEW_DIR=… cargo test -p client --bin client menu_preview -- --ignored`). Report: task-reports/t1-40-menu-localization.md |
| T1-41 | **T1-22 part 2b: translucent pass, setup hooks, GPU timestamps** (see the T1-22 task file). Cloud part only; the GPU check becomes `needs-owner`. | — | in-progress | https://claude.ai/code/session_01LdVRbywQHb3HQ3n7vyQuWr | 2026-12-05 02:31 | Steps 1–2 done; step 3 CPU side done (translucent ranges uploaded after the opaque ones, `TerrainRenderer::translucent_draws()` back to front). Next (step 3 rest, see "Part 2b plan" in tasks/stage-1/T1-22-render-graph-hook-v2.md): a blended terrain pipeline (`create_pipeline_with`, alpha blending, depth write off, depth test on; the fragment shader outputs the texture alpha for water) and `render_translucent(pass)` drawing `translucent_draws` after the opaque pass in the client frame and the Default graph; then the client calls `split_translucent(|b| registry.props(b).render_layer == RenderLayer::Translucent)` in `loading.rs` (mesh job) and `edit.rs`. Task file / tasks/README.md row for T1-41 not created yet. |
| T1-42 | **Faster world-map `get_block` / `set_block`** (2.8× / 2.4× the section access; target 2×). Add a per-caller column cache or a batch API. Benchmark before and after. | — | todo | | | |
| T1-43 | **Edits in the far LOD.** A server-side LOD pyramid of the real world. Edited columns update their tiles, so buildings and edits show in the LOD (`lod.md`, voxel rings). Write the design in `lod.md` first. If it needs an ADR, write it as "Proposed" and mark the task `needs-owner`. | — | todo | | | |
| T1-44 | **Block textures in the LOD shader** instead of one color per sample: the texture array in the far pass, with a mip chosen by distance. Cloud part only; the look check becomes `needs-owner`. | T1-39 | todo | | | |
| T1-45 | **RGB block light.** Proposal only: an ADR ("Proposed") with the memory cost per section, the BFS cost per channel, and the mesh vertex format. Implementation waits for the owner. | T1-36 | todo | | | |
| T1-46 | **Biome tints for grass and leaves** (T1-38 follow-up). Design in the T1-38 task file: per-column biome index in the column and stream, a 2D tint atlas read in the shader, untinted textures in the array. | — | todo | | | |

## Waiting for the owner (not for sessions)

Laptop checks and decisions from earlier tasks:

- **Laptop checks:**
  - T1-33: vsync 60 FPS, LOD trees, Alt zoom;
  - T1-32: GPU choice;
  - T1-34: light and loading numbers on bare metal;
  - T1-19, T1-21, T1-23, T1-26: laptop look and frame checks;
  - T1-28: the far LOD at 256.
- **Stage 1 exit decision:** T1-15 / T1-20.
- **Stage 2 checks:** T2-02, T2-03, T2-06 and T2-08; the stage 2 exit (T2-09) on the owner's machine.
- **Start of stage 3:** the mod hook ≤ 1 µs task comes first.

## Notes for the owner

(Sessions add lines here: merge conflicts, questions, follow-ups found.)

- T1-46 added by the T1-38 session (session_01LdVRbvH38GrKxrmAa86gbo): biome tints split out of T1-38; they need a column format and protocol change.
