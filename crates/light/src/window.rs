//! A persistent light grid around where blocks are being edited (T1-34,
//! ADR-0020, `docs/architecture/lighting.md`, "Persistent light window").
//!
//! The world path rebuilds a snapshot for every edited section: blocks are
//! unpacked, stored light is imported, the border is frozen, and the result is
//! packed back. That costs about 100 times the BFS itself. The window keeps
//! 5 × 5 columns of the full world height unpacked between edits, so an edit
//! in its inner 3 × 3 columns is a BFS on the grid and a repack of the touched
//! sections only. Being full height, direct sky down a shaft of any depth is
//! part of the same BFS.
//!
//! **Exactness.** The grid holds the world's light. Edits are relit here only
//! in the inner 3 × 3 columns, 16 or more cells from the side faces. A light
//! change reaches at most 15 cells (a decrease clears at most that far and
//! refills from exact cells next to the cleared ones), so no cell outside the
//! grid is ever read or written, and the BFS gives the same fixed point as
//! fresh lighting. Vertically the grid is the whole world: above it is open
//! sky (a frozen layer of sky 15, as the air above the world in a snapshot),
//! below it is dark.
//!
//! **Staying in step.** [`WorldLight`] counts a version per column. The
//! window remembers the version of every column it loaded, and is used only
//! while none changed: anything else that relights there
//! (initial light, the snapshot path, an unload) makes it reload that column.
//! Loading is spread over calls ([`LightWindow::warm`]), a few columns at a
//! time, so it never costs a frame.

use world::coords::{BlockPos, SectionPos};
use world::{BlockStateId, ColumnPos, SECTION_SIZE, SECTION_VOLUME, WorldMap};

use crate::neighborhood::{
    Channel, INDEX_MASK, LightProps, neighbors, propagate_decrease, propagate_increase,
    seed_decrease,
};
use crate::nibbles::{MAX_LIGHT, Nibbles, SectionLight};
use crate::world_light::{WorldLight, WorldLightError};

/// Columns per side of the window.
pub(crate) const SIDE: usize = 5;
/// Cells per side.
const WX: usize = SIDE * SECTION_SIZE as usize;
/// Padded width (one cell of border on each side).
const PW: usize = WX + 2;
const PW2: usize = PW * PW;

#[inline]
fn padded(x: usize, y: usize, z: usize) -> usize {
    ((y + 1) * PW + (z + 1)) * PW + (x + 1)
}

/// The persistent grid.
pub(crate) struct LightWindow {
    /// Minimum column of the window.
    origin: ColumnPos,
    min_y: i32,
    sections: usize,
    height: usize,
    opacity: Vec<u8>,
    block: Channel,
    sky: Channel,
    /// Lowest local y of each cell column's direct-sky run (`z * WX + x`).
    sky_floor: Vec<u16>,
    inc: Vec<u32>,
    dec: Vec<u32>,
    /// Light version of each window column when loaded (`z * SIDE + x`).
    seen: [Option<u64>; SIDE * SIDE],
    /// Sections whose light changed since the last export (`(cz * SIDE + cx)
    /// * sections + sy`).
    touched: Vec<bool>,
    /// Per section (same index as `touched`), the local indices (YZX) of the
    /// cells whose light may have changed since the last export, with
    /// repeats; capped at [`FULL_REPACK`] entries (T1-35).
    cells: Vec<Vec<u16>>,
    /// The sections with a non-empty `cells` list or a full repack due.
    dirty: Vec<u32>,
    ids: Box<[BlockStateId; SECTION_VOLUME]>,
}

impl LightWindow {
    /// An unloaded window for a world `bounds` tall.
    pub(crate) fn new(bounds: world::WorldBounds) -> Self {
        let sections = bounds.section_count as usize;
        let height = sections * SECTION_SIZE as usize;
        let len = PW2 * (height + 2);
        let mut w = Self {
            origin: ColumnPos::default(),
            min_y: bounds.min_y(),
            sections,
            height,
            opacity: vec![MAX_LIGHT; len],
            block: Channel::with_len(len),
            sky: Channel::with_len(len),
            sky_floor: vec![0; WX * WX],
            inc: Vec::new(),
            dec: Vec::new(),
            seen: [None; SIDE * SIDE],
            touched: vec![false; SIDE * SIDE * sections],
            cells: vec![Vec::new(); SIDE * SIDE * sections],
            dirty: Vec::new(),
            ids: Box::new([BlockStateId::AIR; SECTION_VOLUME]),
        };
        // Above the world: open sky, frozen (as the air above the world in a
        // snapshot). Below it: opaque and dark.
        let top = (height + 1) * PW2;
        w.sky.light[top..top + PW2].fill(MAX_LIGHT);
        w.sky.src[top..top + PW2].fill(MAX_LIGHT);
        w
    }

    /// Centers the window on column `c` (nothing loaded until
    /// [`Self::warm`]).
    pub(crate) fn recenter(&mut self, c: ColumnPos) {
        let half = (SIDE / 2) as i32;
        self.origin = ColumnPos {
            x: c.x - half,
            z: c.z - half,
        };
        self.seen = [None; SIDE * SIDE];
    }

    /// Whether edits in column `c` can be relit here (an inner column).
    pub(crate) fn covers(&self, c: ColumnPos) -> bool {
        let (dx, dz) = (c.x - self.origin.x, c.z - self.origin.z);
        (1..SIDE as i32 - 1).contains(&dx) && (1..SIDE as i32 - 1).contains(&dz)
    }

    fn column(&self, k: usize) -> ColumnPos {
        ColumnPos {
            x: self.origin.x + (k % SIDE) as i32,
            z: self.origin.z + (k / SIDE) as i32,
        }
    }

    /// Whether every column is loaded at its current light version.
    pub(crate) fn ready(&self, light: &WorldLight) -> bool {
        (0..SIDE * SIDE).all(|k| self.seen[k] == Some(light.column_version(self.column(k))))
    }

    /// Loads at most `budget` stale columns. `pending` are the edits not relit yet: their cells take
    /// their properties from before the edit, which the stored light belongs
    /// to. Stops at a column that is not loaded or not lit yet.
    pub(crate) fn warm(
        &mut self,
        map: &WorldMap,
        light: &WorldLight,
        pending: &[(BlockPos, LightProps)],
        props: &impl Fn(BlockStateId) -> LightProps,
        budget: usize,
    ) -> bool {
        let mut cost = 0;
        for k in 0..SIDE * SIDE {
            let c = self.column(k);
            let v = light.column_version(c);
            if self.seen[k] == Some(v) {
                continue;
            }
            if cost >= budget || self.load_column(map, light, k, pending, props).is_err() {
                return false;
            }
            self.seen[k] = Some(v);
            cost += 1;
        }
        true
    }

    fn load_column(
        &mut self,
        map: &WorldMap,
        light: &WorldLight,
        k: usize,
        pending: &[(BlockPos, LightProps)],
        props: &impl Fn(BlockStateId) -> LightProps,
    ) -> Result<(), WorldLightError> {
        let c = self.column(k);
        let column = map.column(c).ok_or(WorldLightError::NotLoaded(c))?;
        let s = SECTION_SIZE as usize;
        let (x0, z0) = ((k % SIDE) * s, (k / SIDE) * s);
        let min_sy = self.min_y.div_euclid(SECTION_SIZE);
        // Every section must be lit before anything is overwritten.
        for sy in 0..self.sections {
            let sp = SectionPos {
                x: c.x,
                y: min_sy + sy as i32,
                z: c.z,
            };
            if light.get(sp).is_none() {
                return Err(WorldLightError::NotLit(sp));
            }
        }
        for sy in 0..self.sections {
            let sp = SectionPos {
                x: c.x,
                y: min_sy + sy as i32,
                z: c.z,
            };
            let section = column
                .section(sp.y)
                .ok_or(WorldLightError::Corrupt("section outside the column"))?;
            let y0 = sy * s;
            if section.palette_len() == 1 {
                let p = props(section.get(0));
                for y in 0..s {
                    for z in 0..s {
                        let row = padded(x0, y0 + y, z0 + z);
                        self.opacity[row..row + s].fill(p.opacity);
                        self.block.src[row..row + s].fill(p.emission);
                    }
                }
            } else {
                section.unpack_into(&mut self.ids);
                for (j, &id) in self.ids.iter().enumerate() {
                    let p = props(id);
                    let i = padded(x0 + j % s, y0 + j / (s * s), z0 + j / s % s);
                    self.opacity[i] = p.opacity;
                    self.block.src[i] = p.emission;
                }
            }
            let Some(l) = light.get(sp) else {
                return Err(WorldLightError::NotLit(sp));
            };
            for (channel, levels) in [(&mut self.block, &l.block), (&mut self.sky, &l.sky)] {
                for y in 0..s {
                    for z in 0..s {
                        let row = padded(x0, y0 + y, z0 + z);
                        match levels {
                            Nibbles::Single(v) => channel.light[row..row + s].fill(*v),
                            Nibbles::Packed(p) => {
                                for x in 0..s {
                                    let j = (y * s + z) * s + x;
                                    channel.light[row + x] =
                                        (p[j / 2] >> ((j & 1) * 4)) & MAX_LIGHT;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Edits not relit yet: back to the properties the light belongs to
        // (newest first, so the oldest "before" of a cell wins).
        for &(pos, before) in pending.iter().rev() {
            if ColumnPos::of_block(pos) == c
                && let Some(i) = self.index(pos)
            {
                self.opacity[i] = before.opacity;
                self.block.src[i] = before.emission;
            }
        }
        // Direct sky: from the world's top down to the first block with
        // opacity > 0.
        for z in z0..z0 + s {
            for x in x0..x0 + s {
                let floor = self.scan_floor(x, z, self.height);
                self.sky_floor[z * WX + x] = floor as u16;
                for y in 0..self.height {
                    self.sky.src[padded(x, y, z)] = if y >= floor { MAX_LIGHT } else { 0 };
                }
            }
        }
        Ok(())
    }

    fn index(&self, pos: BlockPos) -> Option<usize> {
        let x = pos.x - self.origin.x * SECTION_SIZE;
        let z = pos.z - self.origin.z * SECTION_SIZE;
        let y = pos.y - self.min_y;
        let w = WX as i32;
        ((0..w).contains(&x) && (0..w).contains(&z) && (0..self.height as i32).contains(&y))
            .then(|| padded(x as usize, y as usize, z as usize))
    }

    /// Lowest y such that every cell in `y..top` of the column has opacity 0.
    fn scan_floor(&self, x: usize, z: usize, top: usize) -> usize {
        let mut floor = top;
        while floor > 0 && self.opacity[padded(x, floor - 1, z)] == 0 {
            floor -= 1;
        }
        floor
    }

    /// Applies one block change (any change, darkening included): the
    /// snapshot's incremental update on the window's grid.
    pub(crate) fn set_block(&mut self, pos: BlockPos, props: LightProps) {
        let Some(i) = self.index(pos) else {
            return;
        };
        let props = LightProps::new(props.emission, props.opacity);
        let old_emission = self.block.src[i];
        let old_opacity = self.opacity[i];
        self.opacity[i] = props.opacity;
        self.block.src[i] = props.emission;
        let opacity_up = props.opacity > old_opacity;
        // Block channel.
        self.inc.clear();
        self.dec.clear();
        if props.emission < old_emission || opacity_up {
            seed_decrease(&mut self.block, i, &mut self.inc, &mut self.dec);
        }
        self.finish(true, i);
        // Sky channel: the changed column's exposed run may move.
        let (x, y, z) = (
            (pos.x - self.origin.x * SECTION_SIZE) as usize,
            (pos.y - self.min_y) as usize,
            (pos.z - self.origin.z * SECTION_SIZE) as usize,
        );
        let col = z * WX + x;
        let old_floor = usize::from(self.sky_floor[col]);
        let new_floor = if props.opacity > 0 && y >= old_floor {
            y + 1
        } else if props.opacity == 0 && old_opacity > 0 && y + 1 == old_floor {
            self.scan_floor(x, z, old_floor)
        } else {
            old_floor
        };
        self.sky_floor[col] = new_floor as u16;
        self.inc.clear();
        self.dec.clear();
        for cy in old_floor..new_floor {
            let c = padded(x, cy, z);
            self.sky.src[c] = 0;
            seed_decrease(&mut self.sky, c, &mut self.inc, &mut self.dec);
        }
        for cy in new_floor..old_floor {
            let c = padded(x, cy, z);
            self.sky.src[c] = MAX_LIGHT;
            self.inc.push(c as u32);
        }
        if opacity_up && y < old_floor {
            seed_decrease(&mut self.sky, i, &mut self.inc, &mut self.dec);
        }
        self.finish(false, i);
    }

    fn finish(&mut self, block: bool, changed: usize) {
        let channel = if block {
            &mut self.block
        } else {
            &mut self.sky
        };
        propagate_decrease::<PW>(channel, &mut self.inc, &mut self.dec);
        mark(
            &mut self.touched,
            &mut self.cells,
            &mut self.dirty,
            self.sections,
            &self.dec,
        );
        self.dec.clear();
        self.inc.push(changed as u32);
        for off in neighbors::<PW>() {
            self.inc.push(changed.wrapping_add(off) as u32);
        }
        for &c in &self.inc {
            let c = c as usize;
            if channel.light[c] < channel.src[c] {
                channel.light[c] = channel.src[c];
            }
        }
        propagate_increase::<PW>(channel, &self.opacity, &mut self.inc);
        mark(
            &mut self.touched,
            &mut self.cells,
            &mut self.dirty,
            self.sections,
            &self.inc,
        );
        self.inc.clear();
    }

    /// Stores the light of every section changed since the last export and
    /// takes the new versions of the window's columns as its own.
    ///
    /// A section with few changed cells is updated in place, cell by cell
    /// (T1-35: a torch changes a few hundred cells per section, and packing
    /// all 4,096 of every touched section was most of the edit's cost); one
    /// with many, or not stored yet, is packed whole as in
    /// [`Self::export_full`]. Either way the stored section ends in its most
    /// compact form, as [`Nibbles::from_levels`] gives.
    pub(crate) fn export(&mut self, light: &mut WorldLight) {
        let s = SECTION_SIZE as usize;
        let min_sy = self.min_y.div_euclid(SECTION_SIZE);
        let mut dirty = std::mem::take(&mut self.dirty);
        for &t in &dirty {
            let t = t as usize;
            self.touched[t] = false;
            let (k, sy) = (t / self.sections, t % self.sections);
            let (x0, z0, y0) = ((k % SIDE) * s, (k / SIDE) * s, sy * s);
            let c = self.column(k);
            let sp = SectionPos {
                x: c.x,
                y: min_sy + sy as i32,
                z: c.z,
            };
            let mut cells = std::mem::take(&mut self.cells[t]);
            let stored = if cells.len() < FULL_REPACK {
                light.section_mut(sp)
            } else {
                None
            };
            if let Some(l) = stored {
                for &j in cells.iter() {
                    let j = usize::from(j);
                    let i = padded(x0 + j % s, y0 + j / (s * s), z0 + j / s % s);
                    l.block.set(j, self.block.light[i]);
                    l.sky.set(j, self.sky.light[i]);
                }
                l.block.compact();
                l.sky.compact();
            } else {
                light.insert(sp, self.pack(x0, y0, z0));
            }
            cells.clear();
            self.cells[t] = cells;
        }
        dirty.clear();
        self.dirty = dirty;
        self.take_versions(light);
    }

    /// The reference for [`Self::export`]: packs all 4,096 cells of every
    /// changed section.
    #[cfg(test)]
    pub(crate) fn export_full(&mut self, light: &mut WorldLight) {
        let s = SECTION_SIZE as usize;
        let min_sy = self.min_y.div_euclid(SECTION_SIZE);
        for &t in &self.dirty {
            self.cells[t as usize].clear();
        }
        self.dirty.clear();
        for t in 0..self.touched.len() {
            if !std::mem::take(&mut self.touched[t]) {
                continue;
            }
            let (k, sy) = (t / self.sections, t % self.sections);
            let c = self.column(k);
            let sp = SectionPos {
                x: c.x,
                y: min_sy + sy as i32,
                z: c.z,
            };
            light.insert(sp, self.pack(k % SIDE * s, sy * s, k / SIDE * s));
        }
        self.take_versions(light);
    }

    /// Both channels of the section whose minimum cell is `(x0, y0, z0)`.
    fn pack(&self, x0: usize, y0: usize, z0: usize) -> SectionLight {
        let s = SECTION_SIZE as usize;
        let (mut bl, mut sl) = ([0u8; SECTION_VOLUME], [0u8; SECTION_VOLUME]);
        for (j, (b, k2)) in bl.iter_mut().zip(sl.iter_mut()).enumerate() {
            let i = padded(x0 + j % s, y0 + j / (s * s), z0 + j / s % s);
            *b = self.block.light[i];
            *k2 = self.sky.light[i];
        }
        SectionLight {
            block: Nibbles::from_levels(&bl),
            sky: Nibbles::from_levels(&sl),
        }
    }

    fn take_versions(&mut self, light: &WorldLight) {
        for k in 0..SIDE * SIDE {
            if self.seen[k].is_some() {
                self.seen[k] = Some(light.column_version(self.column(k)));
            }
        }
    }
}

/// Changed cells in one section beyond which the whole section is packed
/// instead of written cell by cell (each cell is two nibble writes; a full
/// pack reads 8,192 levels and packs them).
const FULL_REPACK: usize = 2048;

/// Marks the sections and cells of the queued entries (border cells are not
/// exported).
fn mark(
    touched: &mut [bool],
    cells: &mut [Vec<u16>],
    dirty: &mut Vec<u32>,
    sections: usize,
    queue: &[u32],
) {
    let s = SECTION_SIZE as usize;
    for &e in queue {
        let i = (e & INDEX_MASK) as usize;
        let (y, rem) = (i / PW2, i % PW2);
        let (z, x) = (rem / PW, rem % PW);
        if !(1..=WX).contains(&x) || !(1..=WX).contains(&z) || y == 0 || y > sections * s {
            continue;
        }
        let (x, y, z) = (x - 1, y - 1, z - 1);
        let t = (z / s * SIDE + x / s) * sections + y / s;
        if !touched[t] {
            touched[t] = true;
            dirty.push(t as u32);
        }
        let list = &mut cells[t];
        if list.len() < FULL_REPACK {
            list.push((((y % s) * s + z % s) * s + x % s) as u16);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use world::coords::BlockPos;
    use world::{BlockStateId, ColumnPos, WorldBounds, WorldMap};
    use worldgen::{GenContext, Pipeline, WorldgenConfig};

    use super::LightWindow;
    use crate::world_light::{WorldLight, light_column, props_from_registry};

    const BOUNDS: WorldBounds = WorldBounds {
        min_section_y: 0,
        section_count: 8,
    };

    /// T1-35: the in-place export (changed cells only) stores exactly what
    /// the full repack stores, Single/Packed form included, for small edits
    /// (torches) and large ones (a shaft opened to the sky).
    #[test]
    fn cell_export_equals_full_repack() {
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        let reg = Arc::new(
            mods.registry_builder()
                .expect("blocks")
                .build()
                .expect("reg"),
        );
        let props = props_from_registry(&reg);
        let src = mods.read("worldgen/overworld.toml").expect("config");
        let ctx = GenContext::new(
            5,
            WorldgenConfig::from_toml(&src, &reg).expect("config"),
            BOUNDS,
        );
        let mut map = WorldMap::new(Arc::clone(&reg), BOUNDS);
        for x in -3..=3 {
            for z in -3..=3 {
                let col = Pipeline::overworld()
                    .generate(&ctx, ColumnPos { x, z })
                    .into_column(&reg)
                    .expect("bounds");
                map.insert_column(col).expect("bounds");
            }
        }
        let lit = || {
            let mut light = WorldLight::new();
            for x in -2..=2 {
                for z in -2..=2 {
                    light_column(&map, &mut light, ColumnPos { x, z }, &props).expect("lit");
                }
            }
            light
        };
        let (mut fast, mut full) = (lit(), lit());
        let (mut a, mut b) = (LightWindow::new(BOUNDS), LightWindow::new(BOUNDS));
        for (w, light) in [(&mut a, &fast), (&mut b, &full)] {
            w.recenter(ColumnPos::default());
            assert!(w.warm(&map, light, &[], &props, 25));
        }
        let torch = props(reg.state_id("core:torch").expect("torch"));
        let stone = props(reg.state_id("core:stone").expect("stone"));
        let air = props(BlockStateId::AIR);
        let mut edits = Vec::new();
        for i in 0..12 {
            let (x, z) = ((i * 7) % 48 - 16, (i * 13) % 48 - 16);
            let h = map.height(x, z).expect("loaded");
            edits.push(vec![(BlockPos::new(x, h, z), torch)]);
            edits.push(vec![(BlockPos::new(x, h, z), air)]);
            edits.push(vec![(BlockPos::new(x, h + 1, z), stone)]);
        }
        let h = map.height(3, 5).expect("loaded");
        edits.push((2..h).map(|y| (BlockPos::new(3, y, 5), air)).collect());
        edits.push(vec![(BlockPos::new(3, h + 3, 5), stone)]);
        for step in edits {
            for &(pos, p) in &step {
                a.set_block(pos, p);
                b.set_block(pos, p);
            }
            a.export(&mut fast);
            b.export_full(&mut full);
            for x in -2..=2 {
                for z in -2..=2 {
                    for y in 0..8 {
                        let sp = world::coords::SectionPos { x, y, z };
                        assert_eq!(fast.get(sp), full.get(sp), "{sp:?}");
                    }
                }
            }
        }
    }
}
