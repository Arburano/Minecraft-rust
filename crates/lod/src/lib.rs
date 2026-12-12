//! Far LOD (`docs/architecture/lod.md`, "Far LOD from height tiles", T1-28):
//! height tiles in rings around the viewer, their samples and their meshes.
//! Pure functions: the server samples tiles from its generator, the client
//! chooses which tiles it needs and meshes them. [`voxel`] holds the mip
//! rule of the 3D voxel levels (T1-59, ADR-0023) and [`pyramid`] keeps them
//! current as columns arrive and blocks change.

pub mod pyramid;
pub mod tiles;
pub mod voxel;

pub use tiles::{
    LodTile, LodVertex, MAX_LEVEL, TILE_SAMPLES, TileKey, ViewCone, mesh_tile, refine_in_view,
    ring_tiles, spacing, tile_blocks,
};
