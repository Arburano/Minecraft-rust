# T1-57 report: shader composition must not depend on the checkout's line endings

## What was done

**The problem.** On Windows the shader pack `sunlit-shadows` refused to load:

```text
gbuffer_opaque/gbuffer.wgsl: error: invalid field accessor 'more'
```

The pack was fine — the engine's own terrain shader was broken.

**Why.** The engine composes the terrain shader by replacing text in its own
sources: `crates/render/src/terrain/hooks.rs` takes the contents of
`crates/render/src/terrain/terrain-common.wgsl` (read at compile time with
`include_str!`) and rewrites two places. The version 2 pack uniform has more
options than the version 1 one, so the struct is extended:

```rust
"struct PackParams {\n    options: array<vec4<f32>, 2>,\n    time: vec4<f32>,\n}"
    → "struct PackParams {\n    options: array<vec4<f32>, 2>,\n    time: vec4<f32>,\n    more: array<vec4<f32>, 6>,\n}"
```

and the option accessor is taught to read the new field:

```rust
"    return pack_params.options[i / 4u][i % 4u];"
    → "    if (i < 8u) { … } … return pack_params.more[j / 4u][j % 4u];"
```

Both patterns span several lines and contain `\n`. Git checks the repository
out with the line endings of the platform: with `core.autocrlf=true` (the
default of the Git for Windows installer) the `.wgsl` file arrives in the
worktree with CRLF, and every multi-line pattern misses. `String::replace`
does not report a miss, so the composition silently produced a shader with the
**version 1** uniform layout and the **version 2** accessor. The second
replacement is a single line, so it still matched — which is why the shader
looked plausible and failed at the end, in naga: the accessor reads
`pack_params.more`, and the struct has no such field.

The single-line replacement in the same function is exactly what makes this
confusing to debug: part of the composition happened, part did not.

**The fix** (two parts, because the repository must not depend on the Git
configuration of every machine that clones it):

1. `.gitattributes` (new, repository root): `* text=auto eol=lf` — the text
   files are stored and checked out with LF on every platform; `*.bat` and
   `*.cmd` keep CRLF. `git ls-files --eol` now reports
   `attr/text=auto eol=lf` for the `.wgsl` and `.rs` files.
2. `crates/render/src/terrain/hooks.rs`: the composition normalizes the line
   endings of its source before the multi-line replacements (`lf()` in
   `v2_common`), so the result is the same whatever the checkout looks like.

The engine's own sources are not the only possible CRLF source, but they are
the one that broke: the pack files of the player are only concatenated into
the shader, and naga accepts either line ending.

**Files touched:**

- `.gitattributes` (new).
- `crates/render/src/terrain/hooks.rs`: `lf()`, `v2_common()`,
  `compose_geometry_v2_from()` and the test `a_crlf_source_composes_the_same_shader`.
- `tasks/stage-1/T1-57-crlf-shader-composition.md` (new), `tasks/README.md` (row).

**Tests.** The new test composes the version 2 geometry shader from a source
whose line endings are CRLF and validates it with naga:

```rust
let crlf = include_str!("terrain-common.wgsl").replace('\n', "\r\n");
let src = compose_geometry_v2_from(p, pack, &["colortex1"], &crlf);
validate(&src).unwrap_or_else(|e| panic!("{p:?}: {e}"));
```

The pack of the test reads `pack_option(20u)` — an option above the version 1
limit of 8 — so without the fix the shader fails exactly as in the game
(`invalid field accessor 'more'`). The test runs on Linux in CI as well,
where the checkout has LF endings: the CRLF source is built in the test
itself, so the test covers the case on every platform.

**Verification** (own machine, Windows, release profile):

- `cargo fmt --all -- --check` — clean.
- `RUSTFLAGS="-D warnings" cargo clippy --release -p render --all-targets` — clean.
- `cargo test --release -p render --lib hooks` — 5 passed, 0 failed (the new
  test among them).
- The test was checked against the bug: with the normalization removed it
  fails with the same message as the game:

  ```text
  Pulling: error: invalid field accessor `more`
      ┌─ wgsl:148:24
  148 │     return pack_params.more[j / 4u][j % 4u];
      │                        ^^^^ invalid accessor
  ```

- In the game: the pack `sunlit-shadows` loads without an error and the
  world is drawn with it (the client's start-up output has no pack note,
  and the picture is the pack's). Before the fix the same start-up printed
  `gbuffer_opaque/gbuffer.wgsl: error: invalid field accessor 'more'`.


## What went wrong

- **The first fix was on the wrong level.** The problem was found while
  running the game on the owner's laptop, and it was "fixed" locally: the 18
  `.wgsl` files of the worktree were converted to LF and `core.autocrlf` was
  set to `false`. The game then worked — and the repository was still broken
  for every other Windows checkout. The local change hid the real problem
  instead of fixing it.
- **The upstream moved the target.** While the fix was being written, the
  repository changed: the biome tints (T1-46) added a `@location(3) tint` to
  the vertex output, so the second replacement pattern moved from
  `@location(2) layer` to `@location(3) tint` and the pack varyings from
  `@location(3..6)` to `@location(4..7)`. The branch had to be rebased onto
  the new `main` and the conflict resolved by hand, keeping the upstream
  pattern and the new normalization.
- **A Git stat-cache oddity.** After converting the line endings, 18 files
  showed as modified although `git hash-object` matched the blob of the index
  and `git diff` was empty; `git update-index --refresh` reported "needs
  update". `git add` on those files cleared it (the index was unchanged).
- **The task number was taken.** The task was filed as T1-50; the upstream
  used T1-50 for the graphics follow-ups in the meantime, so the task is
  T1-57.

## Issues encountered

- **The owner's own textures were not loading**, which looked like a second
  bug of the same build. The cause was in the settings file, not in the code:
  `own_assets.folder` pointed to `D:\Games\Prism Launcher`, while the
  installation is at `D:\Games\Minecraft\Prism Launcher` (Prism Launcher
  layout, `libraries/com/mojang/minecraft/<version>/minecraft-<version>-client.jar`).
  The path in `%APPDATA%\voxel-engine\settings.toml` was corrected; the
  client jar of 1.21.5 holds all 1105 block textures the engine asks for.
  The engine also finds an installation on its own when `folder` is not set:
  `assets::local_install::default_dirs()` looks at `%APPDATA%/.minecraft`,
  `%APPDATA%/PrismLauncher`, `D:\Games\Prism Launcher`, `C:\Games\Prism
  Launcher`, `E:\Games\Prism Launcher`, and at `ASSETS_LOCAL_INSTALL` when it
  is set. The usual places do not include `D:\Games\Minecraft\Prism
  Launcher`, so the path stays in the settings file of the player.
- **The `DEFERRED` manifest of the tests** in `crates/render/src/graph/mod.rs`
  is a raw string inside a `.rs` file, and those tests also replace
  multi-line patterns. A CRLF checkout of the `.rs` file breaks them in the
  same way. `.gitattributes` fixes the checkout, so the tests are fine as
  they are; the tests were not made independent of the line endings.
- **No numbers to report.** The change touches the shader composition only:
  no benchmark was run, and none is required — the shader is compiled once at
  the start of a session.
