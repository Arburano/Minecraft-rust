//! Voxel LOD sections: the mip rule (T1-59, ADR-0023,
//! `docs/architecture/lod.md`, "Voxel LOD sections").
//!
//! A level-*n* voxel section is 16³ voxels of 2ⁿ blocks each. Level 1 is
//! built from the 8 world sections it covers (2 × 2 × 2), level *n* from the
//! 8 level-*n − 1* sections it covers. Both steps are the same function,
//! [`mip`]: a voxel becomes one state chosen from the 2³ voxels (or blocks)
//! under it.
//!
//! [`mip`] and [`mip_voxel`] are **the reference implementation** used to
//! measure the design for the ADR (`lod` example `voxel_lod_size`), written
//! for clarity, not speed. [`mip_into`] is the optimized one (part 2): the
//! same result (tests compare them on random and generated terrain), no
//! allocation, classes from a [`ClassTable`], and whole missing or uniform
//! children done in one step.
//!
//! The engine does not know blocks: the caller classifies each state
//! ([`VoxelClass`], from the registry's `opaque` flag and render layer).

use world::{BlockStateId, SECTION_VOLUME};

/// Edge of a section in voxels.
pub const EDGE: usize = 16;

/// Highest voxel level (16 blocks per voxel; a section covers 256³ blocks).
pub const MAX_VOXEL_LEVEL: u8 = 4;

/// What the mip rule needs to know about a state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VoxelClass {
    /// Nothing (air).
    Air,
    /// Drawn blended (water).
    Blended,
    /// Alpha-tested, see-through (leaves, glass).
    Cutout,
    /// Full and opaque (stone, dirt, logs).
    Opaque,
}

/// The rule's thresholds, out of the 8 children of a voxel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MipRule {
    /// Opaque children that make a level-1 voxel opaque. 2 keeps a
    /// one-block tree trunk or pillar (2 of 8) at level 1.
    pub l1_opaque: u8,
    /// Opaque children that make a voxel of level 2 and above opaque. 4
    /// (half) keeps one-voxel walls and floors but lets single voxels and
    /// trunks go, so thin things do not swell to 2ⁿ blocks.
    pub opaque: u8,
    /// Non-air children that make any voxel non-air when it is not opaque.
    pub filled: u8,
}

impl MipRule {
    /// The rule proposed by ADR-0023.
    pub const PROPOSED: Self = Self {
        l1_opaque: 2,
        opaque: 4,
        filled: 4,
    };
}

/// Index of `(x, y, z)` in a section (the world's order: y, then z, then x).
#[inline]
#[must_use]
pub const fn index(x: usize, y: usize, z: usize) -> usize {
    (y * EDGE + z) * EDGE + x
}

/// The child (0..8) a voxel of the parent lies in: `(cy * 2 + cz) * 2 + cx`.
#[inline]
#[must_use]
pub const fn child_of(x: usize, y: usize, z: usize) -> usize {
    ((y >> 3) * 2 + (z >> 3)) * 2 + (x >> 3)
}

/// The most frequent state among `states`, preferring those in the upper
/// half (`top`) when it has any: a grass hill stays grass, not the dirt
/// under it. Ties go to the first in order (deterministic).
fn dominant(states: &[BlockStateId], top: &[BlockStateId]) -> BlockStateId {
    let pool = if top.is_empty() { states } else { top };
    let mut best = pool[0];
    let mut best_n = 0;
    for &s in pool {
        let n = pool.iter().filter(|&&t| t == s).count();
        if n > best_n {
            best = s;
            best_n = n;
        }
    }
    best
}

/// One voxel from its 8 children, in `(dy, dz, dx)` order (the lower four
/// first).
#[must_use]
pub fn mip_voxel(
    children: &[BlockStateId; 8],
    level: u8,
    rule: MipRule,
    class: &impl Fn(BlockStateId) -> VoxelClass,
) -> BlockStateId {
    let of = |c: VoxelClass| -> (Vec<BlockStateId>, Vec<BlockStateId>) {
        let all: Vec<BlockStateId> = children
            .iter()
            .copied()
            .filter(|&s| class(s) == c)
            .collect();
        let top: Vec<BlockStateId> = children[4..]
            .iter()
            .copied()
            .filter(|&s| class(s) == c)
            .collect();
        (all, top)
    };
    let (opaque, opaque_top) = of(VoxelClass::Opaque);
    let threshold = if level <= 1 {
        rule.l1_opaque
    } else {
        rule.opaque
    };
    if opaque.len() >= usize::from(threshold) {
        return dominant(&opaque, &opaque_top);
    }
    let (cutout, cutout_top) = of(VoxelClass::Cutout);
    let (blended, blended_top) = of(VoxelClass::Blended);
    if opaque.len() + cutout.len() + blended.len() < usize::from(rule.filled) {
        return BlockStateId::AIR;
    }
    // Filled but not opaque: the class with the most children; ties go to
    // opaque, then cut-out, then blended (the order a viewer notices).
    let mut best = (&opaque, &opaque_top);
    for c in [(&cutout, &cutout_top), (&blended, &blended_top)] {
        if c.0.len() > best.0.len() {
            best = c;
        }
    }
    dominant(best.0, best.1)
}

/// A section of the next level from the 8 sections under it, in
/// [`child_of`] order; `None` is all air. `level` is the level of the
/// result (1: the children are world sections).
#[must_use]
pub fn mip(
    children: [Option<&[BlockStateId; SECTION_VOLUME]>; 8],
    level: u8,
    rule: MipRule,
    class: &impl Fn(BlockStateId) -> VoxelClass,
) -> Box<[BlockStateId; SECTION_VOLUME]> {
    let mut out = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
    let mut cube = [BlockStateId::AIR; 8];
    for y in 0..EDGE {
        for z in 0..EDGE {
            for x in 0..EDGE {
                let Some(child) = children[child_of(x, y, z)] else {
                    continue;
                };
                let (bx, by, bz) = ((x & 7) * 2, (y & 7) * 2, (z & 7) * 2);
                for dy in 0..2 {
                    for dz in 0..2 {
                        for dx in 0..2 {
                            cube[(dy * 2 + dz) * 2 + dx] = child[index(bx + dx, by + dy, bz + dz)];
                        }
                    }
                }
                out[index(x, y, z)] = mip_voxel(&cube, level, rule, class);
            }
        }
    }
    out
}

/// Recomputes the one voxel of `parent` that covers voxel `(x, y, z)` of
/// child `child` (the voxel an edit changed), and returns where it is in
/// `parent` and whether it changed. An edit changes one voxel per level, so
/// keeping a pyramid current costs one call per level instead of a whole
/// [`mip`] per level.
pub fn remip_at(
    parent: &mut [BlockStateId; SECTION_VOLUME],
    children: [Option<&[BlockStateId; SECTION_VOLUME]>; 8],
    child: usize,
    (x, y, z): (usize, usize, usize),
    level: u8,
    rule: MipRule,
    class: &impl Fn(BlockStateId) -> VoxelClass,
) -> ((usize, usize, usize), bool) {
    let (cx, cz, cy) = (child & 1, (child >> 1) & 1, child >> 2);
    let (px, py, pz) = (cx * 8 + x / 2, cy * 8 + y / 2, cz * 8 + z / 2);
    let mut cube = [BlockStateId::AIR; 8];
    if let Some(c) = children[child] {
        let (bx, by, bz) = (x & !1, y & !1, z & !1);
        for dy in 0..2 {
            for dz in 0..2 {
                for dx in 0..2 {
                    cube[(dy * 2 + dz) * 2 + dx] = c[index(bx + dx, by + dy, bz + dz)];
                }
            }
        }
    }
    let v = mip_voxel(&cube, level, rule, class);
    let i = index(px, py, pz);
    let changed = parent[i] != v;
    parent[i] = v;
    ((px, py, pz), changed)
}

/// The class of every state, looked up by id: the input of the optimized
/// [`mip_into`]. Built once per registry.
#[derive(Clone, Debug)]
pub struct ClassTable {
    classes: Vec<VoxelClass>,
}

impl ClassTable {
    /// Classes of the states `0..states` from `class`. Ids past the table
    /// count as [`VoxelClass::Opaque`] (a registry never hands them out).
    #[must_use]
    pub fn from_fn(states: usize, class: impl Fn(BlockStateId) -> VoxelClass) -> Self {
        let states = states.min(usize::from(u16::MAX) + 1);
        let classes = (0..states)
            .map(|i| class(BlockStateId(u16::try_from(i).unwrap_or(u16::MAX))))
            .collect();
        Self { classes }
    }

    /// The class of `s`.
    #[inline]
    #[must_use]
    pub fn get(&self, s: BlockStateId) -> VoxelClass {
        self.classes
            .get(usize::from(s.0))
            .copied()
            .unwrap_or(VoxelClass::Opaque)
    }
}

/// Index of a class in the per-class counters of [`pick`].
#[inline]
const fn slot(c: VoxelClass) -> usize {
    match c {
        VoxelClass::Air => 0,
        VoxelClass::Blended => 1,
        VoxelClass::Cutout => 2,
        VoxelClass::Opaque => 3,
    }
}

/// [`mip_voxel`] without allocation: counters per class instead of lists.
/// Same result for every rule with non-zero thresholds.
#[inline]
fn pick(cube: &[BlockStateId; 8], table: &ClassTable, threshold: u8, filled: u8) -> BlockStateId {
    let first = cube[0];
    if cube.iter().all(|&s| s == first) {
        return match table.get(first) {
            VoxelClass::Air => BlockStateId::AIR,
            VoxelClass::Opaque if 8 >= threshold => first,
            _ if 8 >= filled => first,
            _ => BlockStateId::AIR,
        };
    }
    let mut cls = [0u8; 8];
    let mut n = [0u8; 4];
    let mut top = [0u8; 4];
    for (i, &s) in cube.iter().enumerate() {
        let c = slot(table.get(s));
        cls[i] = c as u8;
        n[c] += 1;
        if i >= 4 {
            top[c] += 1;
        }
    }
    const OPAQUE: usize = 3;
    let chosen = if n[OPAQUE] >= threshold {
        OPAQUE
    } else {
        if n[1] + n[2] + n[3] < filled {
            return BlockStateId::AIR;
        }
        // Ties: opaque, then cut-out, then blended (as in `mip_voxel`).
        let mut best = OPAQUE;
        for c in [2, 1] {
            if n[c] > n[best] {
                best = c;
            }
        }
        best
    };
    // The most frequent state of the chosen class, in the upper four when
    // they hold any; ties go to the first in order.
    let start = if top[chosen] > 0 { 4 } else { 0 };
    let mut best = BlockStateId::AIR;
    let mut best_n = 0;
    for i in start..8 {
        if usize::from(cls[i]) != chosen {
            continue;
        }
        let s = cube[i];
        let k = cube[start..].iter().filter(|&&t| t == s).count();
        if k > best_n {
            best = s;
            best_n = k;
        }
    }
    best
}

/// The optimized [`mip`]: writes the section of `level` built from the 8
/// sections under it into `out`, with the same result as [`mip`]. A missing
/// child gives air and a uniform child one [`pick`] for its 512 voxels.
pub fn mip_into(
    out: &mut [BlockStateId; SECTION_VOLUME],
    children: [Option<&[BlockStateId; SECTION_VOLUME]>; 8],
    level: u8,
    rule: MipRule,
    table: &ClassTable,
) {
    for (c, child) in children.into_iter().enumerate() {
        mip_octant(out, child, c, level, rule, table);
    }
}

/// One eighth of [`mip_into`]: the 8³ voxels of `out` that child `c` (in
/// [`child_of`] order) covers, from that child alone (`None`: air). A
/// voxel depends only on the child under it, so a changed child needs only
/// its own octant redone (the pyramid's incremental build, ADR-0023).
pub fn mip_octant(
    out: &mut [BlockStateId; SECTION_VOLUME],
    child: Option<&[BlockStateId; SECTION_VOLUME]>,
    c: usize,
    level: u8,
    rule: MipRule,
    table: &ClassTable,
) {
    let threshold = if level <= 1 {
        rule.l1_opaque
    } else {
        rule.opaque
    };
    const HALF: usize = EDGE / 2;
    let (ox, oz, oy) = ((c & 1) * HALF, ((c >> 1) & 1) * HALF, ((c >> 2) & 1) * HALF);
    let uniform = match child {
        None => Some(BlockStateId::AIR),
        Some(g) => {
            let s = g[0];
            g.iter()
                .all(|&t| t == s)
                .then(|| pick(&[s; 8], table, threshold, rule.filled))
        }
    };
    if let Some(v) = uniform {
        for y in 0..HALF {
            for z in 0..HALF {
                let i = index(ox, oy + y, oz + z);
                out[i..i + HALF].fill(v);
            }
        }
        return;
    }
    let Some(g) = child else {
        return;
    };
    for y in 0..HALF {
        for z in 0..HALF {
            let (r0, r1) = (index(0, 2 * y, 2 * z), index(0, 2 * y, 2 * z + 1));
            let (r2, r3) = (index(0, 2 * y + 1, 2 * z), index(0, 2 * y + 1, 2 * z + 1));
            let row = index(ox, oy + y, oz + z);
            for x in 0..HALF {
                let bx = 2 * x;
                let cube = [
                    g[r0 + bx],
                    g[r0 + bx + 1],
                    g[r1 + bx],
                    g[r1 + bx + 1],
                    g[r2 + bx],
                    g[r2 + bx + 1],
                    g[r3 + bx],
                    g[r3 + bx + 1],
                ];
                out[row + x] = pick(&cube, table, threshold, rule.filled);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AIR: BlockStateId = BlockStateId::AIR;
    const STONE: BlockStateId = BlockStateId(1);
    const DIRT: BlockStateId = BlockStateId(2);
    const GRASS: BlockStateId = BlockStateId(3);
    const WATER: BlockStateId = BlockStateId(4);
    const LEAVES: BlockStateId = BlockStateId(5);
    const LOG: BlockStateId = BlockStateId(6);

    fn class(s: BlockStateId) -> VoxelClass {
        match s {
            AIR => VoxelClass::Air,
            WATER => VoxelClass::Blended,
            LEAVES => VoxelClass::Cutout,
            _ => VoxelClass::Opaque,
        }
    }

    type Grid = Box<[BlockStateId; SECTION_VOLUME]>;

    /// A 32³ world (8 sections) from a function of block position.
    fn world(mut f: impl FnMut(usize, usize, usize) -> BlockStateId) -> Vec<Grid> {
        (0..8)
            .map(|c| {
                let (ox, oz, oy) = ((c & 1) * 16, ((c >> 1) & 1) * 16, (c >> 2) * 16);
                let mut g = Box::new([AIR; SECTION_VOLUME]);
                for y in 0..16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            g[index(x, y, z)] = f(ox + x, oy + y, oz + z);
                        }
                    }
                }
                g
            })
            .collect()
    }

    fn l1(f: impl Fn(usize, usize, usize) -> BlockStateId) -> Grid {
        let w = world(f);
        let children: [Option<&[BlockStateId; SECTION_VOLUME]>; 8] =
            std::array::from_fn(|i| Some(&*w[i]));
        mip(children, 1, MipRule::PROPOSED, &class)
    }

    /// Level 2 of a 32³ world: its level-1 section in child 0, air elsewhere.
    fn l2_of(l1: &Grid) -> Grid {
        let mut children: [Option<&[BlockStateId; SECTION_VOLUME]>; 8] = [None; 8];
        children[0] = Some(&**l1);
        mip(children, 2, MipRule::PROPOSED, &class)
    }

    fn count(g: &Grid, s: BlockStateId) -> usize {
        g.iter().filter(|&&v| v == s).count()
    }

    #[test]
    fn child_order_matches_the_world_layout() {
        // The voxel at (8, 0, 0) of the parent lies in the child that is
        // one section along x.
        assert_eq!(child_of(8, 0, 0), 1);
        assert_eq!(child_of(0, 0, 8), 2);
        assert_eq!(child_of(0, 8, 0), 4);
        let l = l1(|x, _, _| if x >= 16 { STONE } else { AIR });
        assert_eq!(l[index(8, 0, 0)], STONE);
        assert_eq!(l[index(7, 0, 0)], AIR);
    }

    #[test]
    fn uniform_and_empty() {
        assert_eq!(count(&l1(|_, _, _| STONE), STONE), SECTION_VOLUME);
        assert_eq!(count(&l1(|_, _, _| AIR), AIR), SECTION_VOLUME);
    }

    #[test]
    fn a_one_block_wall_survives_every_level() {
        // A wall one block thick at x = 13, full height and depth.
        let w = l1(|x, _, _| if x == 13 { STONE } else { AIR });
        assert_eq!(count(&w, STONE), 16 * 16, "one voxel thick at level 1");
        let w2 = l2_of(&w);
        assert_eq!(
            count(&w2, STONE),
            8 * 8,
            "and at level 2 (half of the parent is filled)"
        );
    }

    #[test]
    fn a_trunk_survives_level_1_only() {
        // A one-block log column at (5, *, 9).
        let w = l1(|x, _, z| if (x, z) == (5, 9) { LOG } else { AIR });
        assert_eq!(count(&w, LOG), 16, "2 of 8 at level 1");
        assert_eq!(
            count(&l2_of(&w), LOG),
            0,
            "gone at level 2, not 4 blocks wide"
        );
    }

    #[test]
    fn a_floating_block_goes() {
        let w = l1(|x, y, z| if (x, y, z) == (3, 20, 3) { STONE } else { AIR });
        assert_eq!(count(&w, STONE), 0);
    }

    #[test]
    fn an_overhang_keeps_the_air_under_it() {
        // Ground up to y = 7, a ledge at y = 20..24 over x < 16, air between.
        let w = l1(|x, y, _| {
            if y < 8 || (x < 16 && (20..24).contains(&y)) {
                STONE
            } else {
                AIR
            }
        });
        for vy in 0..16 {
            let expect = vy < 4 || (10..12).contains(&vy);
            assert_eq!(
                w[index(2, vy, 5)] == STONE,
                expect,
                "under the ledge, y {vy}"
            );
        }
        assert_eq!(w[index(12, 10, 5)], AIR, "no ledge beyond x 16");
    }

    #[test]
    fn grass_stays_on_top_of_dirt() {
        // Dirt up to y = 9, grass at y = 10, air above: the voxel with
        // y 10..12 holds grass above air, the one below grass and dirt.
        let w = l1(|_, y, _| match y {
            0..=9 => DIRT,
            10 => GRASS,
            _ => AIR,
        });
        assert_eq!(
            w[index(4, 5, 4)],
            GRASS,
            "grass over air: 4 of 8, top layer"
        );
        assert_eq!(w[index(4, 4, 4)], DIRT);
        // A hill top where grass is the upper layer over dirt.
        let w = l1(|_, y, _| match y {
            0..=8 => DIRT,
            9 => GRASS,
            _ => AIR,
        });
        assert_eq!(
            w[index(4, 4, 4)],
            GRASS,
            "the top layer wins over the dirt under it"
        );
    }

    #[test]
    fn a_water_surface_stays_water() {
        // Stone floor to y = 3, water y 4..=13, air above.
        let w = l1(|_, y, _| match y {
            0..=3 => STONE,
            4..=13 => WATER,
            _ => AIR,
        });
        assert_eq!(w[index(1, 1, 1)], STONE);
        assert_eq!(w[index(1, 2, 1)], WATER);
        assert_eq!(w[index(1, 6, 1)], WATER, "the top water layer (y 12, 13)");
        assert_eq!(w[index(1, 7, 1)], AIR);
    }

    #[test]
    fn a_canopy_stays_leaves() {
        // A leaves slab two blocks thick: cut-out, filled 8 of 8.
        let w = l1(|_, y, _| if (20..22).contains(&y) { LEAVES } else { AIR });
        assert_eq!(count(&w, LEAVES), 16 * 16);
        // Sparse leaves (one in four of a layer) go.
        let w = l1(|x, y, z| {
            if y == 20 && x % 2 == 0 && z % 2 == 0 {
                LEAVES
            } else {
                AIR
            }
        });
        assert_eq!(count(&w, LEAVES), 0);
    }

    fn children(w: &[Grid]) -> [Option<&[BlockStateId; SECTION_VOLUME]>; 8] {
        std::array::from_fn(|i| Some(&*w[i]))
    }

    #[test]
    fn remip_at_matches_a_full_mip_after_edits() {
        let mut w = world(|x, y, z| match (x * 7 + y * 3 + z * 5) % 11 {
            0..=4 => STONE,
            5 => WATER,
            6 => LEAVES,
            _ => AIR,
        });
        let mut parent = mip(children(&w), 1, MipRule::PROPOSED, &class);
        let mut seed = 3u32;
        for _ in 0..500 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let c = (seed >> 8) as usize % 8;
            let (x, y, z) = (
                (seed >> 12) as usize % 16,
                (seed >> 16) as usize % 16,
                (seed >> 20) as usize % 16,
            );
            w[c][index(x, y, z)] = [AIR, STONE, WATER, LEAVES][(seed >> 24) as usize % 4];
            remip_at(
                &mut parent,
                children(&w),
                c,
                (x, y, z),
                1,
                MipRule::PROPOSED,
                &class,
            );
        }
        assert_eq!(parent, mip(children(&w), 1, MipRule::PROPOSED, &class));
    }

    fn table() -> ClassTable {
        ClassTable::from_fn(8, class)
    }

    fn fast(children: [Option<&[BlockStateId; SECTION_VOLUME]>; 8], level: u8) -> Grid {
        let mut out = Box::new([GRASS; SECTION_VOLUME]);
        mip_into(&mut out, children, level, MipRule::PROPOSED, &table());
        out
    }

    #[test]
    fn class_table_matches_the_function() {
        let t = table();
        for id in 0..8 {
            assert_eq!(t.get(BlockStateId(id)), class(BlockStateId(id)));
        }
        assert_eq!(t.get(BlockStateId(900)), VoxelClass::Opaque);
    }

    #[test]
    fn optimized_mip_matches_the_reference_on_random_worlds() {
        let states = [AIR, STONE, DIRT, GRASS, WATER, LEAVES, LOG];
        let mut seed = 17u32;
        for round in 0..40 {
            // Some rounds are sparse (mostly air), some dense, some few states.
            let spread = 2 + round % 6;
            let mut w = world(|_, _, _| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                states[(seed >> 16) as usize % spread]
            });
            // Uniform and missing children take the fast paths.
            w[3].fill(STONE);
            w[5].fill(WATER);
            let mut kids = children(&w);
            if round % 3 == 0 {
                kids[6] = None;
            }
            for level in 1..=MAX_VOXEL_LEVEL {
                assert_eq!(
                    fast(kids, level),
                    mip(kids, level, MipRule::PROPOSED, &class),
                    "round {round}, level {level}"
                );
            }
        }
    }

    #[test]
    fn optimized_mip_matches_the_reference_on_shapes() {
        type Shape = fn(usize, usize, usize) -> BlockStateId;
        let shapes: [Shape; 6] = [
            |x, _, _| if x == 13 { STONE } else { AIR },
            |x, _, z| if (x, z) == (5, 9) { LOG } else { AIR },
            |x, y, _| {
                if y < 8 || (x < 16 && (20..24).contains(&y)) {
                    STONE
                } else {
                    AIR
                }
            },
            |_, y, _| match y {
                0..=8 => DIRT,
                9 => GRASS,
                _ => AIR,
            },
            |_, y, _| match y {
                0..=3 => STONE,
                4..=13 => WATER,
                _ => AIR,
            },
            |x, y, z| {
                if y == 20 && x % 2 == 0 && z % 2 == 0 {
                    LEAVES
                } else {
                    AIR
                }
            },
        ];
        for (n, f) in shapes.into_iter().enumerate() {
            let w = world(f);
            let reference = mip(children(&w), 1, MipRule::PROPOSED, &class);
            assert_eq!(fast(children(&w), 1), reference, "shape {n}, level 1");
            let mut up: [Option<&[BlockStateId; SECTION_VOLUME]>; 8] = [None; 8];
            up[0] = Some(&*reference);
            assert_eq!(
                fast(up, 2),
                mip(up, 2, MipRule::PROPOSED, &class),
                "shape {n}, level 2"
            );
        }
    }
}
