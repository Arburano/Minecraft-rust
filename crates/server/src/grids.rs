//! Moving grids on the server (capability `moving_grids`, ADR-0019, T4-03
//! part 2; `moving-structures.md` "Regions and limits", "Saving").
//!
//! - Each region that holds grids runs one [`sim::grids::GridWorld`] in its
//!   tick (after players move), against its own live columns.
//! - A grid belongs to the region whose territory covers the column of its
//!   center of mass. Between ticks (after the partition), grids follow the
//!   territories like entities do: they move to the region covering them
//!   (handoff: removed from one Rapier world, inserted into the other with
//!   pose and velocity) or become *dormant* — stored, not simulated —
//!   outside every territory or when the region is at `max_grids`.
//! - A grid near a player of its region (within the view distance) is a
//!   member of the partition: its swept bounds plus 2 columns are an
//!   occupied area, so regions merge before a grid reaches another
//!   region's terrain, and the terrain under it stays live. Dormant grids
//!   and grids far from every player occupy nothing, so a grid never keeps
//!   terrain loaded on its own.
//! - The grid store (`<world>/grids/<dimension>.grids`) holds every grid of
//!   a dimension; it is written at autosave and shutdown, atomically, with
//!   the id table its state ids refer to, and read when the world starts.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use glam::DVec3;
use sim::grids::{
    Grid, GridId, GridLimits, GridPose, GridState, GridVelocity, GridWorld, GridWorldConfig,
};
use world::dimension::DimensionPhysics;
use world::{ColumnPos, IdTable, Registry};

use crate::partition::RegionId;

/// Partition keys of grids start with this (player ids never do).
pub(crate) const GRID_KEY: &str = "\u{0}grid:";
/// Columns around a grid's swept bounds that count as occupied (2 sections).
pub const GRID_MARGIN_COLUMNS: i32 = 2;
const STORE_MAGIC: &[u8; 8] = b"GSTORE01";

/// What a world needs to run grids.
#[derive(Clone, Debug)]
pub struct GridSetup {
    /// Per-region limits (`data/grids/limits.toml` of the build).
    pub limits: GridLimits,
    /// The dimension's physics (gravity, pressure, drag, fluid density).
    pub physics: DimensionPhysics,
}

/// Where a grid is and how it is simulated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridInfo {
    /// Pose.
    pub pose: GridPose,
    /// Velocity.
    pub velocity: GridVelocity,
    /// `None` while dormant (stored, not simulated).
    pub state: Option<GridState>,
    /// The region simulating it.
    pub region: Option<RegionId>,
    /// Non-air blocks.
    pub blocks: u32,
}

/// The world's grids outside the regions, and where the others are.
pub(crate) struct NodeGrids {
    pub(crate) setup: GridSetup,
    pub(crate) owner: HashMap<GridId, RegionId>,
    pub(crate) dormant: BTreeMap<GridId, Grid>,
    pub(crate) next_id: u64,
    pub(crate) store: PathBuf,
}

impl NodeGrids {
    /// Starts with the saved grids of the dimension (all dormant; the next
    /// relocation wakes those inside a territory).
    pub(crate) fn open(
        setup: GridSetup,
        world_dir: &Path,
        dimension: &str,
        registry: &Registry,
    ) -> Result<Self, String> {
        let store = world_dir.join("grids").join(format!("{dimension}.grids"));
        let grids = load(&store, registry)?;
        let next_id = grids.iter().map(|g| g.id().0).max().unwrap_or(0) + 1;
        Ok(Self {
            setup,
            owner: HashMap::new(),
            dormant: grids.into_iter().map(|g| (g.id(), g)).collect(),
            next_id,
            store,
        })
    }

    /// A new region grid world, its origin at `origin`.
    pub(crate) fn world_at(&self, origin: DVec3, registry: &Registry) -> GridWorld {
        GridWorld::new(
            GridWorldConfig {
                dimension: self.setup.physics.clone(),
                limits: self.setup.limits,
                origin,
            },
            registry,
        )
    }
}

/// The column of a grid's center of mass.
pub(crate) fn column_of(com: DVec3) -> ColumnPos {
    ColumnPos {
        x: (com.x / 16.0).floor() as i32,
        z: (com.z / 16.0).floor() as i32,
    }
}

/// The world center of mass of a stored grid.
pub(crate) fn center_of(grid: &Grid) -> DVec3 {
    let c = grid.mass().props().map_or(DVec3::ZERO, |p| p.center);
    grid.pose.to_world(c)
}

/// The occupied square of columns for swept world bounds: center column and
/// radius, plus [`GRID_MARGIN_COLUMNS`].
pub(crate) fn occupied(lo: DVec3, hi: DVec3) -> (ColumnPos, i32) {
    let (a, b) = (column_of(lo), column_of(hi));
    let c = ColumnPos {
        x: a.x + (b.x - a.x) / 2,
        z: a.z + (b.z - a.z) / 2,
    };
    let r = (b.x - c.x).max(c.x - a.x).max(b.z - c.z).max(c.z - a.z);
    (c, r + GRID_MARGIN_COLUMNS)
}

/// Writes every grid of a dimension, atomically (a temporary file, then a
/// rename): `GSTORE01`, the id table, then each grid as a length-prefixed
/// `GRD1` record.
pub(crate) fn save<'a>(
    path: &Path,
    grids: impl Iterator<Item = &'a Grid>,
    registry: &Registry,
) -> std::io::Result<()> {
    let mut out = Vec::new();
    out.extend_from_slice(STORE_MAGIC);
    let table = registry.id_table();
    out.extend_from_slice(&(table.names.len() as u32).to_le_bytes());
    for name in &table.names {
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    let mut records = Vec::new();
    let mut count = 0u32;
    let mut buf = Vec::new();
    for g in grids {
        buf.clear();
        g.encode(&mut buf);
        records.extend_from_slice(&(buf.len() as u32).to_le_bytes());
        records.extend_from_slice(&buf);
        count += 1;
    }
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&records);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("grids.tmp");
    std::fs::write(&tmp, &out)?;
    std::fs::rename(&tmp, path)
}

/// Reads a grid store; a missing file is an empty store. Saved state ids
/// are remapped to this session's registry.
pub(crate) fn load(path: &Path, registry: &Registry) -> Result<Vec<Grid>, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let bad = |what: &str| format!("{}: {what}", path.display());
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = bytes.get(at..at + n).ok_or_else(|| bad("truncated"))?;
        at += n;
        Ok(s)
    };
    if take(8)? != STORE_MAGIC {
        return Err(bad("not a grid store"));
    }
    let u32_of = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let names = u32_of(take(4)?);
    let mut table = IdTable::default();
    for _ in 0..names {
        let len = take(2)?;
        let len = usize::from(u16::from_le_bytes([len[0], len[1]]));
        let name = std::str::from_utf8(take(len)?).map_err(|_| bad("bad id table"))?;
        table.names.push(name.to_owned());
    }
    let remap = registry.remap(&table);
    let count = u32_of(take(4)?);
    let mut grids = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let len = u32_of(take(4)?) as usize;
        let record = take(len)?;
        grids.push(Grid::decode(record, registry, &remap).map_err(|e| bad(&e.to_string()))?);
    }
    if at != bytes.len() {
        return Err(bad("trailing bytes"));
    }
    Ok(grids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use world::coords::BlockPos;
    use world::{BlockDef, RegistryBuilder};

    fn registry(blocks: &[&str]) -> Registry {
        let mut b = RegistryBuilder::new();
        b.add_mod(
            "t",
            blocks
                .iter()
                .map(|id| BlockDef::from_toml(&format!("id = \"{id}\"\nopaque = true")))
                .collect::<Result<_, _>>()
                .expect("blocks"),
        );
        b.build().expect("registry")
    }

    #[test]
    fn store_round_trip_remaps_state_ids() {
        let dir = std::env::temp_dir().join(format!("grid-store-{}", std::process::id()));
        let path = dir.join("grids").join("overworld.grids");
        let before = registry(&["t:stone"]);
        let stone = before.state_id("t:stone").expect("stone");
        let mut g = Grid::new(GridId(5));
        for x in 0..20 {
            g.set_block(BlockPos::new(x, 0, 0), stone, &before)
                .expect("fits");
        }
        g.pose.position = DVec3::new(100.5, 80.0, -7.0);
        save(&path, std::iter::once(&g), &before).expect("save");
        // A later session registers another block first: ids shift.
        let after = registry(&["t:dirt", "t:stone"]);
        let back = load(&path, &after).expect("load");
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].id(), GridId(5));
        assert_eq!(back[0].pose, g.pose);
        assert_eq!(
            back[0].block(BlockPos::new(3, 0, 0)),
            after.state_id("t:stone").expect("stone")
        );
        assert!(
            load(&dir.join("none.grids"), &after)
                .expect("missing")
                .is_empty()
        );
        std::fs::write(&path, b"nonsense").expect("write");
        assert!(load(&path, &after).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn occupied_area_covers_the_bounds_plus_the_margin() {
        let (c, r) = occupied(DVec3::new(-5.0, 0.0, 10.0), DVec3::new(40.0, 9.0, 20.0));
        // Columns -1..=2 in x, 0..=1 in z.
        assert_eq!(c, ColumnPos { x: 0, z: 0 });
        assert_eq!(r, 2 + GRID_MARGIN_COLUMNS);
    }
}
