# T4-05. Riding grids and grid replication

## What was done

- **Replication (protocol 13):** grid records and removals as events, poses in the entity datagram; the client keeps the grids, glides between poses and draws them (T4-06 renderer). `/grids N` in chat on offline servers drops N 1,000-block test ships.
- **Riding (protocol 14):** `sim::grids::ride` boards a player that steps onto a near-level deck and moves it in grid coordinates with the normal player step; server and client run the same code, corrections carry the frame. Riders are replicated to others in the grid frame and saved on their grid.
- **Bandwidth:** one moving grid costs ≈ 21 B per tick (≈ 3.3 kbit/s); recorded in performance-budgets.

Tests (cloud VM): `cargo test --release -p server -p client -p sim -p netcode -p protocol --features sim/moving_grids`: 304 passed, 0 failed, before the pose-size test was added; clippy `-D warnings` clean for server, client, netcode, protocol. They cover: a rider standing, walking and jumping on a deck turning at 1 rad/s and moving at 30 m/s (pure physics); a player boarding a slab on the server, being lifted with it and walking off; an end-to-end client flying over a 1,000-block ship, landing on it and staying aboard with no further corrections.

Not done on real hardware: nothing was seen in a window, so the feel review and the look of riding are open. The full workspace tests and CI were not checked here.

## What went wrong

- Ships dropped on hilly ground roll over and cannot be boarded; the end-to-end test uses flat terrain.
- The first server riding test used a falling slab on a slope; it now uses a flat floor in the air.
- `/grids` first did not reach single-dimension servers (they run the world, not the node).

## Issues encountered

Left out of the deliverables, for follow-up tasks:

- No frame force from the grid's acceleration (needs the acceleration in the protocol for prediction, and a feel decision on its softening).
- Mobs and other entities do not attach; only players. No seats.
- Riders do not collide with the world or other grids, so a hull can carry a rider through terrain.
- The view does not turn with the ship.
- No per-grid edit messages or split/create events; a changed grid is sent whole, and records over 60 KiB are not sent.
- Saving and loading a rider has a unit test for the file only, not an end-to-end rejoin.
- Attaching uses "a block within 3 under the feet", not the specification's 10-tick rule.
