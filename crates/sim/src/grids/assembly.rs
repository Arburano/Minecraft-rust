//! Turning world blocks into grids and back, and splitting grids
//! (T4-04, `moving-structures.md` "Assembly and disassembly"). Plain data:
//! the server applies the block changes.

use std::collections::{BTreeSet, VecDeque};

use glam::{DVec3, IVec3, Quat};
use world::coords::BlockPos;
use world::{BlockStateId, Registry};

use super::{Grid, GridError, GridId, GridPose, GridVelocity, cell_of_index};

/// The six face neighbours.
const FACES: [[i32; 3]; 6] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [0, 0, 1],
    [0, 0, -1],
];

/// Why blocks could not be assembled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AssemblyError {
    /// The seed is air, a fluid, or refused by the glue rule.
    #[error("the seed block cannot be assembled")]
    Seed,
    /// More connected blocks than a grid may hold.
    #[error("more than {0} connected blocks")]
    TooLarge(u32),
    /// The structure reaches blocks that are not loaded.
    #[error("the structure reaches unloaded terrain at {0:?}")]
    NotLoaded(BlockPos),
}

/// The blocks a grid is made of: face-connected from `seed`, not air or
/// fluid, and accepted by `glue`. `get` returns `None` for unloaded
/// positions (outside the world's height is air). At most `max` blocks.
pub fn flood_fill(
    seed: BlockPos,
    max: u32,
    registry: &Registry,
    get: impl Fn(BlockPos) -> Option<BlockStateId>,
    glue: impl Fn(BlockStateId) -> bool,
) -> Result<Vec<(BlockPos, BlockStateId)>, AssemblyError> {
    let takes = |s: BlockStateId| s != BlockStateId::AIR && !registry.physics(s).fluid && glue(s);
    let first = get(seed).ok_or(AssemblyError::NotLoaded(seed))?;
    if !takes(first) {
        return Err(AssemblyError::Seed);
    }
    let key = |p: BlockPos| [p.y, p.z, p.x];
    let mut seen: BTreeSet<[i32; 3]> = BTreeSet::from([key(seed)]);
    let mut out = vec![(seed, first)];
    let mut next = 0;
    while next < out.len() {
        let (p, _) = out[next];
        next += 1;
        for [dx, dy, dz] in FACES {
            let n = BlockPos::new(p.x + dx, p.y + dy, p.z + dz);
            if seen.contains(&key(n)) {
                continue;
            }
            let state = get(n).ok_or(AssemblyError::NotLoaded(n))?;
            if takes(state) {
                if out.len() as u64 >= u64::from(max) {
                    return Err(AssemblyError::TooLarge(max));
                }
                seen.insert(key(n));
                out.push((n, state));
            }
        }
    }
    Ok(out)
}

/// A grid of `cells` with `seed` as its local origin, standing where the
/// blocks were (id 0: the world assigns one).
pub fn build_grid(
    seed: BlockPos,
    cells: &[(BlockPos, BlockStateId)],
    registry: &Registry,
    max: u32,
) -> Result<Grid, GridError> {
    let mut grid = Grid::new(GridId(0));
    grid.set_max_blocks(max);
    for &(p, state) in cells {
        let local = BlockPos::new(p.x - seed.x, p.y - seed.y, p.z - seed.z);
        grid.set_block(local, state, registry)?;
    }
    grid.pose.position = DVec3::new(f64::from(seed.x), f64::from(seed.y), f64::from(seed.z));
    Ok(grid)
}

/// One of the 24 axis-aligned rotations, as the images of the x, y and z
/// axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Orientation {
    x: IVec3,
    y: IVec3,
    z: IVec3,
}

impl Orientation {
    /// All 24, the identity first.
    #[must_use]
    pub fn all() -> [Self; 24] {
        let axes = [
            IVec3::X,
            IVec3::Y,
            IVec3::Z,
            IVec3::NEG_X,
            IVec3::NEG_Y,
            IVec3::NEG_Z,
        ];
        let mut out = [Self {
            x: IVec3::X,
            y: IVec3::Y,
            z: IVec3::Z,
        }; 24];
        let mut n = 0;
        for x in axes {
            for y in axes {
                if x.dot(y) != 0 {
                    continue;
                }
                // Right-handed: z = x × y, so no mirrored set.
                out[n] = Self {
                    x,
                    y,
                    z: x.cross(y),
                };
                n += 1;
            }
        }
        // Identity first: x = X, y = Y was generated first.
        debug_assert_eq!(n, 24);
        out
    }

    /// The rotation nearest to `q`.
    #[must_use]
    pub fn nearest(q: Quat) -> Self {
        let (qx, qy, qz) = (q * glam::Vec3::X, q * glam::Vec3::Y, q * glam::Vec3::Z);
        // The closest rotation has the largest trace of Rᵀ·Q.
        let score =
            |o: &Self| o.x.as_vec3().dot(qx) + o.y.as_vec3().dot(qy) + o.z.as_vec3().dot(qz);
        let all = Self::all();
        let mut best = all[0];
        for o in all {
            if score(&o) > score(&best) {
                best = o;
            }
        }
        best
    }

    /// A rotated integer vector.
    #[must_use]
    pub fn rotate(&self, v: IVec3) -> IVec3 {
        self.x * v.x + self.y * v.y + self.z * v.z
    }
}

/// Where each block of a grid goes when it is taken apart: the rotation is
/// snapped to the nearest of the 24 and the position to the block grid,
/// keeping the center of mass where it is. Block states are placed as they
/// are (the engine has no facing states yet).
#[must_use]
pub fn disassembly_cells(grid: &Grid) -> Vec<(BlockPos, BlockStateId)> {
    let o = Orientation::nearest(grid.pose.rotation);
    let center = grid.mass().props().map_or(DVec3::ZERO, |p| p.center);
    let rotated = o.x.as_dvec3() * center.x + o.y.as_dvec3() * center.y + o.z.as_dvec3() * center.z;
    let origin = (grid.pose.to_world(center) - rotated).round().as_ivec3();
    let mut out = Vec::with_capacity(grid.block_count() as usize);
    for (l, state) in local_blocks(grid) {
        // The doubled cell center is odd on every axis, also after turning.
        let c = o.rotate(l * 2 + IVec3::ONE);
        let cell = origin + (c - IVec3::ONE) / 2;
        out.push((BlockPos::new(cell.x, cell.y, cell.z), state));
    }
    out
}

/// Every block of a grid in local coordinates.
fn local_blocks(grid: &Grid) -> impl Iterator<Item = (IVec3, BlockStateId)> + '_ {
    grid.sections().flat_map(|(s, section)| {
        let base = IVec3::new(s.x, s.y, s.z) * 16;
        (0..world::SECTION_VOLUME).filter_map(move |i| {
            let state = section.blocks.get(i);
            let (x, y, z) = cell_of_index(i);
            (state != BlockStateId::AIR).then(|| (base + IVec3::new(x, y, z), state))
        })
    })
}

fn solid(grid: &Grid, p: IVec3) -> bool {
    grid.block(BlockPos::new(p.x, p.y, p.z)) != BlockStateId::AIR
}

/// Whether the blocks around the `removed` cells still reach each other
/// (then the grid did not split). Stops as soon as they all do.
#[must_use]
pub fn still_connected(grid: &Grid, removed: &[BlockPos]) -> bool {
    let mut wanted: BTreeSet<[i32; 3]> = BTreeSet::new();
    for r in removed {
        for f in FACES {
            let n = IVec3::new(r.x, r.y, r.z) + IVec3::from_array(f);
            if solid(grid, n) {
                wanted.insert(n.to_array());
            }
        }
    }
    let Some(start) = wanted.pop_first() else {
        return true;
    };
    let mut seen = BTreeSet::from([start]);
    let mut queue = VecDeque::from([IVec3::from_array(start)]);
    while let Some(p) = queue.pop_front() {
        if wanted.is_empty() {
            return true;
        }
        for f in FACES {
            let n = p + IVec3::from_array(f);
            if solid(grid, n) && seen.insert(n.to_array()) {
                wanted.remove(&n.to_array());
                queue.push_back(n);
            }
        }
    }
    wanted.is_empty()
}

/// The face-connected parts of a grid, the largest first (the reference for
/// [`still_connected`]).
#[must_use]
pub fn components(grid: &Grid) -> Vec<Vec<BlockPos>> {
    let mut left: BTreeSet<[i32; 3]> = local_blocks(grid).map(|(p, _)| p.to_array()).collect();
    let mut out = Vec::new();
    while let Some(start) = left.pop_first() {
        let mut part = vec![IVec3::from_array(start)];
        let mut next = 0;
        while next < part.len() {
            let p = part[next];
            next += 1;
            for f in FACES {
                let n = p + IVec3::from_array(f);
                if left.remove(&n.to_array()) {
                    part.push(n);
                }
            }
        }
        out.push(part.iter().map(|p| BlockPos::new(p.x, p.y, p.z)).collect());
    }
    // Stable: equal sizes stay in position order.
    out.sort_by_key(|p: &Vec<BlockPos>| std::cmp::Reverse(p.len()));
    out
}

/// After `removed` blocks were taken out of `grid`: splits it if it fell
/// apart. The largest part stays in `grid`; the others are returned as new
/// grids (id 0) in the same frame, each moving as that point of the parent
/// moved.
pub fn split(
    grid: &mut Grid,
    removed: &[BlockPos],
    registry: &Registry,
) -> Result<Vec<Grid>, GridError> {
    if still_connected(grid, removed) {
        return Ok(Vec::new());
    }
    let parts = components(grid);
    let parent_center = center_world(grid);
    let (pose, velocity): (GridPose, GridVelocity) = (grid.pose, grid.velocity);
    let mut out = Vec::new();
    for part in parts.iter().skip(1) {
        let mut child = Grid::new(GridId(0));
        child.set_max_blocks(grid.max_blocks);
        for &p in part {
            let state = grid.set_block(p, BlockStateId::AIR, registry)?;
            child.set_block(p, state, registry)?;
        }
        child.pose = pose;
        out.push(child);
    }
    for child in &mut out {
        let arm = (center_world(child) - parent_center).as_vec3();
        child.velocity = GridVelocity {
            linear: velocity.linear + velocity.angular.cross(arm),
            angular: velocity.angular,
        };
    }
    let arm = (center_world(grid) - parent_center).as_vec3();
    grid.velocity.linear = velocity.linear + velocity.angular.cross(arm);
    Ok(out)
}

fn center_world(grid: &Grid) -> DVec3 {
    let c = grid.mass().props().map_or(DVec3::ZERO, |p| p.center);
    grid.pose.to_world(c)
}

// Test setup only: nothing here has to agree across platforms (T1-68).
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::super::tests::registry;
    use super::*;
    use glam::Vec3;
    use std::collections::HashMap;

    #[test]
    fn flood_fill_follows_faces_glue_and_limits() {
        let reg = registry();
        let id = |n: &str| reg.state_id(n).expect("block");
        let (stone, heavy, water) = (id("t:stone"), id("t:heavy"), id("t:water"));
        let mut w: HashMap<BlockPos, BlockStateId> = HashMap::new();
        for x in 0..5 {
            w.insert(BlockPos::new(x, 10, 0), stone);
        }
        w.insert(BlockPos::new(2, 11, 0), heavy);
        w.insert(BlockPos::new(2, 9, 0), water);
        w.insert(BlockPos::new(6, 10, 0), stone); // a gap at x = 5
        w.insert(BlockPos::new(1, 11, 1), stone); // only an edge contact
        let get = |p: BlockPos| Some(w.get(&p).copied().unwrap_or(BlockStateId::AIR));
        let seed = BlockPos::new(0, 10, 0);
        let all = flood_fill(seed, 100, &reg, get, |_| true).expect("fill");
        assert_eq!(all.len(), 6);
        let only_stone = flood_fill(seed, 100, &reg, get, |s| s == stone).expect("fill");
        assert_eq!(only_stone.len(), 5);
        assert_eq!(
            flood_fill(seed, 5, &reg, get, |_| true),
            Err(AssemblyError::TooLarge(5))
        );
        assert_eq!(
            flood_fill(BlockPos::new(2, 9, 0), 100, &reg, get, |_| true),
            Err(AssemblyError::Seed)
        );
        let unloaded = |p: BlockPos| (p.x < 3).then(|| get(p).unwrap_or(BlockStateId::AIR));
        assert!(matches!(
            flood_fill(seed, 100, &reg, unloaded, |_| true),
            Err(AssemblyError::NotLoaded(_))
        ));
    }

    #[test]
    fn assembly_then_disassembly_gives_the_same_cells() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let seed = BlockPos::new(-7, 40, 19);
        let cells: Vec<_> = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (1, 1, -1), (-20, 0, 0)]
            .iter()
            .map(|&(x, y, z)| (BlockPos::new(seed.x + x, seed.y + y, seed.z + z), stone))
            .collect();
        let grid = build_grid(seed, &cells, &reg, 100).expect("grid");
        let mut back = disassembly_cells(&grid);
        let mut want = cells.clone();
        let key = |c: &(BlockPos, BlockStateId)| (c.0.x, c.0.y, c.0.z);
        back.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(back, want);
    }

    #[test]
    fn orientations_are_24_rotations_and_snap_small_tilts() {
        let all = Orientation::all();
        for (i, a) in all.iter().enumerate() {
            assert!(all.iter().skip(i + 1).all(|b| b != a));
        }
        assert_eq!(Orientation::nearest(Quat::IDENTITY), all[0]);
        let quarter = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2 + 0.2);
        let o = Orientation::nearest(quarter);
        assert_eq!(o.rotate(IVec3::X), IVec3::NEG_Z);
        assert_eq!(o.rotate(IVec3::Y), IVec3::Y);
    }

    #[test]
    fn a_turned_grid_disassembles_into_distinct_cells() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let cells: Vec<_> = (0..6).map(|x| (BlockPos::new(x, 0, 0), stone)).collect();
        let mut grid = build_grid(BlockPos::new(0, 0, 0), &cells, &reg, 100).expect("grid");
        for o in [
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Quat::from_rotation_x(3.0),
            Quat::from_rotation_y(-1.5) * Quat::from_rotation_x(1.6),
        ] {
            grid.pose.rotation = o;
            let out = disassembly_cells(&grid);
            let distinct: BTreeSet<_> = out.iter().map(|(p, _)| (p.x, p.y, p.z)).collect();
            assert_eq!(distinct.len(), 6, "{o:?}");
            // The center of mass stays within a block.
            let mean = out
                .iter()
                .map(|(p, _)| DVec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z)) + 0.5)
                .sum::<DVec3>()
                / 6.0;
            assert!((mean - center_world(&grid)).length() < 1.0, "{o:?} {mean}");
        }
    }

    #[test]
    fn a_cut_grid_splits_and_parts_keep_moving() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let cells: Vec<_> = (0..9).map(|x| (BlockPos::new(x, 0, 0), stone)).collect();
        let mut grid = build_grid(BlockPos::new(0, 0, 0), &cells, &reg, 100).expect("grid");
        grid.velocity = GridVelocity {
            linear: Vec3::new(1.0, 0.0, 0.0),
            angular: Vec3::new(0.0, 1.0, 0.0),
        };
        let cut = BlockPos::new(3, 0, 0);
        grid.set_block(cut, BlockStateId::AIR, &reg).expect("cut");
        assert!(!still_connected(&grid, &[cut]));
        let parts = split(&mut grid, &[cut], &reg).expect("split");
        assert_eq!(parts.len(), 1);
        assert_eq!(grid.block_count(), 5);
        assert_eq!(parts[0].block_count(), 3);
        assert_eq!(parts[0].block(BlockPos::new(0, 0, 0)), stone);
        // Both halves turn about the old center: opposite z velocities.
        assert!(grid.velocity.linear.z * parts[0].velocity.linear.z < 0.0);
        assert_eq!(parts[0].velocity.angular, Vec3::new(0.0, 1.0, 0.0));
        // Cutting an end does not split.
        let end = BlockPos::new(8, 0, 0);
        grid.set_block(end, BlockStateId::AIR, &reg).expect("cut");
        assert!(split(&mut grid, &[end], &reg).expect("split").is_empty());
    }

    #[test]
    fn the_early_exit_check_agrees_with_full_components() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let mut rng = 0x9e37_79b9_u32;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };
        let mut checked = 0;
        for _ in 0..300 {
            let mut grid = Grid::new(GridId(1));
            for x in 0..4 {
                for y in 0..3 {
                    for z in 0..3 {
                        if next() % 3 != 0 {
                            grid.set_block(BlockPos::new(x, y, z), stone, &reg)
                                .expect("fits");
                        }
                    }
                }
            }
            if components(&grid).len() != 1 {
                continue;
            }
            let cut = BlockPos::new(
                (next() % 4) as i32,
                (next() % 3) as i32,
                (next() % 3) as i32,
            );
            grid.set_block(cut, BlockStateId::AIR, &reg).expect("cut");
            assert_eq!(still_connected(&grid, &[cut]), components(&grid).len() <= 1);
            checked += 1;
        }
        assert!(checked > 20, "{checked}");
    }
}
