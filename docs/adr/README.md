# Architecture Decision Records

Every architectural decision that is costly to change is recorded here. ADRs are not edited after acceptance: a new decision is a new ADR with the status "Supersedes ADR-NNNN", and the old one gets the status "Superseded".

An ADR is needed when:

- a new link between crates goes against the dependency direction;
- a change of on-disk or network format, or a breaking WIT change;
- `unsafe`, a new heavy dependency, or a stack change;
- a decision that conflicts with the PRD or an existing ADR.

Template — [0000-template.md](0000-template.md).

| No. | Decision | Status |
| --- | --- | --- |
| [0001](0001-own-engine-not-port.md) | Own engine, not a port of Minecraft | Accepted |
| [0002](0002-bevy-ecs-only.md) | `bevy_ecs` without the rest of Bevy | Accepted |
| [0003](0003-wgpu-own-renderer.md) | Own renderer on wgpu with three paths | Accepted |
| [0004](0004-sections-16-palette.md) | 16³ sections with a palette | Accepted |
| [0005](0005-mesh-chunk-32-with-batches.md) | 32³ mesh chunk + 2×2×2 render batches | Accepted |
| [0006](0006-wasm-component-model-epoch.md) | WASM Component Model, epoch, host-side state | Accepted |
| [0007](0007-quic-own-protocol.md) | QUIC and own protocol | Accepted |
| [0008](0008-region-threading.md) | Regional multithreading | Accepted |
| [0009](0009-sharding-ownership-number.md) | Sharding with ownership number | Accepted |
| [0010](0010-in-game-launcher-and-updater.md) | In-game launcher menu + separate updater | Accepted |
| [0011](0011-client-light-server-lod.md) | Light on the client, LOD from the server | Accepted |
| [0012](0012-no-std-guest-allocator.md) | Isolated canonical-ABI allocator for the no_std guest | Accepted |
| [0013](0013-replaceable-movement-and-worldgen.md) | Replaceable movement and world generation (gameplay slots) | Accepted |
| [0014](0014-resource-and-shader-packs.md) | Resource, texture and shader packs | Accepted (decision 2 superseded by 0015) |
| [0015](0015-programmable-render-graph.md) | Programmable render graph for shader packs (hook version 2) | Accepted |
| [0016](0016-geometry-agnostic-meshing.md) | Geometry-agnostic meshing and render buckets | Accepted |
| [0017](0017-modular-base-game-and-builds.md) | Modular base game and builds | Accepted |
| [0018](0018-engine-capabilities-per-build.md) | Engine capabilities activated by builds | Accepted |
| [0019](0019-moving-block-structures.md) | Moving block structures: grids with rigid-body physics | Accepted |
| [0020](0020-persistent-light-window.md) | Persistent light window around edits | Accepted |
| [0021](0021-optional-pack-passes.md) | Optional shader-pack passes behind engine settings; visual-only features switchable; packs change only the picture | Accepted |
| [0022](0022-developer-launcher.md) | A developer launcher window (check, pull and build, play) until signed releases exist | Proposed |
| [0023](0023-voxel-lod-levels.md) | Voxel LOD levels 1–4 built by the server from real columns (3D far view) | Accepted |
| [0024](0024-enclosed-air-in-voxel-lod.md) | Enclosed air is filled in voxel LOD sections, by the server (caves nobody can see are not drawn) | Accepted |
| [0025](0025-rgb-block-light.md) | RGB block light | Proposed |
| [0026](0026-guest-allocator-in-the-sdk.md) | The canonical-ABI allocator export lives in the mod SDK | Proposed |
