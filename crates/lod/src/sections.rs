//! Voxel LOD sections on the client (T1-59, ADR-0023): a section as the
//! server sends it, and its mesh for the far pass.
//!
//! A section is meshed with the terrain's cubic greedy mesher at the
//! section's own size ([`mesh::section`]): every voxel is a cube of
//! `2^level` blocks in the color of its state, with a face wherever a voxel
//! meets air or a see-through block. The six face neighbors take the faces
//! between them away; a neighbor the client does not have counts as air.

use mesh::Face;
use mesh::section::{SectionInput, SectionMesher};
use world::{BlockStateId, Section};

use crate::tiles::{LodVertex, shade};
use crate::voxel::MAX_VOXEL_LEVEL;

/// How bright a face is by direction, in the mesher's face order (`Up,
/// Down, Right, Left, Front, Back`): the tiles' shading, and half light
/// for an underside.
const SHADE: [f32; 6] = [1.0, 0.5, 0.8, 0.8, 0.65, 0.65];

/// A voxel LOD section: its level (1 ..= 4) and its position in sections of
/// that level. y is counted from the world bottom, as on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SectionKey {
    /// Level: voxels of `2^level` blocks.
    pub level: u8,
    /// Section x.
    pub x: i32,
    /// Section y, from the world bottom.
    pub y: i32,
    /// Section z.
    pub z: i32,
}

impl SectionKey {
    /// Blocks per voxel edge.
    #[must_use]
    pub fn voxel_blocks(self) -> i32 {
        1 << self.level
    }

    /// Blocks per section edge (16 voxels).
    #[must_use]
    pub fn section_blocks(self) -> i32 {
        16 << self.level
    }

    /// The section's minimum corner: x and z in world blocks, y in blocks
    /// from the world bottom.
    #[must_use]
    pub fn origin(self) -> [i32; 3] {
        let s = self.section_blocks();
        [self.x * s, self.y * s, self.z * s]
    }

    /// The 256 × 256-block square the section lies in (a column of level-4
    /// sections, the area the client hands over from tiles to sections as a
    /// whole): its x and z.
    #[must_use]
    pub fn square(self) -> (i32, i32) {
        let s = MAX_VOXEL_LEVEL - self.level.min(MAX_VOXEL_LEVEL);
        (self.x >> s, self.z >> s)
    }
}

/// A voxel that holds a light emitter: its cell in the section (YZX order)
/// and the strongest emission under it (ADR-0023 decision 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Emitter {
    /// Cell index, `0..4096`.
    pub voxel: u16,
    /// Block light emitted, `0..=15`.
    pub light: u8,
}

/// A section received from the server: the states the mip rule chose, and
/// its emitters.
#[derive(Clone)]
pub struct LodSection {
    /// Which section.
    pub key: SectionKey,
    /// The voxels.
    pub section: Section,
    /// The light emitters under its voxels.
    pub emitters: Vec<Emitter>,
}

/// Reusable buffers to mesh voxel LOD sections (one per worker).
pub struct SectionMesh {
    input: SectionInput,
    mesher: SectionMesher,
}

impl Default for SectionMesh {
    fn default() -> Self {
        Self::new()
    }
}

impl SectionMesh {
    /// Allocates the buffers (once per worker).
    #[must_use]
    pub fn new() -> Self {
        Self {
            input: SectionInput::new(),
            mesher: SectionMesher::new(),
        }
    }

    /// Meshes `section` with its six face neighbors, in the mesher's face
    /// order (`+Y, −Y, +X, −X, +Z, −Z`; `None` is air), into triangles for
    /// the far pass. `out` is cleared first. `is_opaque` classifies the
    /// states as for terrain; `color` gives a state's `[top, side]` RGBA8
    /// colors (as [`crate::mesh_tile`]). The section's y is counted from
    /// `bottom`, the world's lowest block.
    pub fn mesh(
        &mut self,
        section: &LodSection,
        faces: [Option<&Section>; 6],
        is_opaque: impl Fn(BlockStateId) -> bool,
        color: impl Fn(u16) -> [u32; 2],
        bottom: i32,
        out: &mut Vec<LodVertex>,
    ) {
        out.clear();
        let is_transparent = |b: BlockStateId| b != BlockStateId::AIR && !is_opaque(b);
        self.input.gather(&section.section, faces, is_transparent);
        let quads = self.mesher.mesh(&self.input);
        if quads.iter().all(Vec::is_empty) {
            return;
        }
        let size = section.key.voxel_blocks() as f32;
        let o = section.key.origin();
        let base = [o[0] as f32, (bottom + o[1]) as f32, o[2] as f32];
        for (f, list) in quads.iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            let face = Face::from(f as u8);
            let light = SHADE[f];
            for q in list {
                let [top, side] = color(u16::try_from(q.voxel_id()).unwrap_or(u16::MAX));
                let color = shade(if f == 0 { top } else { side }, light);
                let v = face.vertices_packed(*q);
                let corner = |i: usize| {
                    [
                        base[0] + v[i].x() as f32 * size,
                        base[1] + v[i].y() as f32 * size,
                        base[2] + v[i].z() as f32 * size,
                    ]
                };
                let (a, b, c, d) = (corner(0), corner(1), corner(2), corner(3));
                for pos in [a, b, c, a, c, d] {
                    out.push(LodVertex { pos, color });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: BlockStateId = BlockStateId(1);
    const LEAVES: BlockStateId = BlockStateId(2);
    /// The top color the tests give every state. The alpha byte carries the
    /// state, so that a test can read it back from a vertex.
    const TOP: u32 = 0x00aa_bbcc;
    const SIDE: u32 = 0x44_5566;

    fn opaque(b: BlockStateId) -> bool {
        b == STONE
    }

    fn color(b: u16) -> [u32; 2] {
        [(u32::from(b) << 24) | TOP, (u32::from(b) << 24) | SIDE]
    }

    /// A section whose bottom layer of voxels is `state_of(x, z)`; the rest
    /// is air.
    fn floor(state_of: impl Fn(usize, usize) -> BlockStateId, key: SectionKey) -> LodSection {
        let mut s = Section::new();
        for x in 0..16 {
            for z in 0..16 {
                s.set(z * 16 + x, state_of(x, z));
            }
        }
        LodSection {
            key,
            section: s,
            emitters: Vec::new(),
        }
    }

    fn air(key: SectionKey) -> LodSection {
        LodSection {
            key,
            section: Section::new(),
            emitters: Vec::new(),
        }
    }

    fn mesh(section: &LodSection, faces: [Option<&Section>; 6]) -> Vec<LodVertex> {
        let mut out = Vec::new();
        SectionMesh::new().mesh(section, faces, opaque, color, -64, &mut out);
        out
    }

    fn state(v: &LodVertex) -> u16 {
        u16::try_from(v.color >> 24).expect("the state")
    }

    #[test]
    fn keys_scale_with_their_level_and_name_their_square() {
        let k = SectionKey {
            level: 2,
            x: -1,
            y: 3,
            z: 5,
        };
        assert_eq!(k.voxel_blocks(), 4);
        assert_eq!(k.section_blocks(), 64);
        assert_eq!(k.origin(), [-64, 192, 320]);
        assert_eq!(k.square(), (-1, 1));
        // Every section of a level-4 section's square names that square.
        for x in -20..20 {
            for z in -20..20 {
                let level1 = SectionKey {
                    level: 1,
                    x: x * 8,
                    y: 0,
                    z: z * 8,
                };
                assert_eq!(level1.square(), (x, z));
                let level4 = SectionKey {
                    level: 4,
                    x,
                    y: 0,
                    z,
                };
                assert_eq!(level4.square(), (x, z));
                assert_eq!(level4.origin(), [x * 256, 0, z * 256]);
            }
        }
        // Off the square's grid, towards negative infinity as with division.
        assert_eq!(
            SectionKey {
                level: 1,
                x: 15,
                y: 0,
                z: -1
            }
            .square(),
            (1, -1)
        );
        assert_eq!(
            SectionKey {
                level: 1,
                x: 16,
                y: 0,
                z: -9
            }
            .square(),
            (2, -2)
        );
    }

    /// A floor of one state merges into one quad per side, at the section's
    /// size and place: the top face in the top color, the others shaded.
    #[test]
    fn a_floor_is_one_quad_per_side_at_the_sections_size() {
        let key = SectionKey {
            level: 2,
            x: -1,
            y: 3,
            z: 5,
        };
        let v = mesh(&floor(|_, _| STONE, key), [None; 6]);
        assert_eq!(v.len(), 36, "six quads of six vertices");
        for v in &v {
            assert!([-64.0, 0.0].contains(&v.pos[0]), "{:?}", v.pos);
            assert!([320.0, 384.0].contains(&v.pos[2]), "{:?}", v.pos);
            // The world's lowest block is -64: the section spans 128..192
            // and its floor of four-block voxels 128..132.
            assert!([128.0, 132.0].contains(&v.pos[1]), "{:?}", v.pos);
        }
        assert_eq!(
            v.iter().filter(|v| v.pos[1] == 132.0).count(),
            18,
            "the top quad and the walls' upper corners"
        );
        let [top, side] = color(1);
        assert_eq!(
            v.iter().filter(|v| v.color == top).count(),
            6,
            "the top face"
        );
        assert_eq!(
            v.iter().filter(|v| v.color == shade(side, 0.5)).count(),
            6,
            "the underside"
        );
        assert_eq!(
            v.iter().filter(|v| v.color == shade(side, 0.8)).count(),
            12,
            "the ±x walls"
        );
        assert_eq!(
            v.iter().filter(|v| v.color == shade(side, 0.65)).count(),
            12,
            "the ±z walls"
        );
    }

    /// A face neighbor the client has takes the faces between them away; a
    /// see-through one and a missing one leave them.
    #[test]
    fn neighbors_take_the_faces_between_them_away() {
        let key = SectionKey {
            level: 1,
            x: 0,
            y: 2,
            z: 0,
        };
        let f = floor(|_, _| STONE, key);
        let (stone, leaves) = (Section::uniform(STONE), Section::uniform(LEAVES));
        assert_eq!(mesh(&f, [None; 6]).len(), 36);
        // +Y is the section's own air; the five other sides lie against
        // stone.
        assert_eq!(
            mesh(
                &f,
                [
                    None,
                    Some(&stone),
                    Some(&stone),
                    Some(&stone),
                    Some(&stone),
                    Some(&stone)
                ]
            )
            .len(),
            6,
            "only the floor's top is left"
        );
        // +Y, −Y, +X, −X, +Z, −Z.
        assert_eq!(
            mesh(
                &f,
                [
                    Some(&leaves),
                    Some(&stone),
                    Some(&leaves),
                    Some(&stone),
                    Some(&stone),
                    Some(&stone)
                ]
            )
            .len(),
            12,
            "the top and the wall against leaves are left"
        );
        let full = LodSection {
            key,
            section: Section::uniform(STONE),
            emitters: Vec::new(),
        };
        assert_eq!(
            mesh(&full, [Some(&stone); 6]).len(),
            0,
            "opaque on every side: nothing to draw"
        );
        assert_eq!(mesh(&full, [None; 6]).len(), 36);
        assert!(
            mesh(&air(key), [Some(&stone); 6]).is_empty(),
            "air has no faces"
        );
    }

    /// Quads of different states are never merged: each keeps its own
    /// state's color.
    #[test]
    fn every_quad_keeps_its_own_states_color() {
        let key = SectionKey {
            level: 4,
            x: 0,
            y: 0,
            z: 0,
        };
        let v = mesh(
            &floor(|x, _| if x < 8 { STONE } else { LEAVES }, key),
            [None; 6],
        );
        assert!(v.len() % 6 == 0 && v.len() >= 36, "{}", v.len());
        // The floor of 16-block voxels spans -64..-48.
        assert!(v.iter().all(|v| v.pos[1] == -64.0 || v.pos[1] == -48.0));
        let tops: Vec<&LodVertex> = v
            .iter()
            .filter(|v| (v.color & 0x00ff_ffff) == TOP)
            .collect();
        assert_eq!(tops.len(), 12, "one merged top quad per state");
        assert_eq!(tops.iter().filter(|v| state(v) == 1).count(), 6);
        assert_eq!(tops.iter().filter(|v| state(v) == 2).count(), 6);
        assert!(tops.iter().all(|v| v.pos[1] == -48.0));
    }
}
