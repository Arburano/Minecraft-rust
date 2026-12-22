# T1-53. Shadows and anti-aliasing switches for shader packs

## What was done

- `render`: `PackSetting` / `PackSettings`; `when` on `[[pass]]` with validation (`graph/mod.rs`); `GraphRenderer::new_with`; shadows off draws no casters and clears `shadowtex0` once; anti-aliasing off sends zero jitter and drops the marked passes; `pack_frame.settings`.
- `client`: settings `shadows`, `anti_aliasing`, `blur`, `light_rays` (apply at once), four entries on the Advanced graphics page with cost labels, en and uk strings; Weak PC turns them off and keeps the pack.
- `sunlit-shadows`: the TAA pass is in place on `colortex0` and marked `when = "anti_aliasing"`; tone mapping reads `colortex0`. Its old golden images are unchanged.
- Docs: `render-graph.md`, `packs.md`, the task file.
- Tests (cloud VM, lavapipe Mesa 25.2.8): a validation test, a test of both switches with two new golden images, the Weak PC settings test. `cargo test --release -p render` passes; `cargo test -p client --lib --bin client` passes (79 tests, 1 ignored); clippy with `-D warnings` is clean.
- No frame times were measured. The cost labels (Shadows high, Anti-aliasing low, Blur and Light rays medium) are judgments.

## What went wrong

- The first version of the design (and ADR-0021's consequence "sunlit-shadows marks its TAA pass") did not work as the pack was written: its TAA pass wrote only the history target, which tone mapping read, so skipping it would show a stale image. The pack was restructured so the pass is in place.

## Issues encountered

- The full `client` test suite did not finish inside the session's time limit (compile time on the VM, release and dev alike); the `client` integration tests are left to CI.
- **Added rule, for the owner to check:** ADR-0021 asks that a skipped pass be harmless and names "writes only targets it reads". That is not enough for a history target read by another pass, so such a pack is also refused. `when` is limited to `deferred` and `composite` passes (the `final` pass writes no targets and would pass the in-place rule, but skipping it would change the output).
- "Blur effects" and "Light rays" change nothing with the packs in the repository: none has such a pass.
- "Dynamic light" has no switch yet (T1-54 adds it, and Weak PC should turn it off there).
- `docs/open-questions.md`: nothing changed.
- Owner check on the laptop: with `sunlit-shadows` active, toggle Shadows and Anti-aliasing on the Advanced graphics page, then the Weak PC preset (the pack stays).
