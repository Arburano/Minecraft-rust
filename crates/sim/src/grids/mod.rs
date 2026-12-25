//! Moving block structures ("grids", ADR-0019, `moving-structures.md`,
//! capability `moving_grids`).
//!
//! A [`Grid`] is a small world with a pose: its own sparse 16³ sections in
//! local block coordinates, the mass properties summed from its blocks, and
//! (while simulated) a rigid body in the region's Rapier world. The storage,
//! mass properties and box merge are plain data and always compiled; the
//! physics ([`GridWorld`]) needs the `moving_grids` cargo feature.
//!
//! The grid frame: local block `(0,0,0)` is the assembly seed, and the pose
//! is that of the local origin (the corner of block `(0,0,0)`), not of the
//! center of mass; the body's local center of mass comes from
//! [`MassAccum`]. A local point `p` is at `position + rotation · p` in the
//! world.

pub mod assembly;
pub mod boxes;
pub mod limits;
pub mod mass;
#[cfg(feature = "moving_grids")]
mod physics;
pub mod ride;

use std::collections::BTreeMap;

use glam::{DVec3, Quat, Vec3};
use world::coords::{BlockPos, SectionPos};
use world::{BlockStateId, Registry, Section};

pub use assembly::{AssemblyError, Orientation};
pub use boxes::{CellBox, SolidMask, merge_boxes, merge_boxes_reference};
pub use limits::GridLimits;
pub use mass::{MassAccum, MassProps};
#[cfg(feature = "moving_grids")]
pub use physics::{
    GridImpact, GridState, GridWorld, GridWorldConfig, MapTerrain, StepReport, TerrainSource,
};

/// A grid's id, unique per world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GridId(pub u64);

/// Where a grid is: the world position of its local origin (`f64`) and its
/// orientation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridPose {
    /// World position of local `(0,0,0)`.
    pub position: DVec3,
    /// Unit quaternion, local → world.
    pub rotation: Quat,
}

impl Default for GridPose {
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            rotation: Quat::IDENTITY,
        }
    }
}

impl GridPose {
    /// A local point in world space.
    #[must_use]
    pub fn to_world(&self, local: DVec3) -> DVec3 {
        self.position + self.rotation.as_dquat() * local
    }
}

/// Linear (m/s) and angular (rad/s, world axes) velocity.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GridVelocity {
    /// Of the center of mass.
    pub linear: Vec3,
    /// Angular velocity, world axes.
    pub angular: Vec3,
}

/// One section of a grid.
#[derive(Clone)]
pub struct GridSection {
    /// Blocks, the same storage as the world.
    pub blocks: Section,
    /// Bumped on every change (the collider cache key).
    pub version: u64,
}

impl std::fmt::Debug for GridSection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GridSection")
            .field("non_air", &self.blocks.non_air())
            .field("version", &self.version)
            .finish()
    }
}

/// Errors of grid edits and decoding.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GridError {
    /// The edit would put more blocks into the grid than the limit allows.
    #[error("grid would exceed {0} blocks")]
    TooManyBlocks(u32),
    /// The region already holds its maximum number of grids.
    #[error("region holds {0} grids already")]
    TooManyGrids(usize),
    /// A saved grid record is malformed.
    #[error("grid record: {0}")]
    Decode(String),
}

/// A moving block structure.
#[derive(Clone, Debug)]
pub struct Grid {
    id: GridId,
    sections: BTreeMap<SectionPos, GridSection>,
    mass: MassAccum,
    /// Non-air blocks (including mass-less ones).
    blocks: u32,
    /// Sections changed since the physics last looked; kept sorted, no
    /// duplicates.
    dirty: Vec<SectionPos>,
    /// Block limit (`GridLimits::max_blocks_per_grid`).
    max_blocks: u32,
    /// Block changes so far (replication sends a grid again when it moves).
    revision: u64,
    /// Pose, written back by the physics each tick.
    pub pose: GridPose,
    /// Velocity, written back by the physics each tick.
    pub velocity: GridVelocity,
}

/// `(x, y, z)` inside a section from a YZX index.
#[inline]
#[must_use]
pub fn cell_of_index(i: usize) -> (i32, i32, i32) {
    ((i % 16) as i32, (i / 256) as i32, ((i / 16) % 16) as i32)
}

const RECORD_MAGIC: &[u8; 4] = b"GRD1";

impl Grid {
    /// An empty grid at the origin.
    #[must_use]
    pub fn new(id: GridId) -> Self {
        Self {
            id,
            sections: BTreeMap::new(),
            mass: MassAccum::default(),
            blocks: 0,
            dirty: Vec::new(),
            max_blocks: GridLimits::default().max_blocks_per_grid,
            revision: 0,
            pose: GridPose::default(),
            velocity: GridVelocity::default(),
        }
    }

    /// The id.
    #[must_use]
    pub fn id(&self) -> GridId {
        self.id
    }

    /// A counter that grows with every block change.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The same grid under another id (before it is inserted anywhere).
    #[must_use]
    pub fn with_id(mut self, id: GridId) -> Self {
        self.id = id;
        self
    }

    /// Sets the block limit; existing blocks stay.
    pub fn set_max_blocks(&mut self, max: u32) {
        self.max_blocks = max;
    }

    /// Non-air blocks.
    #[must_use]
    pub fn block_count(&self) -> u32 {
        self.blocks
    }

    /// The running mass sums.
    #[must_use]
    pub fn mass(&self) -> &MassAccum {
        &self.mass
    }

    /// Sections in position order.
    pub fn sections(&self) -> impl Iterator<Item = (SectionPos, &GridSection)> {
        self.sections.iter().map(|(p, s)| (*p, s))
    }

    /// One section.
    #[must_use]
    pub fn section(&self, pos: SectionPos) -> Option<&GridSection> {
        self.sections.get(&pos)
    }

    /// The block at a local position (air outside the grid).
    #[must_use]
    pub fn block(&self, pos: BlockPos) -> BlockStateId {
        self.sections
            .get(&pos.section())
            .map_or(BlockStateId::AIR, |s| s.blocks.get(pos.index_in_section()))
    }

    /// Sets a block in local coordinates, updating the mass sums. Returns the
    /// previous state. Refused above the grid's block limit.
    pub fn set_block(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        registry: &Registry,
    ) -> Result<BlockStateId, GridError> {
        let spos = pos.section();
        let idx = pos.index_in_section();
        let old = self.block(pos);
        if old == state {
            return Ok(old);
        }
        if old == BlockStateId::AIR && self.blocks >= self.max_blocks {
            return Err(GridError::TooManyBlocks(self.max_blocks));
        }
        let cell = [pos.x, pos.y, pos.z];
        if old != BlockStateId::AIR {
            self.mass.apply(cell, &registry.physics(old), -1.0);
            self.blocks -= 1;
        }
        if state != BlockStateId::AIR {
            self.mass.apply(cell, &registry.physics(state), 1.0);
            self.blocks += 1;
        }
        let section = self.sections.entry(spos).or_insert_with(|| GridSection {
            blocks: Section::new(),
            version: 0,
        });
        section.blocks.set(idx, state);
        section.version += 1;
        self.revision += 1;
        if section.blocks.all_air() {
            self.sections.remove(&spos);
        }
        if let Err(at) = self.dirty.binary_search(&spos) {
            self.dirty.insert(at, spos);
        }
        Ok(old)
    }

    /// Takes the sections changed since the last call (sorted).
    // Only the physics (feature `moving_grids`) and the tests read it.
    #[cfg_attr(not(feature = "moving_grids"), allow(dead_code))]
    pub(crate) fn take_dirty(&mut self, out: &mut Vec<SectionPos>) {
        out.clear();
        out.append(&mut self.dirty);
    }

    /// Local bounds of the blocks, in whole sections (`min` inclusive, `max`
    /// exclusive, in blocks); `None` for an empty grid.
    #[must_use]
    pub fn section_bounds(&self) -> Option<(DVec3, DVec3)> {
        let mut it = self.sections.keys();
        let first = it.next()?;
        let mut lo = [first.x, first.y, first.z];
        let mut hi = lo;
        for p in it {
            lo = [lo[0].min(p.x), lo[1].min(p.y), lo[2].min(p.z)];
            hi = [hi[0].max(p.x), hi[1].max(p.y), hi[2].max(p.z)];
        }
        let v = |a: [i32; 3], add: i32| {
            DVec3::new(
                f64::from((a[0] + add) * 16),
                f64::from((a[1] + add) * 16),
                f64::from((a[2] + add) * 16),
            )
        };
        Some((v(lo, 0), v(hi, 1)))
    }

    /// Serializes the grid for the grid store and region handoff:
    /// `GRD1`, id, pose, velocity, then each section as its position and the
    /// T1-02 section encoding. State ids are runtime ids; the store saves the
    /// world's id table next to it, as for columns.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(RECORD_MAGIC);
        out.extend_from_slice(&self.id.0.to_le_bytes());
        for v in self.pose.position.to_array() {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in self
            .pose
            .rotation
            .to_array()
            .into_iter()
            .chain(self.velocity.linear.to_array())
            .chain(self.velocity.angular.to_array())
        {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(self.sections.len() as u32).to_le_bytes());
        for (pos, s) in &self.sections {
            for v in [pos.x, pos.y, pos.z] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            s.blocks.encode(out);
        }
    }

    /// Reads a record written by [`Self::encode`]; `remap` maps saved state
    /// ids to this session's (`Registry::remap`), empty for the identity.
    pub fn decode(
        bytes: &[u8],
        registry: &Registry,
        remap: &[BlockStateId],
    ) -> Result<Self, GridError> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != RECORD_MAGIC {
            return Err(GridError::Decode("bad magic".into()));
        }
        let id = GridId(u64::from_le_bytes(r.array()?));
        let mut position = [0.0f64; 3];
        for v in &mut position {
            *v = f64::from_le_bytes(r.array()?);
        }
        let mut f = [0.0f32; 10];
        for v in &mut f {
            *v = f32::from_le_bytes(r.array()?);
        }
        let mut grid = Self::new(id);
        grid.pose = GridPose {
            position: DVec3::from_array(position),
            rotation: Quat::from_xyzw(f[0], f[1], f[2], f[3]),
        };
        if !grid.pose.rotation.is_normalized() {
            return Err(GridError::Decode(
                "rotation is not a unit quaternion".into(),
            ));
        }
        grid.velocity = GridVelocity {
            linear: Vec3::new(f[4], f[5], f[6]),
            angular: Vec3::new(f[7], f[8], f[9]),
        };
        let count = u32::from_le_bytes(r.array()?);
        for _ in 0..count {
            let pos = SectionPos {
                x: i32::from_le_bytes(r.array()?),
                y: i32::from_le_bytes(r.array()?),
                z: i32::from_le_bytes(r.array()?),
            };
            let (mut section, used) = Section::decode(&bytes[r.at..])
                .map_err(|e| GridError::Decode(format!("section {pos:?}: {e}")))?;
            r.at += used;
            if !remap.is_empty() {
                section.remap(remap, registry.missing());
            }
            for i in 0..world::SECTION_VOLUME {
                let state = section.get(i);
                if state != BlockStateId::AIR {
                    let (x, y, z) = cell_of_index(i);
                    grid.mass.apply(
                        [pos.x * 16 + x, pos.y * 16 + y, pos.z * 16 + z],
                        &registry.physics(state),
                        1.0,
                    );
                    grid.blocks += 1;
                }
            }
            grid.sections.insert(
                pos,
                GridSection {
                    blocks: section,
                    version: 1,
                },
            );
            grid.dirty.push(pos);
        }
        if r.at != bytes.len() {
            return Err(GridError::Decode("trailing bytes".into()));
        }
        Ok(grid)
    }
}

/// A 1,000-block ship-like test grid (hull, frames, deck, superstructure),
/// 24 × 11 × 8 blocks, spanning two sections along x: the benchmark and test
/// shape of ADR-0019's target (50 grids × 1,000 blocks).
pub fn ship_fixture(id: GridId, state: BlockStateId, registry: &Registry) -> Grid {
    const BLOCKS: u32 = 1000;
    let mut g = Grid::new(id);
    let put = |g: &mut Grid, x: i32, y: i32, z: i32| {
        if g.block_count() < BLOCKS && g.block(BlockPos::new(x, y, z)) == BlockStateId::AIR {
            // Within the default limit; a refusal cannot happen here.
            let _ = g.set_block(BlockPos::new(x, y, z), state, registry);
        }
    };
    for y in 0..10 {
        for z in 0..8 {
            for x in 0..24 {
                let shell = y == 0 || z == 0 || z == 7 || x == 0 || x == 23;
                let frame = x % 6 == 0 && y < 6;
                let deck = y == 5;
                if shell || frame || deck {
                    put(&mut g, x, y, z);
                }
            }
        }
    }
    for z in 0..8 {
        for x in 0..24 {
            put(&mut g, x, 10, z);
        }
    }
    g
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], GridError> {
        let s = self
            .bytes
            .get(self.at..self.at + n)
            .ok_or_else(|| GridError::Decode("truncated".into()))?;
        self.at += n;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], GridError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
}

// Test setup only: nothing here has to agree across platforms (T1-68).
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
pub(crate) mod tests {
    use super::*;
    use world::{BlockDef, RegistryBuilder};

    /// `t:stone` (cube), `t:heavy` (mass 4), `t:balloon` (light, lift 3),
    /// `t:water` (fluid).
    pub(crate) fn registry() -> Registry {
        let defs = [
            "id = \"t:stone\"\nopaque = true",
            "id = \"t:heavy\"\nopaque = true\ntags = [\"physics:heavy\"]",
            "id = \"t:balloon\"\nopaque = true\ntags = [\"physics:light\"]\n[physics]\nlift = 3.0",
            "id = \"t:water\"\ncollision = \"none\"\n[physics]\nfluid = true",
        ]
        .iter()
        .map(|s| BlockDef::from_toml(s).expect("valid block"))
        .collect();
        let mut b = RegistryBuilder::new();
        b.add_mod("t", defs);
        b.build().expect("valid registry")
    }

    #[test]
    fn set_block_tracks_counts_dirty_and_limits() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let mut g = Grid::new(GridId(7));
        g.set_max_blocks(2);
        g.set_block(BlockPos::new(0, 0, 0), stone, &reg)
            .expect("fits");
        g.set_block(BlockPos::new(-1, 20, 0), stone, &reg)
            .expect("fits");
        assert_eq!(
            g.set_block(BlockPos::new(3, 0, 0), stone, &reg),
            Err(GridError::TooManyBlocks(2))
        );
        // Replacing a block does not count against the limit.
        let heavy = reg.state_id("t:heavy").expect("heavy");
        g.set_block(BlockPos::new(0, 0, 0), heavy, &reg)
            .expect("replace");
        assert_eq!(g.block_count(), 2);
        assert_eq!(g.mass().mass, 5.0);
        let mut dirty = Vec::new();
        g.take_dirty(&mut dirty);
        assert_eq!(
            dirty,
            vec![
                SectionPos { x: -1, y: 1, z: 0 },
                SectionPos { x: 0, y: 0, z: 0 }
            ]
        );
        g.set_block(BlockPos::new(-1, 20, 0), BlockStateId::AIR, &reg)
            .expect("remove");
        assert!(g.section(SectionPos { x: -1, y: 1, z: 0 }).is_none());
        assert_eq!(g.sections().count(), 1);
    }

    #[test]
    fn ship_fixture_has_a_thousand_blocks() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let g = ship_fixture(GridId(1), stone, &reg);
        assert_eq!(g.block_count(), 1000);
        assert_eq!(g.sections().count(), 2);
    }

    #[test]
    fn record_round_trip() {
        let reg = registry();
        let stone = reg.state_id("t:stone").expect("stone");
        let balloon = reg.state_id("t:balloon").expect("balloon");
        let mut g = Grid::new(GridId(42));
        for x in -3..20 {
            g.set_block(BlockPos::new(x, 1, 2), stone, &reg)
                .expect("fits");
        }
        g.set_block(BlockPos::new(0, 2, 2), balloon, &reg)
            .expect("fits");
        g.pose = GridPose {
            position: DVec3::new(1e6 + 0.25, 70.5, -3.0),
            rotation: Quat::from_rotation_y(0.7),
        };
        g.velocity.linear = Vec3::new(1.0, 2.0, 3.0);
        let mut bytes = Vec::new();
        g.encode(&mut bytes);
        let back = Grid::decode(&bytes, &reg, &[]).expect("decodes");
        assert_eq!(back.id(), g.id());
        assert_eq!(back.pose, g.pose);
        assert_eq!(back.velocity, g.velocity);
        assert_eq!(back.block_count(), g.block_count());
        let (a, b) = (back.mass().props(), g.mass().props());
        let (a, b) = (a.expect("mass"), b.expect("mass"));
        assert!((a.mass - b.mass).abs() < 1e-9 && (a.center - b.center).length() < 1e-9);
        assert_eq!(back.block(BlockPos::new(0, 2, 2)), balloon);
        assert!(Grid::decode(&bytes[..bytes.len() - 1], &reg, &[]).is_err());
    }
}
