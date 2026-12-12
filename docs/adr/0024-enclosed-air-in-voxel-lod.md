# 0024. Enclosed air is filled in voxel LOD sections

Status: Accepted (2026-12-12; written in T1-59 part 2, step 5a, as Proposed; the owner chose "the server fills" the same day)

## Context

- ADR-0023 defines a voxel LOD section by its mip rule: every voxel is air, or the state its children mostly hold. Nothing in it says which air is worth drawing.
- **Measured** (T1-59 step 5a, `lod` example `voxel_lod_mesh`, the owner's laptop, Ryzen 7 3750H, release, 4,096 columns of seed 7, one run each). The voxel rings of a far view of 256 chunks around 12 chunks of full data, meshed with the terrain's greedy mesher:

| | `classic` | `classic_plus` |
| --- | --- | --- |
| Sections as the mip rule gives them | 11.00 M vertices (168 MiB at 16 bytes) | 11.15 M (170 MiB) |
| Air not connected to the sky within its section column: filled | 2.84 M (43 MiB) | 1.97 M (30 MiB) |
| Everything under the surface: filled | 1.46 M (22 MiB) | 1.01 M (15 MiB) |

  The height tiles of the same view hold ≈ 2.5 M vertices. **87–91 % of the first row is the walls of caves**, which nobody can see from outside.
- The first estimate of the mesh size (`lod.md`, "Budget": ≈ 4 MB of meshes up to 64 chunks) was more than an order of magnitude low.

## Decision

1. **Air that cannot be reached from the sky is drawn as rock.** For every level and every section column (one level's 16 × 16 voxels over the world's height): air connected to the sky inside that column stays, every other air voxel is filled before the section is meshed. The sky is the column's top layer. No face is made between rock and filled air.
   - **What stays open:** everything under the open sky, and everything reached from it within the same section column, whichever way the path bends: the space under an overhang, an arch or a bridge, under a tree's crown, a cave mouth and the cave behind it, a pocket over a tunnel.
   - **What goes:** enclosed caves, and the parts of a cave system that lie outside the column of their mouth. Seen through a mouth, such a part ends at the column's border: a small see-through at far distance, to be looked for on the screenshot route.
   - **What it is filled with:** the opaque state of the column's lowest section that holds one (rock, as a rule). A column without an opaque block keeps its air.
2. **The server fills, before it encodes a section** (the owner's choice). One place; every player gets the same sections; fewer bytes on the wire; clients only mesh. The pyramid keeps the mips as ADR-0023 defines them, with that air; only the sections served are filled (`server::voxel_lod::publish`), and those saved on disk are the filled ones. A changed section brings every section of its column whose fill changed along: a cave opened by an edit loses its fill in each section it spans.
3. **Budget.** With the rule, the voxel rings of far view 256 hold about 2.8 M vertices (43 MiB) in `classic` and 2.0 M (30 MiB) in `classic_plus`; **target: ≤ 3 M vertices (48 MiB) at far view 256**, against ≈ 2.5 M for the height tiles. The frame time at far view 256 is measured in T1-59 step 5.

## Consequences

- A voxel LOD section shows what can be seen, not the whole world: a client can no longer tell an enclosed cave from rock.
- ADR-0023 decision 2 (the mip rule) is unchanged; this ADR adds which of its air is drawn. ADR-0023 decision 3 (light stays on the client, no BFS) is unchanged: this is one flood fill of one section column on the server, not lighting.
- A tunnel a player digs and closes again disappears from the far view; one with a way up to the sky stays.
- A roof wider than a section column (32 blocks at level 1, 256 at level 4) hides the space under it in the far view, as its air is not reached within any one column.
- Light emitters inside filled air are still sent; they light nothing.

## Alternatives considered

- **Draw everything, as the mip rule gives it:** 11 M vertices, 168 MiB, four times the height tiles at far view 256.
- **Fill everything under the surface (a height map):** the fewest vertices, but overhangs, arches, bridges and the space under trees vanish: the shapes ADR-0023 exists for.
- **Each client fills when it has a section column:** the server stays exactly as ADR-0023 says, but every client repeats the work, and needs the columns around one before it meshes it.
- **A flood fill over the whole level, across section columns:** exact for every cave and mouth, but a grid of 28 M voxels at level 1 for one ring, kept current as sections arrive and leave. More than the far view needs; a later step if the column borders show.
- **A sweep from the top layer down, one voxel layer at a time:** the first implementation; its test against the obvious flood fill showed that it misses a path which goes up again (a pocket over a tunnel). The flood is a worklist of layers now (`lod::enclosed`), and the test compares the two on random columns.

## References

ADR-0023; `docs/architecture/lod.md`, "Voxel LOD sections"; `lod::enclosed` and its bench `enclosed_air`; `crates/lod/examples/voxel_lod_mesh.rs`; task `tasks/stage-1/T1-59-voxel-lod-and-mips.md`.
