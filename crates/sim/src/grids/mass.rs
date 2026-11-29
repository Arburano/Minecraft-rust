//! Mass properties of a grid, summed from its blocks (ADR-0019 §3).
//!
//! [`MassAccum`] keeps raw sums (mass, first and second moments, the blocks'
//! own inertia, buoyant volume and lift) so adding or removing one block is
//! O(1). The center of mass and the inertia tensor about it come out of the
//! sums with the parallel-axis theorem. [`MassAccum::reference`] sums every
//! block from scratch; the tests compare the two (rule 4).

use glam::{DMat3, DVec3};
use world::{BlockPhysics, BlockStateId, Registry, SECTION_VOLUME};

use super::{Grid, cell_of_index};

/// Running sums over a grid's blocks. Positions are block centers in the
/// grid's local frame (block `(x, y, z)` has its center at `(x+½, y+½, z+½)`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MassAccum {
    /// Σ m.
    pub mass: f64,
    /// Σ m·c.
    first: DVec3,
    /// Σ m·cᵢ·cⱼ, as xx, yy, zz, xy, xz, yz.
    second: [f64; 6],
    /// Σ m·k per axis: the blocks' own inertia about their centers.
    own: DVec3,
    /// Σ volume (buoyancy), m³.
    pub volume: f64,
    /// Σ lift.
    pub lift: f64,
    /// Σ lift·c.
    lift_first: DVec3,
    /// Solid blocks (mass > 0).
    pub solid: u32,
}

/// Derived mass properties in the grid's local frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MassProps {
    /// Total mass.
    pub mass: f64,
    /// Center of mass, local.
    pub center: DVec3,
    /// Inertia tensor about the center of mass, local axes.
    pub inertia: DMat3,
}

impl MassAccum {
    /// Adds (`sign = 1`) or removes (`sign = -1`) one block at local cell `c`.
    #[inline]
    pub fn apply(&mut self, cell: [i32; 3], p: &BlockPhysics, sign: f64) {
        let c = DVec3::new(
            f64::from(cell[0]) + 0.5,
            f64::from(cell[1]) + 0.5,
            f64::from(cell[2]) + 0.5,
        );
        let m = f64::from(p.mass) * sign;
        if p.is_solid() {
            self.mass += m;
            self.first += c * m;
            self.second[0] += m * c.x * c.x;
            self.second[1] += m * c.y * c.y;
            self.second[2] += m * c.z * c.z;
            self.second[3] += m * c.x * c.y;
            self.second[4] += m * c.x * c.z;
            self.second[5] += m * c.y * c.z;
            self.own += DVec3::new(
                f64::from(p.inertia[0]),
                f64::from(p.inertia[1]),
                f64::from(p.inertia[2]),
            ) * m;
            if sign > 0.0 {
                self.solid += 1;
            } else {
                self.solid = self.solid.saturating_sub(1);
            }
        }
        self.volume += f64::from(p.volume) * sign;
        let lift = f64::from(p.lift) * sign;
        self.lift += lift;
        self.lift_first += c * lift;
    }

    /// The derived properties; `None` for a grid without mass.
    #[must_use]
    pub fn props(&self) -> Option<MassProps> {
        if self.solid == 0 || self.mass <= 0.0 {
            return None;
        }
        let m = self.mass;
        let center = self.first / m;
        let s = &self.second;
        // Inertia about the local origin: own + Σ m(|c|²·I − c·cᵀ), then shifted
        // to the center of mass: − M(|C|²·I − C·Cᵀ).
        let ixx = self.own.x + s[1] + s[2] - m * (center.y * center.y + center.z * center.z);
        let iyy = self.own.y + s[0] + s[2] - m * (center.x * center.x + center.z * center.z);
        let izz = self.own.z + s[0] + s[1] - m * (center.x * center.x + center.y * center.y);
        let ixy = -s[3] + m * center.x * center.y;
        let ixz = -s[4] + m * center.x * center.z;
        let iyz = -s[5] + m * center.y * center.z;
        let inertia = DMat3::from_cols(
            DVec3::new(ixx, ixy, ixz),
            DVec3::new(ixy, iyy, iyz),
            DVec3::new(ixz, iyz, izz),
        );
        Some(MassProps {
            mass: m,
            center,
            inertia,
        })
    }

    /// The point lift acts at (local), if the grid has lift.
    #[must_use]
    pub fn lift_center(&self) -> Option<DVec3> {
        (self.lift.abs() > 1e-9).then(|| self.lift_first / self.lift)
    }

    /// Reference implementation: sums every block of `grid` from scratch.
    #[must_use]
    pub fn reference(grid: &Grid, registry: &Registry) -> Self {
        let mut acc = Self::default();
        for (pos, section) in grid.sections() {
            for i in 0..SECTION_VOLUME {
                let state = section.blocks.get(i);
                if state == BlockStateId::AIR {
                    continue;
                }
                let (x, y, z) = cell_of_index(i);
                acc.apply(
                    [pos.x * 16 + x, pos.y * 16 + y, pos.z * 16 + z],
                    &registry.physics(state),
                    1.0,
                );
            }
        }
        acc
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use world::coords::BlockPos;

    #[test]
    fn unit_cube_at_origin() {
        let mut acc = MassAccum::default();
        acc.apply([0, 0, 0], &BlockPhysics::CUBE, 1.0);
        let p = acc.props().expect("has mass");
        assert_eq!(p.mass, 1.0);
        assert_eq!(p.center, DVec3::splat(0.5));
        let k = f64::from(world::physics::CUBE_INERTIA);
        assert!((p.inertia.x_axis.x - k).abs() < 1e-12);
        assert!(p.inertia.y_axis.x.abs() < 1e-12);
    }

    #[test]
    fn two_cubes_parallel_axis() {
        // Two unit cubes side by side along x: about the y axis through the
        // center, I = 2·(1/6) + 2·1·0.5² = 0.8333.
        let mut acc = MassAccum::default();
        acc.apply([0, 0, 0], &BlockPhysics::CUBE, 1.0);
        acc.apply([1, 0, 0], &BlockPhysics::CUBE, 1.0);
        let p = acc.props().expect("has mass");
        assert_eq!(p.center, DVec3::new(1.0, 0.5, 0.5));
        assert!((p.inertia.y_axis.y - (2.0 / 6.0 + 0.5)).abs() < 1e-6);
        assert!((p.inertia.x_axis.x - 2.0 / 6.0).abs() < 1e-6);
    }

    #[test]
    fn incremental_matches_reference() {
        let registry = super::super::tests::registry();
        let stone = registry.state_id("t:stone").expect("stone");
        let heavy = registry.state_id("t:heavy").expect("heavy");
        let mut grid = Grid::new(super::super::GridId(1));
        let mut seed = 12345u32;
        for _ in 0..3000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (seed >> 8) as i32 % 40 - 20;
            let y = (seed >> 16) as i32 % 20 - 4;
            let z = (seed >> 4) as i32 % 30 - 10;
            let state = match seed % 3 {
                0 => BlockStateId::AIR,
                1 => stone,
                _ => heavy,
            };
            grid.set_block(BlockPos::new(x, y, z), state, &registry)
                .expect("in limits");
        }
        let reference = MassAccum::reference(&grid, &registry);
        let (a, b) = (
            grid.mass().props().expect("mass"),
            reference.props().expect("mass"),
        );
        assert_eq!(grid.mass().solid, reference.solid);
        assert!((a.mass - b.mass).abs() < 1e-6);
        assert!((a.center - b.center).length() < 1e-9);
        let diff = (a.inertia - b.inertia).to_cols_array();
        assert!(
            diff.iter().all(|d| d.abs() < 1e-5 * b.mass.max(1.0)),
            "{diff:?}"
        );
        assert!((grid.mass().lift - reference.lift).abs() < 1e-9);
    }
}
