# T4-04: Grid assembly, disassembly, splitting (engine part)

## What was done

- `sim::grids::assembly`: flood fill from a seed with a glue rule and block limit, the 24 orientations, disassembly cells, split detection (early exit, checked against full components) and splitting with velocities.
- `server::game::World`: `assemble_grid`, `disassemble_grid`, `set_grid_block`, `remove_grid`, `grid`; block changes made outside the tick reach every player that has the column.
- Fragile blocks: `GridWorld` reads the solved contacts and reports hard hits (`GridImpact`); the server removes the block and splits the grid.
- Documents: `moving-structures.md`, "As implemented (T4-04)".
- Tests: six unit tests in `sim::grids::assembly`; a server test (round trip leaves the blocks identical, occupied target refused, split, players told); a landing test (a fragile block breaks on a 12-block fall, not at rest; stone does not). `cargo test --release -p sim --features moving_grids -p server`: 148 passed; clippy with `-D warnings` clean. Cloud VM.

## What went wrong

None.

## Issues encountered

- **The WIT part (`engine:api/grids`) and its acceptance check (a test mod lifts and turns a grid) wait for the stage 3 mod host (T3-04).**
- Not measured: the time of a flood fill or split at 32,768 blocks, and the cost of the contact scan (it runs only when the build has a fragile block).
- No GridCreated or GridRemoved messages yet: grids are not replicated until T4-05, so clients only see the blocks leave and return.
- The impact energy rule (½·m·v² shared between contact points, 2 m/s threshold) is a first choice and needs tuning by feel.
