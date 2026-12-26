# Moving structures (grids)

Decision: [ADR-0019](../adr/0019-moving-block-structures.md) (accepted 2026-11-27). Capability: `moving_grids` ([ADR-0018](../adr/0018-engine-capabilities-per-build.md)). Background: [review of Create: Aeronautics and Sable](../research/moving-structures-review-2026-11-27.md). Status: implemented by T4-03: storage, block physics data, mass properties, colliders, forces, sleeping and limits in `sim::grids` (Rapier behind the `moving_grids` feature), and on the server the region tick, ownership and handoff, the partition and the grid store (`server::grids`). Assembly, disassembly, splitting and fragile blocks are implemented on the server (T4-04, engine part); the mod API is `engine:api/grids` (T3-04, [wasm-api.md](../modding/wasm-api.md#interfaces-added-in-02)); riding, replication and rendering are described below (T4-05, T4-06).

Goal: players build ships, aircraft, rockets and vehicles out of blocks; once assembled they fly, float, drive and crash with real physics, the machines on board keep working, and players walk on deck while they move.

## Data model

```text
Grid
  id: GridId (u64, unique per world)
  sections: sparse map SectionPos(local) -> world::Section     # same storage as the world
  pose: { position: DVec3 (world, f64), rotation: Quat (unit) }
  velocity: { linear: Vec3, angular: Vec3 }                      # m/s, rad/s
  mass: { total: f32, center: Vec3 (local), inertia: Mat3 (local, about center) }
  bounds: local AABB of all blocks
  state: Active | Sleeping | Frozen (over budget)
  attached: [EntityId]                                           # entities in the grid frame
```

- **Local coordinates:** block `(0,0,0)` of the grid is the assembly seed. The stored pose is that of the local origin (the corner of block `(0,0,0)`): a local point `p` is at `position + rotation × p`. The center of mass is a local point of the mass properties, which is how Rapier stores a body too, so the pose does not move when blocks change the center of mass (T4-03; the first draft stored the pose of the center of mass).
- **Units:** one block = 1 m; mass in arbitrary "kg"; 20 TPS tick.
- **No column writes:** while a grid exists, its blocks are not in any column. World queries (raycasts, explosions, mob pathfinding) check grids near the query explicitly through the grid index of the region.

## Block physics data

Each block file may set a `[physics]` table; tags set presets.

```toml
[physics]
mass = 1.0            # default from the collision shape volume × 1.0
inertia = [0.1667, 0.1667, 0.1667]   # multiplier per axis (uniform cube)
volume = 1.0          # displaced volume for buoyancy, m³
friction = 0.8
restitution = 0.0
fragile = false       # breaks when an impact exceeds `break_energy`
break_energy = 400.0
lift = 0.0            # floating force per block at pressure 1 (floating blocks)
```

- Defaults are derived from the block's collision shape, so most blocks need nothing. `fluid = true` marks a fluid grids float in (water); it needs `collision = "none"`.
- The engine reads `lift` only as data: a lifting block applies `lift × pressure(altitude)` upward. Richer lift rules (balloons that need heat, propellers that need rotation speed) are mods.
- Physics tags: `physics:light`, `physics:heavy`, `physics:slippery`, `physics:bouncy`, `physics:structural` (counts as connected for assembly).

## Physics step

Per region, inside the region tick (ADR-0008), only when the `moving_grids` capability is on and the region has grids:

1. Collect forces: gravity (dimension), drag (dimension `drag` × velocity², per grid), buoyancy (submerged block volume × fluid density × gravity, applied at the submerged centroid), lift blocks, and the batched mod forces of this tick (`apply-force`, `apply-torque`).
2. Terrain colliders: for each grid, the sections its swept bounds touch (current → predicted pose, plus 1 block) are inserted as static colliders if not cached; cache by `(section, version)`; dropped when no grid is near.
3. Step Rapier at 20 Hz with 3 substeps (CCD on for fast grids).
4. Write back poses and velocities; update attached entities (next section).
5. Contacts above the break energy break `fragile` blocks (queued as edits, applied in the region's edit phase); report impacts to mods as events.
6. Grids at rest sleep (Rapier islands); sleeping grids cost nothing.

As implemented in T4-03 part 1 (`sim::grids::GridWorld::step`): drag is `drag × pressure × blocks^(2/3) × |v|·v`, and angular drag uses the radius of gyration as the lever arm; buoyancy counts each block whose center is inside a fluid block (only for grids whose bounds touch a terrain section that holds fluid); lift acts at the lift-weighted centroid with the pressure at that height; mod forces are given in the grid frame. Rapier works in `f32` around the region origin, and poses are kept in `f64` world space. Over the time budget, the awake grid farthest from players is frozen each tick (a fixed body, still walkable); frozen grids wake nearest-first while a step takes under half the budget. Impact events and fragile blocks (step 5) come with T4-04.

### Colliders from blocks

- One compound collider per grid section: the solid mask (collision shapes that are full cubes) is merged into boxes greedily (same idea as greedy meshing); non-cube shapes (slabs, stairs) add their boxes.
- On an edit, only the touched section's compound is rebuilt (target ≤ 50 µs), and mass properties are updated by adding or removing that block's contribution.
- If a Rapier voxel shape type is available in the version we pin, it replaces the box merge (compare both with a benchmark).

## Entities on grids

- **Attaching:** an entity is attached to a grid when it stands on a grid block, is inside the grid's bounds and touching its blocks, or is seated (a mod's seat block). Detached when it has not touched the grid for 10 ticks.
- **In the grid frame:** an attached entity's position is local. Its movement runs the T1-12 sweep against the grid's blocks in local coordinates, plus a frame force from the grid's acceleration (so a sudden stop throws players forward, softened by a datapack factor for comfort). Collisions with the world are checked in world space after the transform.
- **Network:** attached entities are replicated relative to the grid (`EntityUpdate` gains a `frame: GridId` field); the client interpolates them in the grid frame, so a player on a turning ship does not jitter.
- **Prediction:** the local player predicts its own movement in the grid frame and the grid's pose by extrapolation; corrections reconcile in the grid frame (T2-03 machinery, with the frame as part of the state).
- **Saving:** a player who logs out on a ship is saved with its grid id and local position, and logs in there.

As implemented (T4-05 riding, protocol 14; `sim::grids::ride`), for players only:

- **Attaching:** a walking player whose step brings it onto a deck of a grid tilted less than about 20° boards it (the server decides and corrects the client). Detached when flying, or when the grid has no block within 3 blocks under its feet; it then keeps the deck's velocity. There are no seats, no bounds test beyond that, and mobs do not attach.
- **In the grid frame:** the rider's body is in grid coordinates and takes the normal player step against the grid's blocks. There is no frame force yet (a sudden stop throws nobody), and no collision with the world or other grids while aboard. The rider's intent yaw is relative to the grid; its view does not turn with the ship.
- **Network:** `Correction.frame` and `EntityUpdate.frame` name the grid; positions are then local. The client steps the local player against its copy of the grid and places it with the pose it draws.
- **Saving:** the player file keeps the grid id and local position; the player comes back onto the grid wherever it is.

## Network

| Data | How |
| --- | --- |
| grid blocks | like columns: a grid record (sections in the T1-02 format, zstd) when a player comes in range; ForgetGrid when it leaves |
| pose, velocity | one replicated object per grid in `EntityDatagram`, 20 Hz, interpolated; extrapolated at most one interval |
| block edits in a grid | T2-04 edits with a `GridId`; `BlockChanges` with a grid id |
| assembly, disassembly, split | reliable events: GridCreated (with its record), GridRemoved, GridSplit |

Budget: a 1,000-block grid record ≈ 2–6 KB compressed (like a column, measured later); pose updates ≈ 30 bytes per grid per tick when moving, nothing when sleeping.

As implemented (T4-05 replication, protocol 13): a player within its view distance of a grid's center of mass (horizontally) gets `ServerEvent::Grid` with the storage record (at most 60 KiB; a larger grid is not sent), again after its blocks change, and `GridRemoved` when the grid is gone or out of range. Poses of held grids ride in `EntityDatagram` (at most 16, nearest first; moving grids every tick, still ones once a second): position as three `f32` relative to the datagram origin and the rotation as four `i16`, about 21 bytes. The client glides between the last two poses (at most 100 ms). There are no per-grid edit messages or split events yet: a changed grid is sent whole again. Offline servers accept `/grids N` in chat, which drops N 1,000-block test ships above the player.

## Rendering

- Grid sections are meshed by the normal mesher in local space (ADR-0005), uploaded to their own batch, and drawn with a per-object model matrix (a render-graph feature, ADR-0015).
- Light: grid sections have their own block light; sky light is taken from the world column at the grid's position (an approximation; shadows from render-graph passes).
- Far grids are drawn as one LOD mesh (a later task).

As implemented (T4-06): `mesh::grid::mesh_sections` meshes a grid's sections in its own space; `render::grids::GridRenderer` draws them with its own small pipeline (instanced quads, the terrain's block textures, one model matrix per mesh chunk, camera-relative). Each grid has one block light, one sky light and its biome tints, given by the caller; light does not vary across a grid, translucent blocks are drawn solid (with the alpha test), there are no shadows, shader-pack hooks or frustum culling for grids, and the pipeline is not a render-graph pass yet. The client draws the grids the server replicates, in the built-in look only (a shader pack's render graph does not draw them yet); a grid's light is the world's at its center of mass.

## Regions and limits

- A grid belongs to the region that holds its center of mass. Its swept bounds plus 2 sections count as an occupied area in the partition (T2-06), so regions merge before a grid reaches another region's terrain.
- Handoff between regions moves the grid, its attached entities and its Rapier body in the Exchange phase.
- Limits per region from `data/grids/limits.toml` (merged over the build, like entity limits): `max_grids`, `max_blocks_per_grid` (start 32,768), `physics_ms_per_tick` (start 2.0). Over budget: the grids farthest from players are frozen (kept walkable), then woken when there is time.

As implemented (T4-03 part 2, `crates/server/src/grids.rs`):

- Each region holding grids has one `GridWorld` (its Rapier world, origin at the first grid it received) and steps it in its tick right after players move, against its own live columns. The terrain collider cache is keyed by `WorldMap::section_version`, which changes on every block change and on every column (re)insert.
- Between ticks, after the partition (the same step that moves test entities), each grid goes to the region whose territory covers the column of its center of mass. Outside every territory, or when that region is at `max_grids`, it is **dormant**: stored with its pose and velocity, not simulated. A handoff removes the grid from one Rapier world and inserts it into the other with its `f64` pose and velocity.
- Only a grid within the view distance of a player of its region is a partition member (its swept bounds, rounded out to columns, plus 2 columns). Dormant grids and grids far from every player occupy nothing, so a grid never keeps terrain loaded on its own.
- A grid whose swept bounds touch a column that is not live yet **waits**: held in place (a fixed body) until the terrain arrives, so it never falls through terrain that has not loaded.
- Native API on `server::game::World`: `insert_grid` (assembly is T4-04), `grid_info`, `grid_ids`, `apply_grid_force`, `apply_grid_torque`, `grid_ms`.

## Assembly and disassembly

- **Assembly** (requested by a mod from a seed block): flood fill over face-connected blocks that are not air or fluid, through blocks the mod accepts (its glue rules); stop at `max_blocks_per_grid` with an error. In one region transaction: create the grid, copy blocks, sections and block entities, replace them with air in the world, send GridCreated.
- **Disassembly:** snap the rotation to the nearest of the 24 axis-aligned orientations and the position to the block grid; if every target cell is air or replaceable, write the blocks (rotated) into the world and remove the grid; otherwise refuse with the reason.
- **Splitting:** after removing blocks, a connectivity check from the removed cells' neighbors; separate parts become grids with the parent's velocity at their centers.

As implemented (T4-04, `sim::grids::assembly` and `server::game::World`):

- `assemble_grid(seed, glue)`: the flood fill above; every block must be in a live column (outside the world's height counts as air). There are no block entities yet. No zone rules are applied: the caller decides who may assemble where. Nothing is sent about the grid itself (grid replication is T4-05); clients get the removed blocks as `BlockChanges`.
- `disassemble_grid(id)`: the rotation snaps to the nearest of the 24 orientations, the position so that the center of mass stays put and cells land on blocks. A target cell may hold air or a fluid. Anything else, or an unloaded cell, refuses the whole disassembly. Block states are placed as they are (there are no facing states).
- `set_grid_block(id, local, state)`: removing a block splits a grid that falls apart. A search from the removed block's neighbours stops as soon as they all reach each other (checked against the full component search in tests). The largest part keeps the id; the others become new grids in the same frame, each with the velocity its center had.
- Fragile blocks: after a step, every contact with an impulse at a closing speed of at least 2 m/s is checked; energy = ½ × reduced mass × speed², shared between the pair's contact points. A fragile grid block above its `break_energy` is removed (and may split the grid). Terrain blocks do not break, and no event goes to mods yet.

## Mod API (`engine:api/grids`, linked only with the capability)

- `assemble(seed: block-pos) -> result<grid-id>`, `disassemble(grid) -> result`
- `apply-force(grid, local-point, force)`, `apply-torque(grid, torque)` — batched per tick
- `grid-state(grid) -> { pose, velocity, mass, altitude, pressure, submerged }`
- `grid-blocks(grid)`: the same block access interface as the world, in local coordinates
- events: `grid-impact { grid, other, energy, point }`, `grid-split`, `grid-sleep`

Gameplay built on it (mods, not the engine): propellers and bearings (`contraptions`), balloons and burners, floating blocks with conditions, jet and rocket engines with fuel (`rocketry`), gyroscopes and autopilots, seats and controls.

## Tests (for the implementation tasks)

- Determinism: same forces → same poses on the same build (golden after N ticks; Rapier's `enhanced-determinism` feature).
- Mass properties against a reference sum (a reference implementation, rule 4).
- Assembly → disassembly round trip leaves the world identical.
- Walking on a rotating grid: the player stays on deck at 1 rad/s and 30 m/s without falling through or sliding (feel test, owner review).
- Collider rebuild and physics step benchmarks with the targets above.
