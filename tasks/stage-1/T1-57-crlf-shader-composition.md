# T1-57. Shader composition must not depend on the checkout's line endings

- **Status:** done (2026-12-07, laptop; owner: the game runs with a shader pack on Windows)
- **Depends on:** —
- **Owner:** agent (laptop)

## Goal

Owner report (2026-12-07): on Windows the shader pack `sunlit-shadows` refuses to load with

```text
gbuffer_opaque/gbuffer.wgsl: error: invalid field accessor 'more'
```

The pack itself is fine; the engine's own terrain shader is broken. A checkout
with CRLF line endings (the default of `core.autocrlf=true`) makes the engine's
multi-line replacements miss, so the version 2 pack uniform keeps its version 1
layout while the option accessor still reads the version 2 field. Every
Windows checkout of the repository hits this, so it has to be fixed in the
repository, not in the local settings of one machine.

## Deliverables

- **`.gitattributes`:** the repository's text files are stored and checked out
  with LF on every platform (`* text=auto eol=lf`), batch files keep CRLF.
- **Line-ending-independent composition:** the terrain shader composition
  normalizes the line endings of its source before the multi-line
  replacements, so the result does not depend on the developer's Git
  configuration (`crates/render/src/terrain/hooks.rs`).
- **Test:** `a_crlf_source_composes_the_same_shader` composes the version 2
  geometry shader from a CRLF source and validates it with naga.
- **Report:** `task-reports/t1-57-crlf-shader-composition.md` explains why the
  repository needed the change.

## Out of scope / follow-up

- The pack files of the player (`shade.wgsl`, the passes of a render graph)
  are read from disk and only concatenated into the shader, which naga accepts
  with either line ending.
- The manifests of a render graph are TOML; the parser accepts CRLF.
- The `DEFERRED` manifest of the tests of `crates/render/src/graph/mod.rs` is
  a raw string in a `.rs` file: a CRLF checkout of the `.rs` file also breaks
  the multi-line replacements of those tests. `.gitattributes` fixes the
  checkout; the tests themselves were left as they are.
