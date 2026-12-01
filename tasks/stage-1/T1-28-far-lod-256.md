# T1-28. Far LOD to 256 chunks

- **Status:** in-progress (part 1 done 2026-12-01 in the cloud: tiles, protocol v7, server service, client rings and renderer; owner: laptop look and numbers)
- **Depends on:** T1-11, T2-02, T1-17 (owner request 2026-12-01: "add loading in LODs up to 256 chunks")
- **Owner:** agent (cloud) + owner's laptop

## Goal

See the land up to 256 chunks (4,096 blocks) away, past the full-data render distance (8–24 chunks), without holes and within the frame budget. Full data that far is impossible (≈ 260,000 columns, light alone would take gigabytes; `lod.md`, "Budget"), so far terrain is drawn from **height tiles**: the surface height and top block of the land, sampled on a coarse grid.

## Design (`docs/architecture/lod.md`, "Far LOD from height tiles")

- **Tiles:** 32 × 32 samples. Level `n` (1–5) samples every `2^(n+1)` blocks (4, 8, 16, 32, 64), so a tile covers 128 … 2,048 blocks.
- **Rings:**
  - Level 1 covers from the full-data distance out to twice it; each level doubles the distance, up to the LOD distance.
  - Every ring has about the same number of samples, so 256 chunks cost little more than 64.
- **Source:**
  - The server samples its generator's cheap 2D pass (`GenContext::surface`, the same function the full terrain uses), so rivers, mountains and biomes match.
  - The client never generates (ADR-0011: no seed on the client).
  - Edits to generated terrain are not reflected yet.
- **Protocol:**
  - The client asks for the tiles it needs, nearest first (`ClientEvent::LodRequest`), as many as it has room for.
  - The server answers each with a `ChunkStream::Lod` stream: heights and top blocks, zstd.
  - The server caps the requests in flight per connection.
- **Client:**
  - The client keeps the tiles of its rings and meshes them on workers: a flat top per sample, walls down to lower neighbors, skirts at tile edges.
  - Colors are the average color of each block's top texture.
  - A separate pass draws them before the terrain, with its own projection out to the LOD distance and its own depth. The terrain is drawn over it, and fog moves out to the LOD distance.
- **Settings:** "Far view": off, 64, 128 or 256 chunks.

## Deliverables

- `lod` crate:
  - tile keys, ring selection, sampling and meshing;
  - pure functions, with a reference for the ring cover.
- `worldgen`: the top block at a position (`GenContext::top`).
- `protocol`: `LodRequest`, `ChunkStream::Lod` (protocol version 7).
- `server`: the LOD service (a cache shared by players, workers, a request cap).
- `render`: `LodRenderer`.
- `client`:
  - requests, decoding, meshing and the hand-off to the renderer;
  - the setting;
  - fog.
- Docs, report, numbers: tile cost and bytes per tile on the VM; frame cost on the laptop.

## Acceptance criteria

- [ ] At "Far view 256", land is visible to 4,096 blocks with no holes between rings or at the full-data edge (screenshot check on the laptop).
- [ ] The frame budget holds on the Vega 10 at the Default profile with far view 256 (laptop numbers).
- [ ] The full rings at 256 chunks transfer within a few seconds on loopback, with bytes per tile measured.
- [ ] Turning far view off leaves the frame exactly as before (the existing golden images).
