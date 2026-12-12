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

/// Blocks per side of a square (a column of level-4 sections): the area
/// the client hands over from height tiles to voxel sections as a whole.
pub const SQUARE_BLOCKS: i32 = 16 << MAX_VOXEL_LEVEL;

/// The voxel rings grow with the full-data distance (the tile rule's
/// `D0`) up to this many blocks, 12 chunks (the default view distance).
/// A larger view distance keeps the rings of 12, and height tiles cover
/// the rest: the rings' cost grows with the square of the distance (about
/// 2.5 M vertices at far view 256 for 12).
pub const MAX_RING_BASE: f64 = 12.0 * 16.0;

/// The 256 × 256-block square a client draws voxel sections for, and the
/// level it draws them at: whole squares, one level each, so neighbors
/// never show the same ground at two voxel sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SquareKey {
    /// Level: voxels of `2^level` blocks.
    pub level: u8,
    /// Square x, in squares of [`SQUARE_BLOCKS`] blocks.
    pub x: i32,
    /// Square z.
    pub z: i32,
}

impl SquareKey {
    /// The block coordinates of the square's minimum corner.
    #[must_use]
    pub fn origin(self) -> (i32, i32) {
        (self.x * SQUARE_BLOCKS, self.z * SQUARE_BLOCKS)
    }

    /// The block coordinates of the square's center.
    #[must_use]
    pub fn center(self) -> (f64, f64) {
        let half = f64::from(SQUARE_BLOCKS) / 2.0;
        let (x, z) = self.origin();
        (f64::from(x) + half, f64::from(z) + half)
    }

    /// Section columns per side at this level (8, 4, 2 or 1): a section is
    /// `16 << level` blocks wide, a square [`SQUARE_BLOCKS`].
    #[must_use]
    pub fn columns(self) -> i32 {
        SQUARE_BLOCKS >> (4 + self.level.clamp(1, MAX_VOXEL_LEVEL))
    }

    /// Every section of the square, in the order [`SectionMesh::mesh_square`]
    /// takes them: y from the world bottom, then z, then x. `height` is the
    /// world's height in sections; as on the server, the top section may
    /// reach past it (what lies above is air).
    pub fn sections(self, height: i32) -> impl Iterator<Item = SectionKey> {
        let n = self.columns();
        let top = (height.max(1) - 1) >> self.level.clamp(1, MAX_VOXEL_LEVEL);
        (0..=top).flat_map(move |y| {
            (0..n).flat_map(move |z| {
                (0..n).map(move |x| SectionKey {
                    level: self.level,
                    x: self.x * n + x,
                    y,
                    z: self.z * n + z,
                })
            })
        })
    }
}

/// The squares around `(cx, cz)` (blocks) that voxel sections are drawn
/// for, each with its level, nearest first. As for height tiles
/// ([`crate::ring_tiles`]), level *n* covers up to `base·2ⁿ` blocks from the
/// player (level 1 the middle too: it stands in for columns not loaded
/// yet), with `base` the full-data distance `inner`, at most
/// [`MAX_RING_BASE`]. A square takes the level whose ring holds its center;
/// squares whose center lies beyond level 4 get none (height tiles). `out`
/// is cleared and filled; it stays empty unless `outer > inner`.
pub fn ring_squares(cx: f64, cz: f64, inner: f64, outer: f64, out: &mut Vec<SquareKey>) {
    out.clear();
    if outer <= inner || inner <= 0.0 {
        return;
    }
    let base = inner.min(MAX_RING_BASE);
    let side = f64::from(SQUARE_BLOCKS);
    let reach = (base * f64::from(1u32 << MAX_VOXEL_LEVEL)).min(outer);
    let first = |c: f64| ((c - reach) / side).floor() as i32;
    let last = |c: f64| ((c + reach) / side).floor() as i32;
    let mut keyed: Vec<(f64, SquareKey)> = Vec::new();
    for z in first(cz)..=last(cz) {
        for x in first(cx)..=last(cx) {
            let key = SquareKey { level: 1, x, z };
            let (sx, sz) = key.center();
            let (dx, dz) = ((sx - cx).abs(), (sz - cz).abs());
            let far = dx.max(dz);
            let level = (1..=MAX_VOXEL_LEVEL).find(|&l| far < base * f64::from(1u32 << l));
            // The square must reach into the far view.
            let near = (dx - side / 2.0).max(0.0).max((dz - side / 2.0).max(0.0));
            if near >= outer {
                continue;
            }
            if let Some(level) = level {
                keyed.push((far, SquareKey { level, x, z }));
            }
        }
    }
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    out.extend(keyed.into_iter().map(|(_, k)| k));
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

/// What a far-LOD mesh is: a height tile, or the voxel sections of a
/// square. The far pass keeps both in one vertex arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FarKey {
    /// A height tile ([`crate::TileKey`]).
    Tile(crate::TileKey),
    /// The voxel sections of a square, at the square's level.
    Section(SquareKey),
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

    /// Meshes every section of `square` into one mesh for the far pass, in
    /// the order of [`SquareKey::sections`] (`height` is the world's height
    /// in sections). The face neighbors are taken from the square only: at
    /// its border a neighbor counts as air, so the square's mesh never
    /// depends on another square's and is made as soon as the square is
    /// complete. An all-air section makes nothing. As [`Self::mesh`]:
    /// `out` is cleared first.
    pub fn mesh_square(
        &mut self,
        square: SquareKey,
        sections: &[std::sync::Arc<LodSection>],
        height: i32,
        style: SectionStyle<'_>,
        out: &mut Vec<LodVertex>,
    ) {
        out.clear();
        let n = square.columns();
        let top = (height.max(1) - 1) >> square.level;
        let mut buf = Vec::new();
        for y in 0..=top {
            for z in 0..n {
                for x in 0..n {
                    self.mesh_in_square(square, sections, height, [x, y, z], style, &mut buf);
                    out.extend_from_slice(&buf);
                }
            }
        }
    }

    /// One step of [`Self::mesh_square`]: the section at `at`, the column
    /// `(x, z)` and height `y` of `square` (`0 ..<` [`SquareKey::columns`]).
    /// `out` is cleared and holds that section's triangles; nothing for an
    /// all-air section.
    pub fn mesh_in_square(
        &mut self,
        square: SquareKey,
        sections: &[std::sync::Arc<LodSection>],
        height: i32,
        at: [i32; 3],
        style: SectionStyle<'_>,
        out: &mut Vec<LodVertex>,
    ) {
        let [x, y, z] = at;
        let n = square.columns();
        let top = (height.max(1) - 1) >> square.level;
        let Some(s) = sections.get(usize::try_from((y * n + z) * n + x).unwrap_or(usize::MAX))
        else {
            out.clear();
            return;
        };
        if s.section.all_air() {
            out.clear();
            return;
        }
        let neighbor = |dx: i32, dy: i32, dz: i32| -> Option<&Section> {
            let (nx, ny, nz) = (x + dx, y + dy, z + dz);
            (nx >= 0 && nx < n && nz >= 0 && nz < n && (0..=top).contains(&ny))
                .then(|| {
                    sections.get(usize::try_from((ny * n + nz) * n + nx).unwrap_or(usize::MAX))
                })
                .flatten()
                .map(|s| &s.section)
        };
        let faces = [
            neighbor(0, 1, 0),
            neighbor(0, -1, 0),
            neighbor(1, 0, 0),
            neighbor(-1, 0, 0),
            neighbor(0, 0, 1),
            neighbor(0, 0, -1),
        ];
        self.mesh(s, faces, style.is_opaque, style.color, style.bottom, out);
    }
}

/// How the voxels of a section look in the far pass.
#[derive(Clone, Copy)]
pub struct SectionStyle<'a> {
    /// Whether a state blocks the view, as for terrain.
    pub is_opaque: &'a dyn Fn(BlockStateId) -> bool,
    /// A state's `[top, side]` RGBA8 colors (as [`crate::mesh_tile`]).
    pub color: &'a dyn Fn(u16) -> [u32; 2],
    /// The world's lowest block: the sections' y is counted from it.
    pub bottom: i32,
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

    fn style() -> SectionStyle<'static> {
        SectionStyle {
            is_opaque: &opaque,
            color: &color,
            bottom: -64,
        }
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

    /// A section whose bottom layer of voxels is stone; the rest is air.
    fn slab() -> Section {
        let mut s = Section::new();
        for i in 0..256 {
            s.set(i, STONE);
        }
        s
    }

    /// The sections of `square` over a world of `height` sections: `shape`
    /// where it gives one, air elsewhere.
    fn square_sections(
        square: SquareKey,
        height: i32,
        shape: impl Fn(SectionKey) -> Option<Section>,
    ) -> Vec<std::sync::Arc<LodSection>> {
        square
            .sections(height)
            .map(|key| {
                std::sync::Arc::new(LodSection {
                    key,
                    section: shape(key).unwrap_or_default(),
                    emitters: Vec::new(),
                })
            })
            .collect()
    }

    #[test]
    fn a_square_lists_its_sections_bottom_first_and_names_them() {
        let k = SquareKey {
            level: 3,
            x: -2,
            z: 7,
        };
        assert_eq!(k.origin(), (-512, 1792));
        assert_eq!(k.center(), (-384.0, 1920.0));
        assert_eq!(k.columns(), 2);
        let keys: Vec<SectionKey> = k.sections(24).collect();
        assert_eq!(keys.len(), 2 * 2 * 3);
        assert_eq!(
            keys[0],
            SectionKey {
                level: 3,
                x: -4,
                y: 0,
                z: 14
            }
        );
        assert_eq!(
            keys[2],
            SectionKey {
                level: 3,
                x: -4,
                y: 0,
                z: 15
            }
        );
        assert_eq!(keys[4].y, 1, "y after the columns of one layer");
        assert!(keys.iter().all(|s| s.square() == (-2, 7)));
        // Level 1 over the default world: 8 × 8 columns, 12 layers; level
        // 4 one column and two layers, the top one reaching past the world.
        assert_eq!(k.sections(24).count(), 12);
        assert_eq!(
            SquareKey {
                level: 1,
                x: 0,
                z: 0
            }
            .sections(24)
            .count(),
            8 * 8 * 12
        );
        let top: Vec<SectionKey> = SquareKey {
            level: 4,
            x: 0,
            z: 0,
        }
        .sections(24)
        .collect();
        assert_eq!(top.len(), 2);
        assert_eq!(top[1].y, 1);
    }

    #[test]
    fn a_square_is_one_mesh_and_its_sections_take_shared_faces_away() {
        let square = SquareKey {
            level: 1,
            x: 0,
            z: 0,
        };
        let (mut mesh, mut out) = (SectionMesh::new(), Vec::new());
        // A slab over a world of two sections (one layer of level-1
        // sections): a top, a bottom and four sides, one quad each.
        let lone = square_sections(square, 2, |k| (k.x == 4 && k.z == 4).then(slab));
        mesh.mesh_square(square, &lone, 2, style(), &mut out);
        assert_eq!(out.len(), 36);
        assert!(out.iter().all(|v| v.pos[1] == -64.0 || v.pos[1] == -62.0));
        // A 2 × 2 block of slabs: four tops and bottoms and eight outer
        // sides; the eight sides between neighbors are gone.
        let block = square_sections(square, 2, |k| {
            ((4..6).contains(&k.x) && (4..6).contains(&k.z)).then(slab)
        });
        mesh.mesh_square(square, &block, 2, style(), &mut out);
        assert_eq!(out.len(), 96);
        // At the square's border the neighbor outside counts as air.
        let edge = square_sections(square, 2, |k| (k.x == 0 && k.z == 0).then(slab));
        mesh.mesh_square(square, &edge, 2, style(), &mut out);
        assert_eq!(out.len(), 36);
        assert!(out.iter().all(|v| v.pos[0] >= 0.0 && v.pos[2] >= 0.0));
        // Air makes nothing.
        let air = square_sections(square, 2, |_| None);
        mesh.mesh_square(square, &air, 2, style(), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn squares_take_the_level_of_their_center_nearest_first() {
        let mut out = Vec::new();
        // Off, or no ring around the full data.
        ring_squares(128.0, 128.0, 192.0, 0.0, &mut out);
        assert!(out.is_empty());
        ring_squares(128.0, 128.0, 192.0, 192.0, &mut out);
        assert!(out.is_empty());
        // 12 chunks of full data, seen from the center of a square: level 1
        // out to 24 chunks (3 × 3 squares), level 2 to 48, level 3 to 96,
        // level 4 to 192.
        ring_squares(128.0, 128.0, 192.0, 4096.0, &mut out);
        let count = |level| out.iter().filter(|k| k.level == level).count();
        assert_eq!((count(1), count(2), count(3), count(4)), (9, 16, 96, 408));
        assert_eq!(
            out[0],
            SquareKey {
                level: 1,
                x: 0,
                z: 0
            }
        );
        let far = |k: SquareKey| {
            let (x, z) = k.center();
            (x - 128.0).abs().max((z - 128.0).abs())
        };
        assert!(
            out.windows(2).all(|w| far(w[0]) <= far(w[1])),
            "nearest first"
        );
        let unique: std::collections::HashSet<SquareKey> = out.iter().copied().collect();
        assert_eq!(unique.len(), out.len());
        for k in &out {
            let want = (1..=4).find(|&l| far(*k) < f64::from(1u32 << l) * 192.0);
            assert_eq!(Some(k.level), want, "{k:?}");
        }
        let twelve: Vec<SquareKey> = out.clone();
        // The far view cuts: only squares that reach into it.
        ring_squares(128.0, 128.0, 192.0, 1024.0, &mut out);
        assert!(!out.is_empty() && out.len() < twelve.len());
        assert!(out.iter().all(|k| far(*k) - 128.0 < 1024.0));
        // A larger view distance keeps the rings of 12 chunks.
        ring_squares(128.0, 128.0, 512.0, 8192.0, &mut out);
        assert_eq!(out, twelve);
    }
}
