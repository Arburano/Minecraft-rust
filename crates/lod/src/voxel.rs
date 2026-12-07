//! Voxel LOD sections: the mip rule (T1-59 part 1, ADR-0023 Proposed,
//! `docs/architecture/lod.md`, "Voxel LOD sections").
//!
//! A level-*n* voxel section is 16³ voxels of 2ⁿ blocks each. Level 1 is
//! built from the 8 world sections it covers (2 × 2 × 2), level *n* from the
//! 8 level-*n − 1* sections it covers. Both steps are the same function,
//! [`mip`]: a voxel becomes one state chosen from the 2³ voxels (or blocks)
//! under it.
//!
//! **This is the reference implementation** used to measure the design for
//! the ADR (`lod` example `voxel_lod_size`). It is written for clarity, not
//! speed; part 2 adds an optimized one checked against it.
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
    fn world(f: impl Fn(usize, usize, usize) -> BlockStateId) -> Vec<Grid> {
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
}
