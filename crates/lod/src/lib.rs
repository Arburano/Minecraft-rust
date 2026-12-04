//! Far LOD (`docs/architecture/lod.md`, "Far LOD from height tiles", T1-28):
//! height tiles in rings around the viewer, their samples and their meshes.
//! Pure functions: the server samples tiles from its generator, the client
//! chooses which tiles it needs and meshes them.

pub mod tiles;

pub use tiles::{
    LodTile, LodVertex, MAX_LEVEL, TILE_SAMPLES, TileKey, ViewCone, mesh_tile, refine_in_view,
    ring_tiles, spacing, tile_blocks,
};
