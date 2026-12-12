//! Air nobody can see (ADR-0024, `docs/adr/0024-enclosed-air-in-voxel-lod.md`):
//! the air of a section column that is not reached from the sky within
//! that column is filled before the section is served, so the far view
//! does not draw the walls of caves.
//!
//! A voxel is *open* when a path of air leads from it to the column's top
//! layer: the space under an overhang, an arch or a tree's crown, and the
//! cave behind a mouth, whichever way the path bends (a pocket that opens
//! downwards is open too). Every other air voxel is *enclosed*. The flood
//! is a flood fill from the top layer, six ways, a test compares it with
//! the obvious one on random columns, one voxel layer at a time: a row of
//! 16 cells is one bitmask, and a run of air that holds an open cell is
//! taken whole.

use world::{BlockStateId, SECTION_VOLUME, Section};

/// Which voxels of one section column are enclosed air.
pub struct EnclosedAir {
    /// Per voxel row of the column last scanned, `(layer * 16 + z)` with
    /// the layer counted from the world bottom: the enclosed cells, x as
    /// bits.
    enclosed: Vec<u16>,
    /// The column's air while it is scanned, the same layout.
    air: Vec<u16>,
    /// The flood's worklist: a layer and the cells just opened in it.
    front: Vec<(usize, [u16; 16])>,
    /// One section as blocks while its rows are read (YZX order).
    blocks: Box<[BlockStateId; SECTION_VOLUME]>,
}

impl Default for EnclosedAir {
    fn default() -> Self {
        Self {
            enclosed: Vec::new(),
            air: Vec::new(),
            front: Vec::new(),
            blocks: Box::new([BlockStateId::AIR; SECTION_VOLUME]),
        }
    }
}

impl EnclosedAir {
    /// Empty buffers (once per thread).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans a section column: `column[y]` is its section y from the world
    /// bottom up (a missing one is all air). Returns the sections that
    /// hold enclosed air, bit `y` set (a column of at most 64 sections);
    /// [`Self::fill`] then fills each of them.
    pub fn scan(&mut self, column: &[Option<&Section>]) -> u64 {
        let layers = column.len() * 16;
        self.enclosed.clear();
        self.enclosed.resize(layers * 16, 0);
        self.air.clear();
        self.air.resize(layers * 16, 0);
        for (y, section) in column.iter().enumerate() {
            // A missing section and one that is all air: a row of air
            // everywhere, nothing to read.
            if section.is_none_or(|s| s.all_air()) {
                self.air[y * 256..][..256].fill(!0);
                continue;
            }
            let Some(s) = section else {
                continue;
            };
            if !s.may_contain(|b| b == BlockStateId::AIR) {
                continue;
            }
            s.unpack_into(&mut self.blocks);
            for i in 0..SECTION_VOLUME {
                if self.blocks[i] == BlockStateId::AIR {
                    let (vy, z, x) = (i / 256, i / 16 % 16, i % 16);
                    self.air[(y * 16 + vy) * 16 + z] |= 1 << x;
                }
            }
        }
        // The flood starts in the top layer's air.
        self.front.clear();
        if layers > 0 {
            let top: [u16; 16] = self.air[(layers - 1) * 16..]
                .first_chunk()
                .copied()
                .unwrap_or([0; 16]);
            self.front.push((layers - 1, top));
        }
        while let Some((layer, seed)) = self.front.pop() {
            // Air not open yet, and the seeded cells among them.
            let (mut free, mut new) = ([0u16; 16], [0u16; 16]);
            for z in 0..16 {
                let i = layer * 16 + z;
                free[z] = self.air[i] & !self.enclosed[i];
                new[z] = seed[z] & free[z];
            }
            spread(&mut new, &free);
            if new.iter().all(|r| *r == 0) {
                continue;
            }
            for (z, row) in new.into_iter().enumerate() {
                self.enclosed[layer * 16 + z] |= row;
            }
            // The cells just opened reach the layers under and over them.
            if layer + 1 < layers {
                self.front.push((layer + 1, new));
            }
            if layer > 0 {
                self.front.push((layer - 1, new));
            }
        }
        // `enclosed` held the open cells; what stayed closed is enclosed.
        let mut filled = 0u64;
        for layer in 0..layers {
            let mut any = false;
            for z in 0..16 {
                let i = layer * 16 + z;
                self.enclosed[i] = self.air[i] & !self.enclosed[i];
                any |= self.enclosed[i] != 0;
            }
            if any && layer / 16 < 64 {
                filled |= 1 << (layer / 16);
            }
        }
        filled
    }

    /// Fills the enclosed air of section `y` of the column last scanned
    /// (a bit of [`Self::scan`]'s result) with `state`.
    pub fn fill(&self, y: usize, section: &mut Section, state: BlockStateId) {
        for vy in 0..16 {
            for z in 0..16 {
                let Some(&cells) = self.enclosed.get((y * 16 + vy) * 16 + z) else {
                    return;
                };
                for x in 0..16 {
                    if cells >> x & 1 == 1 {
                        section.set((vy * 16 + z) * 16 + x, state);
                    }
                }
            }
        }
    }
}

/// Closes `open` of one layer: an air cell next to an open one (±x, ±z)
/// is open too, until nothing changes.
fn spread(open: &mut [u16; 16], air: &[u16; 16]) {
    loop {
        let mut changed = false;
        for z in 0..16 {
            let m = air[z];
            let sides = match z {
                0 => open[1],
                15 => open[14],
                _ => open[z - 1] | open[z + 1],
            };
            let next = fill_row(open[z] | sides, m);
            if next != open[z] {
                open[z] = next;
                changed = true;
            }
        }
        if !changed {
            return;
        }
    }
}

/// `seed` grown along the runs of `m`: a run of cells that holds one of
/// them is taken whole (and nothing beyond a gap).
fn fill_row(seed: u16, m: u16) -> u16 {
    let (mut grown, mut rest) = (0, m);
    while rest != 0 {
        let start = rest.trailing_zeros();
        let low = rest >> start;
        let len = (!low).trailing_zeros();
        let run = (u32::from(low) & ((1u32 << len) - 1)) as u16;
        if seed >> start & run != 0 {
            grown |= run << start;
        }
        rest &= !(run << start);
    }
    grown
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: BlockStateId = BlockStateId(1);

    /// A section from its cells, given as `(vy, z, x)`.
    fn section(mut cells: impl FnMut(usize, usize, usize) -> bool) -> Section {
        let mut s = Section::new();
        for i in 0..SECTION_VOLUME {
            if cells(i / 256, i / 16 % 16, i % 16) {
                s.set(i, STONE);
            }
        }
        s
    }

    /// Whether the cell `(vy, z, x)` of section `y` is enclosed air in the
    /// column [`EnclosedAir::scan`] read last.
    fn enclosed_at(filler: &EnclosedAir, y: usize) -> impl Fn(usize, usize, usize) -> bool + '_ {
        move |vy, z, x| filler.enclosed[(y * 16 + vy) * 16 + z] >> x & 1 == 1
    }

    #[test]
    fn air_under_a_roof_is_enclosed_and_the_rest_stays() {
        let (stone, air) = (section(|_, _, _| true), Section::new());
        let mut f = EnclosedAir::new();
        // A solid section, with air below and above it.
        assert_eq!(f.scan(&[Some(&air), Some(&stone), Some(&air)]), 1 << 0);
        assert!(enclosed_at(&f, 0)(7, 3, 5) && enclosed_at(&f, 0)(0, 15, 0));
        assert!(
            !enclosed_at(&f, 2)(7, 3, 5),
            "the air over the roof is open"
        );
        // What `fill` writes.
        let mut copy = air.clone();
        f.fill(0, &mut copy, STONE);
        assert_eq!(copy.non_air(), SECTION_VOLUME as u16);
        // Nothing to fill: solid, open air, a missing section, no section.
        assert_eq!(f.scan(&[Some(&stone)]), 0);
        assert_eq!(f.scan(&[Some(&air), Some(&air)]), 0);
        assert_eq!(f.scan(&[None, Some(&air)]), 0);
        assert_eq!(f.scan(&[]), 0);
        // A cavity between two solid sections.
        assert_eq!(f.scan(&[Some(&stone), Some(&air), Some(&stone)]), 1 << 1);
    }

    #[test]
    fn air_under_an_overhang_is_reached_from_the_side() {
        let mut f = EnclosedAir::new();
        // A floor, a hovering slab (x 4..12) over air, open air above.
        let overhang = section(|vy, _, x| vy == 0 || (vy == 2 && (4..12).contains(&x)));
        assert_eq!(
            f.scan(&[Some(&overhang), None]),
            0,
            "the air under the slab is open"
        );
        // The same slab as the roof of a room between a floor and walls.
        let room = section(|vy, z, x| {
            vy == 0
                || (vy == 2 && (4..12).contains(&x) && (4..12).contains(&z))
                || (vy == 1
                    && (4..12).contains(&x)
                    && (4..12).contains(&z)
                    && ([4, 11].contains(&x) || [4, 11].contains(&z)))
        });
        assert_eq!(
            f.scan(&[Some(&room), None]),
            1,
            "the air in the room is enclosed"
        );
        let cell = enclosed_at(&f, 0);
        for at in [(1, 7, 7), (1, 5, 5), (1, 10, 10), (1, 5, 10)] {
            assert!(cell(at.0, at.1, at.2), "room {at:?}");
        }
        for at in [
            (0, 7, 7),
            (2, 7, 7),
            (1, 4, 4),
            (1, 11, 7),
            (1, 1, 1),
            (3, 7, 7),
        ] {
            assert!(!cell(at.0, at.1, at.2), "{at:?}");
        }
    }

    /// A shaft from the top, a tunnel at its foot and a pocket over the
    /// tunnel's far end: the pocket is reached only by going up again.
    fn bell(tunnel_end: usize) -> Section {
        section(|vy, z, x| {
            !((x == 0 && z == 0 && (1..=15).contains(&vy))
                || (z == 0 && x <= tunnel_end && vy == 5)
                || (z == 0 && (4..=6).contains(&x) && (6..=9).contains(&vy)))
        })
    }

    #[test]
    fn a_pocket_over_a_tunnel_is_reached_by_going_up_again() {
        let mut f = EnclosedAir::new();
        assert_eq!(
            f.scan(&[Some(&bell(8)), None]),
            0,
            "open through the tunnel"
        );
        // The tunnel stops short of the pocket: the pocket is enclosed.
        assert_eq!(f.scan(&[Some(&bell(2))]), 1);
        let cell = enclosed_at(&f, 0);
        for at in [(9, 0, 5), (6, 0, 4), (7, 0, 6)] {
            assert!(cell(at.0, at.1, at.2), "pocket {at:?}");
        }
        for at in [(5, 0, 2), (15, 0, 0), (5, 0, 3), (10, 0, 5), (6, 1, 5)] {
            assert!(!cell(at.0, at.1, at.2), "{at:?}");
        }
    }

    /// The obvious way: a flood fill from the top layer, six ways, with a
    /// queue over the whole column. Slow, easy to trust.
    fn reference(column: &[Option<Section>]) -> Vec<bool> {
        let mut blocks = vec![BlockStateId::AIR; column.len() * SECTION_VOLUME];
        for (y, s) in column.iter().enumerate() {
            if let Some(s) = s {
                let mut buf = [BlockStateId::AIR; SECTION_VOLUME];
                s.unpack_into(&mut buf);
                blocks[y * SECTION_VOLUME..][..SECTION_VOLUME].copy_from_slice(&buf);
            }
        }
        let layers = column.len() * 16;
        let at = |y: i32, z: i32, x: i32| -> Option<usize> {
            (y >= 0 && y < layers as i32 && (0..16).contains(&z) && (0..16).contains(&x))
                .then(|| (y as usize * 16 + z as usize) * 16 + x as usize)
        };
        let mut open = vec![false; blocks.len()];
        let mut queue = Vec::new();
        for i in blocks.len().saturating_sub(256)..blocks.len() {
            if blocks[i] == BlockStateId::AIR {
                open[i] = true;
                queue.push(i);
            }
        }
        while let Some(i) = queue.pop() {
            let (y, z, x) = (i / 256, i / 16 % 16, i % 16);
            for (dy, dz, dx) in [
                (-1, 0, 0),
                (1, 0, 0),
                (0, -1, 0),
                (0, 1, 0),
                (0, 0, -1),
                (0, 0, 1),
            ] {
                if let Some(j) = at(y as i32 + dy, z as i32 + dz, x as i32 + dx)
                    && blocks[j] == BlockStateId::AIR
                    && !open[j]
                {
                    open[j] = true;
                    queue.push(j);
                }
            }
        }
        blocks
            .iter()
            .zip(&open)
            .map(|(b, o)| *b == BlockStateId::AIR && !*o)
            .collect()
    }

    #[test]
    fn the_flood_matches_the_obvious_one_on_random_columns() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as u32
        };
        let mut f = EnclosedAir::new();
        // A small deterministic generator (no new dependency).
        for percent_air in [0, 15, 30, 45, 55, 65, 80, 100] {
            for round in 0..30 {
                let n = 1 + next() as usize % 3;
                let column: Vec<Option<Section>> = (0..n)
                    .map(|_| {
                        let s = section(|_, _, _| next() % 100 < percent_air);
                        (!s.all_air()).then_some(s)
                    })
                    .collect();
                let want = reference(&column);
                let refs: Vec<Option<&Section>> = column.iter().map(|s| s.as_ref()).collect();
                let bits = f.scan(&refs);
                for y in 0..n {
                    let cell = enclosed_at(&f, y);
                    for vy in 0..16 {
                        for z in 0..16 {
                            for x in 0..16 {
                                let i = (y * 16 + vy) * 256 + z * 16 + x;
                                assert_eq!(
                                    cell(vy, z, x),
                                    want[i],
                                    "{n} sections, {percent_air} % air, round {round}, cell {i}"
                                );
                            }
                        }
                    }
                    // The bit says whether the section holds any.
                    let holds = (0..SECTION_VOLUME).any(|i| cell(i / 256, i / 16 % 16, i % 16));
                    assert_eq!(bits >> y & 1 == 1, holds, "section {y}");
                }
            }
        }
    }
}
