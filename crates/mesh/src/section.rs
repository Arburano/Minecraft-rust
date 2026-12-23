//! One 16³ section with a one-voxel shell, for the voxel LOD sections of the
//! far view (T1-59, ADR-0023): the section and the slice of each of its six
//! face neighbors that touches it, gathered into an 18³ buffer, then the
//! binary greedy mesher at size 16.
//!
//! A terrain mesh chunk is 32³ of eight sections; a LOD mesh stays per
//! section, the unit of the protocol and of the client's cache (ADR-0023
//! decision 5). The buffer and the masks follow the mesh chunks' layout
//! (ZXY order, one mask word per `(y, x)` column).

use binary_greedy_meshing::Mesher;
use world::{BlockStateId, SECTION_SIZE, Section};

use crate::Quad;
use crate::visibility::FACE_OFFSETS;

/// Cells of a section's edge.
pub const SS: usize = SECTION_SIZE as usize;
/// Cells of the padded buffer's edge.
pub const SP: usize = SS + 2;
/// Columns of the padded buffer: one mask word per `(y, x)` column.
pub const SP2: usize = SP * SP;
/// Cells of the padded buffer.
pub const SP3: usize = SP * SP * SP;

/// Linear index into the padded buffer, ZXY order (padded coordinates).
#[inline]
#[must_use]
pub const fn pad_index(x: usize, y: usize, z: usize) -> usize {
    (y * SP + x) * SP + z
}

/// A gathered section: its cells in the middle of the padded buffer and the
/// opaque / transparent masks of the buffer's columns.
pub struct SectionInput {
    voxels: Box<[u16; SP3]>,
    opaque: Box<[u64; SP2]>,
    transparent: Box<[u64; SP2]>,
    /// Cells of the section that are not air.
    non_air: u32,
    /// The section and all six face neighbors are opaque throughout: there
    /// is no face to make.
    solid: bool,
}

impl Default for SectionInput {
    fn default() -> Self {
        Self::new()
    }
}

impl SectionInput {
    /// All air.
    #[must_use]
    pub fn new() -> Self {
        Self {
            voxels: Box::new([0; SP3]),
            opaque: Box::new([0; SP2]),
            transparent: Box::new([0; SP2]),
            non_air: 0,
            solid: true,
        }
    }

    /// Cells of the section that are not air.
    #[must_use]
    pub fn non_air(&self) -> u32 {
        self.non_air
    }

    /// The section and all six face neighbors are opaque throughout.
    #[must_use]
    pub fn solid(&self) -> bool {
        self.solid
    }

    /// The state at section-local cell `(x, y, z)`.
    #[must_use]
    pub fn get(&self, x: usize, y: usize, z: usize) -> BlockStateId {
        debug_assert!(x < SS && y < SS && z < SS);
        BlockStateId(self.voxels[pad_index(x + 1, y + 1, z + 1)])
    }

    /// Gathers `section` and the slice of each of its six face neighbors
    /// that touches it, in the order of [`FACE_OFFSETS`]: `+Y, −Y, +X, −X,
    /// +Z, −Z`. A missing neighbor is air, as where nothing is known.
    /// `is_transparent` classifies the states, as for mesh chunks.
    pub fn gather(
        &mut self,
        section: &Section,
        faces: [Option<&Section>; 6],
        is_transparent: impl Fn(BlockStateId) -> bool,
    ) {
        self.voxels.fill(0);
        self.opaque.fill(0);
        self.transparent.fill(0);
        self.non_air = u32::from(section.non_air());
        let is_opaque = |b: BlockStateId| b != BlockStateId::AIR && !is_transparent(b);
        self.solid = section.all_opaque(is_opaque)
            && faces
                .iter()
                .all(|n| n.is_some_and(|s| s.all_opaque(is_opaque)));
        self.copy(section, [1; 3], [0; 3], [SS; 3], &is_transparent);
        for (f, n) in faces.iter().enumerate() {
            let Some(n) = n else { continue };
            // The neighbor's near slice lands in the layer of shell cells
            // the face looks at.
            let (mut base, mut lo, mut hi) = ([1; 3], [0; 3], [SS; 3]);
            for (axis, d) in FACE_OFFSETS[f].into_iter().enumerate() {
                if d > 0 {
                    (base[axis], hi[axis]) = (SP - 1, 1);
                } else if d < 0 {
                    (base[axis], lo[axis]) = (0, SS - 1);
                }
            }
            self.copy(n, base, lo, hi, &is_transparent);
        }
    }

    /// Copies the box `lo..hi` (section-local cells) of `section` so that
    /// its cell `lo` sits at the padded coordinates `base`.
    fn copy(
        &mut self,
        section: &Section,
        base: [usize; 3],
        lo: [usize; 3],
        hi: [usize; 3],
        is_transparent: &impl Fn(BlockStateId) -> bool,
    ) {
        for y in lo[1]..hi[1] {
            for x in lo[0]..hi[0] {
                let r = (base[1] + y - lo[1]) * SP + base[0] + x - lo[0];
                for z in lo[2]..hi[2] {
                    let v = section.get((y * SS + z) * SS + x);
                    let pz = base[2] + z - lo[2];
                    self.voxels[r * SP + pz] = v.0;
                    if v != BlockStateId::AIR {
                        let bit = 1u64 << pz;
                        if is_transparent(v) {
                            self.transparent[r] |= bit;
                        } else {
                            self.opaque[r] |= bit;
                        }
                    }
                }
            }
        }
    }
}

/// The binary greedy mesher for one 16³ section ([`SectionInput`]).
pub struct SectionMesher {
    inner: Mesher<SS>,
}

impl Default for SectionMesher {
    fn default() -> Self {
        Self::new()
    }
}

impl SectionMesher {
    /// Allocates the mesher's buffers (once per worker).
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mesher::new(),
        }
    }

    /// Meshes `input` into six quad lists by face, in the order of
    /// [`FACE_OFFSETS`] (the mesher's `Up, Down, Right, Left, Front, Back`),
    /// with the quads on their face planes in section-local voxel
    /// coordinates. They stay valid until the next call. An all-air or
    /// all-opaque input gives no quads.
    pub fn mesh(&mut self, input: &SectionInput) -> &[Vec<Quad>; 6] {
        self.inner.clear();
        if input.non_air != 0 && !input.solid {
            self.inner.fast_mesh(
                input.voxels.as_ref(),
                input.opaque.as_ref(),
                input.transparent.as_ref(),
            );
        }
        &self.inner.quads
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use binary_greedy_meshing::Face;

    const STONE: BlockStateId = BlockStateId(1);
    const GLASS: BlockStateId = BlockStateId(2);

    fn is_transparent(b: BlockStateId) -> bool {
        b == GLASS
    }

    /// A section of air with `cells` set to `state`.
    fn sparse(state: BlockStateId, cells: &[[usize; 3]]) -> Section {
        let mut s = Section::new();
        for c in cells {
            s.set((c[1] * SS + c[2]) * SS + c[0], state);
        }
        s
    }

    fn total(quads: &[Vec<Quad>; 6]) -> usize {
        quads.iter().map(Vec::len).sum()
    }

    fn mesh(section: &Section, faces: [Option<&Section>; 6]) -> usize {
        let mut input = SectionInput::new();
        input.gather(section, faces, is_transparent);
        total(SectionMesher::new().mesh(&input))
    }

    /// One cube in the middle, nothing around it: six faces of one voxel.
    /// A quad lies on its face's plane, in section-local coordinates.
    #[test]
    fn a_lone_cube_has_six_faces() {
        let s = sparse(STONE, &[[3, 4, 5]]);
        let mut input = SectionInput::new();
        input.gather(&s, [None; 6], is_transparent);
        assert_eq!(input.non_air(), 1);
        assert_eq!(input.get(3, 4, 5), STONE);
        assert_eq!(input.get(0, 0, 0), BlockStateId::AIR);
        let mut mesher = SectionMesher::new();
        let quads = mesher.mesh(&input);
        assert_eq!(quads.iter().map(Vec::len).collect::<Vec<_>>(), [1; 6]);
        let [x, y, z] = quads[0][0].xyz();
        assert_eq!(
            [x, y, z],
            [3, 5, 5],
            "the +Y face, one cell above the voxel"
        );
        assert_eq!(quads[0][0].voxel_id(), 1);
        let corners = Face::Up.vertices_packed(quads[0][0]);
        for v in corners {
            assert_eq!(v.y(), 5, "every corner lies on the face's plane");
            assert!((3..=4).contains(&v.x()) && (5..=6).contains(&v.z()));
        }
    }

    /// A solid section merges each side into one quad. A solid face neighbor
    /// takes the face between them away, a see-through one leaves it.
    #[test]
    fn faces_between_opaque_neighbors_are_dropped() {
        let full = Section::uniform(STONE);
        let mut input = SectionInput::new();
        let mut mesher = SectionMesher::new();
        input.gather(&full, [None; 6], is_transparent);
        let quads = mesher.mesh(&input);
        assert_eq!(quads.iter().map(Vec::len).collect::<Vec<_>>(), [1; 6]);
        for q in quads.iter().flatten() {
            assert_eq!(q.width() * q.height(), (SS * SS) as u64);
        }
        input.gather(
            &full,
            [Some(&full), None, None, None, None, None],
            is_transparent,
        );
        let without_top = mesher.mesh(&input);
        assert_eq!(total(without_top), 5);
        assert_eq!(without_top[0].len(), 0, "no +Y face against stone");
        let glass = Section::uniform(GLASS);
        input.gather(
            &full,
            [Some(&glass), None, None, None, None, None],
            is_transparent,
        );
        assert_eq!(
            total(mesher.mesh(&input)),
            6,
            "the +Y face against glass stays"
        );
        // Opaque on every side: nothing to draw.
        input.gather(&full, [Some(&full); 6], is_transparent);
        assert!(input.solid());
        assert_eq!(total(mesher.mesh(&input)), 0);
    }

    /// Each face neighbor fills the slice of the shell its face looks at,
    /// and only that slice: a solid one takes the face away, a hole right in
    /// front of the cube leaves it, a hole one cell deeper does not.
    #[test]
    fn each_neighbor_fills_its_own_slice_of_the_shell() {
        // A cube at the section's +X, +Y, +Z corner: three of its faces look
        // into those neighbors, the other three into the section.
        let edge = SS - 1;
        let cube = sparse(STONE, &[[edge, edge, edge]]);
        assert_eq!(mesh(&cube, [None; 6]), 6);
        let full = Section::uniform(STONE);
        assert_eq!(
            mesh(&cube, [Some(&full); 6]),
            3,
            "three faces into solid rock"
        );
        for (face, d) in FACE_OFFSETS.into_iter().enumerate() {
            let axis = (0..3).find(|&a| d[a] != 0).expect("a face offset");
            if d[axis] > 0 {
                // The neighbor's cell the cube's face looks at, and the one
                // behind it.
                for (depth, faces) in [(0, 4), (1, 3)] {
                    let mut front = [edge; 3];
                    front[axis] = depth;
                    let mut neighbor = Section::uniform(STONE);
                    neighbor.set(
                        (front[1] * SS + front[2]) * SS + front[0],
                        BlockStateId::AIR,
                    );
                    let mut all: [Option<&Section>; 6] = [Some(&full); 6];
                    all[face] = Some(&neighbor);
                    assert_eq!(
                        mesh(&cube, all),
                        faces,
                        "a hole {depth} cell(s) deep in the {d:?} neighbor"
                    );
                }
            }
            // Without that neighbor the cube keeps the faces it has.
            let mut all: [Option<&Section>; 6] = [Some(&full); 6];
            all[face] = None;
            let expected = if d[axis] > 0 { 4 } else { 3 };
            assert_eq!(mesh(&cube, all), expected, "no {d:?} neighbor");
        }
    }

    /// An all-air section has no faces, whatever is around it.
    #[test]
    fn air_makes_no_faces() {
        let air = Section::new();
        assert_eq!(mesh(&air, [Some(&Section::uniform(STONE)); 6]), 0);
        assert_eq!(mesh(&air, [None; 6]), 0);
    }
}
