# T1-28 (part 1): far LOD to 256 chunks from height tiles

## What was done

On 2026-12-01 the owner asked for three things: wider mountains, more chunks, and LOD loading up to 256 chunks. Full data that far is impossible (about 260,000 columns), so far terrain comes from **height tiles**: surface height and top block on a coarse grid (`docs/architecture/lod.md`, "Far LOD from height tiles").

**Same session, separate commit:**

- `overworld_plus` mountains are wider: half the ridge frequency and a gentler ridge curve. 60 blocks below a peak they are 200–400 blocks wide instead of 40–130.
- Quality profile **Ultra (24 chunks)**: the most the toroidal light indirection allows. Buffers were measured with the new `capacity_probe` example: 4.1 M quads and 3,087 light bricks at 24 chunks, against 8 M and 8,192.

**LOD, end to end:**

- **`lod`:**
  - tile keys at 5 levels (4–64 blocks between samples, tiles of 128–2,048 blocks);
  - `ring_tiles`: rings doubling from the full-data distance, nearest first;
  - `LodTile::sample`;
  - `mesh_tile`: tops, walls, edge skirts, and a per-level drop so finer levels win overlaps.
- **`worldgen`:** `GenContext::top`, the topmost block as the terrain stage places it (sea, beach, biome top).
- **`protocol` v7:** `ClientEvent::LodRequest`, `LodTileXz`, `ChunkStream::Lod` / `LodPayload` (bounded zstd). The golden header is refreshed.
- **`server::lod::LodService`:**
  - generator sampling on 2 workers, with a cache shared by players;
  - range checks, 64 tiles in flight per connection, the lowest stream priority;
  - wired into `ConnContext` for every dimension.
- **`client`:**
  - `RemoteEvent::Lod` (states mapped to the client's IDs);
  - `far::FarView`: rings, requests, retries, a meshing budget, removals;
  - `Session::set_far_view` / `lod_updates`; tiles are cleared on travel;
  - `textures::top_colors`;
  - the "Far view" setting (off / 64 / 128 / 256, default 128) and the debug line;
  - the far pass before the terrain pass, and fog to the far view distance.
- **`render::far::LodRenderer`:** per-tile buffers, frustum culling, its own projection and depth, sRGB colors, fog.

**Tests:**

- `lod`:
  - spacing and origins;
  - the ring cover: a reference check over 16,000+ points from 12 to 256 chunks, no duplicates, under 400 tiles;
  - meshing counts and heights.
- `worldgen`: `top` matches the generated column's top in ≥ 90% of sampled spots; the others are under trees, and `top` is never above the column.
- `protocol`: a LOD tile round-trips; garbage, a bad level and a wrong size are refused.
- `server`: the tile matches `top`, is 1,079 bytes and encodes in 0.62 ms (VM, release). The service answers from its cache and refuses an unknown dimension and an out-of-range tile.
- `client::far`: off by default; requests go nearest first up to the cap; an arrival is meshed and handed over; a tile out of range is removed; an unneeded arrival is ignored.
- `client/tests/far_lod.rs`: a single-player session with far view 64 receives and meshes all 72 tiles (0.82 M vertices) in 0.52 s (VM, release).
- `render`: the far shader validates.
- `cargo fmt --all`; clippy with `-D warnings` on the workspace and on `-p client --no-default-features`; `cargo test --workspace`.

**Picture:** `cargo run --release -p client --example far_preview -- out.png 2026 256 -1152 1512 80 30` renders the LOD alone on software Vulkan. Land reaches the horizon with no gaps between rings, mountains, snow, beaches and the sea are visible, and the fog fades at 4,096 blocks. Sampling the 192 tiles took 116 ms; the mesh is 2.55 M vertices (39 MiB).

## What went wrong

- `GraphRenderer`-style borrow issues in `App::frame`: the post-pass borrow of `self.game` overlapped the far pass. It now keeps a `has_post` flag.
- `ChunkStream` got a second variant, so every `let ChunkStream::Column(..) = ..` became refutable. They now use `let … else` (server, client, two tests).

## Issues encountered

- **Not checked in the game window or on the laptop:** how it looks next to the real terrain, frame time and memory at 256 chunks on the Vega 10 and the GTX 1660 Ti. 2.55 M vertices in 192 draw calls is the expected load at 256.
- **With the fallback textures, grass is olive in LOD,** because the fallback `grass_block` image is a side texture for every face. The near terrain shows the same top, so they match. With the player's own textures the top is green.
- **Not yet:**
  - edits and trees in tiles (they come from the generator);
  - LOD under version 2 shader packs;
  - a disk cache;
  - position checks for requests;
  - meshing on workers (it is on the main thread within 1.5 ms per frame).
- **Default far view is 128 chunks.** 256 is in the menu. The owner decides the default after the laptop numbers.
