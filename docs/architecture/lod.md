# LOD

Crate: `lod`. ADR: 0011 (light on the client, LOD from the server).

## Model

- LOD n is a 16³ voxel section where a voxel = 2ⁿ blocks. A LOD n section covers (16·2ⁿ)³ blocks.
- A LOD voxel is the dominant opaque state in the 2ⁿ cube (with priority for surface blocks so grass does not become dirt). The format is the same palette section, so the mesher, gather, and rendering are the same.
- Rings (clipmap) around the player:

| Ring | Range, chunks | Level |
| --- | --- | --- |
| L0 | 0–12 (full data; 8 on Low, 16 on High) | full sections |
| L1 | 12–24 | LOD1 |
| L2 | 24–48 | LOD2 |
| L3 | 48–64 | LOD3 |

For a 64-chunk target, LOD0–LOD3 are enough. Beyond that is optional on High/Ultra.

## Where LOD comes from

- **The server computes and sends LOD** (PRD §14, No. 1). The client does not generate LOD itself: it would need the world seed, and the seed enables ore-finding cheats.
- The server keeps a LOD pyramid for the generated part of the world (+≈ 14% volume). After a block change, the L1..L3 ancestors are marked dirty and recomputed in batches in `PostTick`/background (target ≤ 1 ms total per edit).
- For the not-yet-generated part of the world, the server can serve LOD from the cheap height and biome map (see worldgen.md) without generating full chunks.
- Until LOD arrives — fog at the edge of the render distance, no holes.

## Client

- Disk LOD cache (key: world + position + level + node version). Re-entering does not re-download.
- LOD meshing with the same mesher (`mesh_lod` 0.6.4 — compare with downsampling + `fast_mesh` in T1).
- LOD light is sky only, baked into the vertex; block light is not visible far away.
- Seams between rings are "skirts" (vertical strips down along the edge). Target: 0 visible holes from 8 viewpoints (screenshot test).
- Dynamic far effects (seasons, snow) are shader parameters, not new geometry.

## Far LOD from height tiles (T1-28, owner request 2026-12-01: up to 256 chunks; T1-31: up to 1024)

The voxel rings above are kept for a later step (LOD of the real, edited world). To see 256 chunks (4,096 blocks) now, far terrain is drawn from **height tiles**:

- A tile is 32 × 32 samples of the land's **surface height and top block**. Level `n` (1–5) samples every `2^(n+1)` blocks: 4, 8, 16, 32, 64, so a tile covers 128, 256, 512, 1,024 or 2,048 blocks.
- **Rings:** level 1 covers from the player to `2·D0` (`D0`: the full-data distance; under the full-data area too since T1-32), and level `n` covers from `2^(n-1)·D0` to `2^n·D0`, up to the LOD distance. A tile belongs to a level if its square reaches into that level's ring. Every ring has about `3π·(D0/4)²` samples, so going from 64 to 256 chunks adds two cheap rings.
- **Source (ADR-0011):** the server samples the generator's 2D pass (`GenContext::surface` plus the beach and sea rules), so LOD matches the full terrain (rivers, mountains, biomes). The client never has the seed. Not yet: edits and structures (trees) are not in the tiles.
- **Protocol:** the client asks for tiles (`LodRequest`, nearest first, a few dozen in flight), and the server sends each as a `ChunkStream::Lod` stream (heights and top blocks, zstd).
- **Client:**
  - tiles are meshed on workers: a flat top per sample, walls down to lower neighbors, skirts down at tile edges so rings never show gaps;
  - colors are each block's average top-texture color.
- **Drawing:** a pass before the terrain, with its own projection to the LOD distance and its own depth buffer. The terrain pass then draws over it (painter's order: full data is always nearer), and fog ends at the LOD distance.

### Implementation (T1-28 part 1, 2026-12-01)

- **`lod` crate:**
  - `TileKey`, `ring_tiles` (nearest first; a reference test checks that every point between the full-data distance and 256 chunks is covered by its level's tile);
  - `LodTile::sample`;
  - `mesh_tile`: tops, walls to lower neighbors, skirts two spacings down at the edges. Each level sits `level/2` blocks lower, so a finer level wins where rings overlap.
- **`worldgen`:** `GenContext::top`.
- **Protocol version 7:** `ClientEvent::LodRequest` (at most 32 tiles per message) and `ChunkStream::Lod` (zstd of 1,024 `i16` heights and 1,024 `u16` states).
- **Server (`server::lod::LodService`):**
  - 2 workers and a shared cache of 4,096 encoded tiles;
  - at most 64 tiles in flight per connection;
  - LOD streams get the lowest QUIC priority, after every column.
- **Client:**
  - `client::far::FarView`: rings around the player, at most 48 requests in flight, retries after 10 s, meshing within 1.5 ms per frame, removals when tiles fall out;
  - `textures::top_colors`: each block's top face from its 1 × 1 mip;
  - the setting "Far view": off or 32–1024 chunks in steps of 32 (default 128; T1-31). It is off while it does not reach past the render distance, and the slider says so;
  - the debug overlay counts tiles.
- **Render (`render::far::LodRenderer`):**
  - one vertex buffer per tile, culled by frustum;
  - its own projection and depth buffer, with reversed depth since T1-32 (near 1, far = far view + 256, `Greater`, cleared to 0): precise from 1 block to 16 km, so tiles can be drawn right next to the player (T1-31 had moved the near plane out to 0.4 × the render distance instead);
  - a ready mask (T1-32): an `R8Uint` 128 × 128 toroidal texture of the columns whose mesh chunks are all ready, around the player's column; the LOD discards fragments over those columns. So a column changes from LOD to real terrain only when the terrain can be drawn, and nothing is empty in between (before, tiles inside the render distance were dropped while the columns were still loading, which showed the sky). Rebuilt when meshes change or the player enters another column (`WorldView::update_ready_mask`);
  - the pass clears the target, and the terrain pass loads it;
  - under a version 2 shader pack (T1-31) the graph clears its own targets, so the LOD is drawn after it into the output, only where the graph's scene depth is still 1.0 (`LodRenderer::render_behind`, `GraphRenderer::depth_view`). It is not tone-mapped or jittered by the pack.

  With the far view on, the fog ends at the far view distance, so the terrain edge meets the LOD instead of fading into the sky.
- **Not yet:**
  - edits and trees in tiles;
  - a disk cache;
  - checking requests against the player's position;
  - tiles meshed on workers instead of the main thread.

**Measured** (cloud VM, 4 vCPU; VM numbers, 1 run each):

- one level-2 tile is 1,079 bytes on the wire and encodes in 0.62 ms (`server` test);
- far view 64 with 8 chunks of full data: 72 tiles, 0.82 M vertices, all shown 0.52 s after joining (`client` test `far_lod`, release);
- far view 256 around a mountain (`client` example `far_preview`): 192 tiles sampled in 116 ms on one thread, 2.55 M vertices (39 MiB).

## Budget

LOD up to 64 chunks ≈ 4 MB of meshes (×5 margin = 20 MB) and ≈ 400 units (estimate, analysis §13.4). We do not keep full data beyond 12–16 chunks: light for 64 chunks alone would take 1.52 GiB.

## Deferred

SVDAG + raymarching (Aokana) — R&D after stage 5: no runtime editing and no transparency, needs compute.
