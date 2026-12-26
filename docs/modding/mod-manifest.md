# Mod manifest (`mod.toml`)

```toml
[mod]
id = "copper_pipes"          # [a-z0-9_], unique; namespace of all the mod's IDs
version = "0.3.1"            # semver
api = "^0.1"                 # engine:api version (WIT package)
side = "both"                # server | client | both
authors = ["Hi"]
provides = ["movement"]      # gameplay slots this mod fills (ADR-0013): "movement", "worldgen:<dimension>"
description = "Copper pipes for fluids"
license = "MIT"

[dependencies]
core = "^0.1"
fluids = { version = "^0.5", optional = true }

[requires]
capabilities = ["zones"]     # engine capabilities the mod needs (ADR-0018); default none

[permissions]                # no entry — no access
filesystem = "mod_data"      # only the mod's own data folder
network = false              # client mods: forbidden by default
commands = true              # may add chat commands

[budget]
tick_ms = 0.5                # expected time per tick per region (soft); hard = 4× or the server limit
memory_mb = 32               # linear memory limit

[wasm]                       # if there is code
server = "build/server.wasm"
client = "build/client.wasm"

[[component]]                # mod components with replication (only side = both)
name = "copper_pipes:flow"
replicate = true
schema = "u16"               # schema description for the handshake hash
```

## Code, permissions and budget (T3-02)

| Key | Default | Rule |
| --- | --- | --- |
| `[mod] api` | none | required with `[wasm]`; must accept the engine's `engine:api` (0.2.0) or the previous one (0.1.1) |
| `[mod] side` | `both` | `server`, `client`, `both` |
| `[wasm] server`, `client` | none | a relative `.wasm` path inside the mod folder |
| `[permissions] filesystem` | none | only `"mod_data"` |
| `[permissions] commands` | `false` | chat commands (`engine:api/commands`) |
| `[permissions] network` | `false` | refused for `side = "client"`; client code of a `both` mod never gets it |
| `[budget] tick_ms` | 0.5 | more than 0, at most 1000; soft limit per tick per region, hard limit 4× this, capped by the server (50 ms) |
| `[budget] memory_mb` | 32 | 1 to 4096; a server refuses more than its own limit (256) |
| `[[component]]` | none | `name` is `<mod id>:<name>`, unique; `replicate = true` needs `side = "both"` and a `schema`; at most 64 |

`world::manifest` parses and checks these while the build's mod set is resolved, so a bad manifest fails before any code is compiled. An unknown table, or an unknown key in `[wasm]`, `[permissions]`, `[budget]` or `[[component]]`, is an error. A component the guest registers with `replicate = true` must be declared in `[[component]]`; a local one need not be.

The permissions can be declared, but the host does not implement `wasi:filesystem` or sockets yet: a component importing them is refused either way, and the message says which of the two it is.

## Validation rules (`modhost` at load time, `engine-cli` at build time)

- `id` does not coincide with another mod; all IDs in a datapack have the prefix `id:` (except explicit overrides with `override = true`, only for dependencies).
- `api` is compatible with the engine: the current version (0.2.0) or the previous major (0.1.1).
- The dependency graph has no cycles; load order is topological, ties are broken by `id`. Implemented for datapacks by `world::modset` (T1-24): a build's mods and their dependencies are resolved from the mods folder; requirements are `^a.b.c` (default), `=a.b.c` or `*`; `optional = true` dependencies are checked only when the build has that mod ([builds.md](builds.md)).
- `[requires] capabilities` lists only known names: `dimensions`, `moving_grids`, `space`, `zones`, `instances`, `progression`; an unknown name is a load error naming the mod (`world::modset`, T4-01). The build's capability set is the union over its mods; a binary compiled without one of them (a cargo feature off) refuses the build with "build X needs capability Y (required by mod Z); this server binary was built without it" ([builds.md](builds.md), "Engine capabilities").
- A WASM component imports only the interfaces allowed by `[permissions]`; otherwise — a linking error with an explanation.
- `side = client` cannot have `[wasm].server`, and vice versa.
