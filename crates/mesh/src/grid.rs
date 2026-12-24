//! Meshing a moving grid in its local space (T4-06): the normal mesher over
//! the grid's own sections.

use std::collections::{BTreeMap, BTreeSet};

use world::coords::{MeshChunkPos, SectionPos};
use world::{BlockStateId, Section};

use crate::{MeshChunkBuilder, MeshChunkQuads, SectionNeighborhood};

/// The quads of every mesh chunk of a grid with these sections (local
/// section positions), sorted by chunk; empty chunks are left out.
/// Sections not given are air.
pub fn mesh_sections(
    builder: &mut MeshChunkBuilder,
    sections: &BTreeMap<SectionPos, Section>,
    is_transparent: impl Fn(BlockStateId) -> bool,
) -> Vec<(MeshChunkPos, MeshChunkQuads)> {
    let chunks: BTreeSet<[i32; 3]> = sections
        .keys()
        .map(|s| [s.y.div_euclid(2), s.z.div_euclid(2), s.x.div_euclid(2)])
        .collect();
    let air = Section::new();
    let mut out = Vec::with_capacity(chunks.len());
    for [y, z, x] in chunks {
        let chunk = MeshChunkPos { x, y, z };
        let around =
            SectionNeighborhood::from_fn(chunk, |p| sections.get(&p).unwrap_or(&air).clone());
        let quads = builder.build(&around, &is_transparent);
        if !quads.is_empty() {
            out.push((chunk, quads));
        }
    }
    out
}
