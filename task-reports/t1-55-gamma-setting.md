# T1-55. Gamma setting (report)

## What was done

- `render::gamma::GammaPass`: `out = in^(1/gamma)` on display values (sRGB targets are encoded and decoded around the curve).
- The client renders the world into an off-screen image only while gamma differs from 100 %; the UI is drawn after the pass.
- Setting `gamma` (en, uk, search), on the Graphics page.
- Tests (cloud VM, lavapipe): a GPU test of the curve on linear and sRGB formats, a settings test (neutral default, file round trip, old files); `render` lib, `client` lib and bin pass; clippy `-D warnings` clean.

## What went wrong

None.

## Issues encountered

- The window's wiring (off-screen image, resize, shader packs) has no test and the game was not run.
- The pass's GPU cost is not measured; "low" is a judgment.
