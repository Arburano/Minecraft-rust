//! Far LOD (`docs/architecture/lod.md`, "Far LOD from height tiles", T1-28):
//! height tiles in rings around the viewer, their samples and their meshes.
//! Pure functions: the server samples tiles from its generator, the client
//! chooses which tiles it needs and meshes them. [`voxel`] holds the mip
//! rule of the 3D voxel levels (T1-59, ADR-0023), [`pyramid`] keeps them
//! current as columns arrive and blocks change, [`sections`] meshes the
//! sections the client receives, and [`enclosed`] finds the air of a
//! section column that nobody can see from outside (ADR-0024). [`traversal`]
//! chooses tiles by screen-space error (T1-61; not used by the client yet).

pub mod enclosed;
pub mod pyramid;
pub mod sections;
pub mod tiles;
pub mod traversal;
pub mod voxel;

pub use enclosed::EnclosedAir;
pub use sections::{
    Emitter, FarKey, LodSection, MAX_RING_BASE, SQUARE_BLOCKS, SectionKey, SectionMesh,
    SectionStyle, SquareKey, ring_squares,
};
pub use tiles::{
    LodTile, LodVertex, MAX_LEVEL, TILE_SAMPLES, TileKey, ViewCone, mesh_tile, refine_in_view,
    ring_tiles, spacing, tile_blocks,
};
