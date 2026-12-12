//! The voxel LOD pyramid of one dimension (T1-59 part 2, ADR-0023
//! decisions 1, 4 and 6; `docs/architecture/lod.md`, "Voxel LOD sections").
//!
//! The server feeds it every generated (or loaded) column and every edited
//! section; it keeps levels 1–4 as palette [`Section`]s and never the
//! columns themselves. A voxel depends only on the child under it, so a
//! column or an edit redoes one octant per level ([`mip_octant`]) instead of
//! whole sections, and the result is the same as building every level with
//! [`crate::voxel::mip`] from all the columns (tested).
//!
//! A section is *complete* when every column under it has arrived (2 × 2
//! columns at level 1 … 16 × 16 at level 4); only complete sections are
//! served (decision 6). Sections whose contents changed are collected for
//! `LodChanged` and for re-encoding ([`Pyramid::take_changed`]).

use std::collections::{HashMap, HashSet};

use world::{BlockStateId, ColumnPos, SECTION_VOLUME, Section};

use crate::voxel::{ClassTable, MAX_VOXEL_LEVEL, MipRule, mip_octant};

/// A section position at one level: x, y (counted from the world bottom),
/// z. At level 0 it is a world section: column x, section index, column z.
pub type SectionKey = (i32, i32, i32);

type Grid = [BlockStateId; SECTION_VOLUME];

const LEVELS: usize = MAX_VOXEL_LEVEL as usize;

/// The parent of `key` one level up and the child slot `key` fills in it
/// ([`crate::voxel::child_of`] order).
#[inline]
#[must_use]
pub const fn parent_of((x, y, z): SectionKey) -> (SectionKey, usize) {
    let c = (((y & 1) * 2 + (z & 1)) * 2 + (x & 1)) as usize;
    ((x >> 1, y >> 1, z >> 1), c)
}

/// Levels 1–4 of one dimension, kept current as columns arrive and blocks
/// change.
pub struct Pyramid {
    rule: MipRule,
    table: ClassTable,
    /// Non-air sections per level (index `level - 1`); a missing key is air.
    levels: [HashMap<SectionKey, Section>; LEVELS],
    /// Columns that arrived under each level's footprint `(x, z)`.
    coverage: [HashMap<(i32, i32), u32>; LEVELS],
    columns: HashSet<ColumnPos>,
    changed: HashSet<(u8, SectionKey)>,
    /// Footprints `(level, x, z)` whose last column arrived.
    completed: Vec<(u8, i32, i32)>,
    /// The highest world section index seen (bounds the y of every level).
    max_sy: i32,
    child_buf: Box<Grid>,
    parent_buf: Box<Grid>,
    before_buf: Box<Grid>,
}

impl Pyramid {
    /// An empty pyramid that classes states with `table`.
    #[must_use]
    pub fn new(rule: MipRule, table: ClassTable) -> Self {
        Self {
            rule,
            table,
            levels: Default::default(),
            coverage: Default::default(),
            columns: HashSet::new(),
            changed: HashSet::new(),
            completed: Vec::new(),
            max_sy: 0,
            child_buf: Box::new([BlockStateId::AIR; SECTION_VOLUME]),
            parent_buf: Box::new([BlockStateId::AIR; SECTION_VOLUME]),
            before_buf: Box::new([BlockStateId::AIR; SECTION_VOLUME]),
        }
    }

    /// A generated or loaded column's sections, bottom first. Inserting a
    /// column again (regenerated, reloaded) replaces its contents and does
    /// not count it twice. Prefer [`Self::insert_columns`] for many.
    pub fn insert_column(&mut self, pos: ColumnPos, sections: &[Section]) {
        self.insert_columns([(pos, sections)]);
    }

    /// Many columns at once: every ancestor is unpacked and packed once per
    /// call instead of once per column under it.
    pub fn insert_columns<'a>(
        &mut self,
        columns: impl IntoIterator<Item = (ColumnPos, &'a [Section])>,
    ) {
        let mut groups: HashMap<SectionKey, Vec<(usize, &'a Section)>> = HashMap::new();
        for (pos, sections) in columns {
            if self.columns.insert(pos) {
                for (i, cov) in self.coverage.iter_mut().enumerate() {
                    let shift = i + 1;
                    let foot = (pos.x >> shift, pos.z >> shift);
                    let n = cov.entry(foot).or_insert(0);
                    *n += 1;
                    if *n == 1 << (2 * shift) {
                        let level = u8::try_from(shift).unwrap_or(MAX_VOXEL_LEVEL);
                        self.completed.push((level, foot.0, foot.1));
                    }
                }
            }
            let top = i32::try_from(sections.len()).unwrap_or(i32::MAX) - 1;
            self.max_sy = self.max_sy.max(top);
            for (sy, s) in sections.iter().enumerate() {
                let key = (pos.x, i32::try_from(sy).unwrap_or(i32::MAX), pos.z);
                let (pk, c) = parent_of(key);
                groups.entry(pk).or_default().push((c, s));
            }
        }
        self.apply_level1(groups);
    }

    /// One world section changed (an edit): section `sy` of column `pos`.
    /// Redoes one octant per level, stopping where nothing changed.
    pub fn section_changed(&mut self, pos: ColumnPos, sy: usize, section: &Section) {
        let key = (pos.x, i32::try_from(sy).unwrap_or(i32::MAX), pos.z);
        let (pk, c) = parent_of(key);
        self.apply_level1(HashMap::from([(pk, vec![(c, section)])]));
    }

    /// The section at `level` (1–4) and `key`; `None` is all air (or not
    /// built yet, see [`Self::complete`]).
    #[must_use]
    pub fn section(&self, level: u8, key: SectionKey) -> Option<&Section> {
        let i = usize::from(level).checked_sub(1)?;
        self.levels.get(i)?.get(&key)
    }

    /// Whether every column under the section at `level` and `key` arrived.
    #[must_use]
    pub fn complete(&self, level: u8, (x, _, z): SectionKey) -> bool {
        let Some(i) = usize::from(level).checked_sub(1) else {
            return false;
        };
        let Some(cov) = self.coverage.get(i) else {
            return false;
        };
        let side = 1u32 << level;
        cov.get(&(x, z)).copied().unwrap_or(0) >= side * side
    }

    /// The sections whose contents changed since the last call, sorted by
    /// level then key.
    pub fn take_changed(&mut self) -> Vec<(u8, SectionKey)> {
        let mut v: Vec<_> = self.changed.drain().collect();
        v.sort_unstable();
        v
    }

    /// Every section (air ones too, up to the highest section seen) whose
    /// footprint became complete since the last call (its last column
    /// arrived), sorted. They may not have changed, so
    /// [`Self::take_changed`] does not list them; the air ones matter to a
    /// server that kept copies from an earlier run.
    pub fn newly_complete(&mut self) -> Vec<(u8, SectionKey)> {
        let mut out = Vec::new();
        for (level, x, z) in self.completed.drain(..) {
            for y in 0..=self.max_sy >> level {
                out.push((level, (x, y, z)));
            }
        }
        out.sort_unstable();
        out
    }

    /// The highest world section seen, plus one (the world's height in
    /// sections once its first column arrived); 0 until then.
    #[must_use]
    pub fn height_sections(&self) -> i32 {
        self.max_sy + 1
    }

    /// Non-air sections per level (index `level - 1`).
    #[must_use]
    pub fn sections_per_level(&self) -> [usize; LEVELS] {
        std::array::from_fn(|i| self.levels[i].len())
    }

    /// Palette memory of every section, in bytes.
    #[must_use]
    pub fn storage_bytes(&self) -> usize {
        self.levels
            .iter()
            .flat_map(HashMap::values)
            .map(Section::storage_bytes)
            .sum()
    }

    /// Level 1 from world sections grouped by parent, then up.
    fn apply_level1(&mut self, groups: HashMap<SectionKey, Vec<(usize, &Section)>>) {
        let mut touched = Vec::new();
        for (pk, kids) in groups {
            let mut w = self.work(0);
            if w.update(pk, &kids) {
                touched.push(pk);
            }
        }
        self.propagate(touched);
    }

    /// Carries changed level-1 sections up to level 4, one update per
    /// parent.
    fn propagate(&mut self, mut touched: Vec<SectionKey>) {
        for level in 2..=MAX_VOXEL_LEVEL {
            if touched.is_empty() {
                return;
            }
            let mut groups: HashMap<SectionKey, Vec<(usize, SectionKey)>> = HashMap::new();
            for key in touched.drain(..) {
                let (pk, c) = parent_of(key);
                groups.entry(pk).or_default().push((c, key));
            }
            let li = usize::from(level) - 1;
            let (lo, hi) = self.levels.split_at_mut(li);
            let below = &lo[li - 1];
            let mut w = Work {
                map: &mut hi[0],
                changed: &mut self.changed,
                child_buf: &mut self.child_buf,
                parent_buf: &mut self.parent_buf,
                before_buf: &mut self.before_buf,
                rule: self.rule,
                table: &self.table,
                level,
            };
            for (pk, kids) in groups {
                let kids: Vec<(usize, Option<&Section>)> =
                    kids.into_iter().map(|(c, k)| (c, below.get(&k))).collect();
                if w.update_opt(pk, &kids) {
                    touched.push(pk);
                }
            }
        }
    }

    fn work(&mut self, li: usize) -> Work<'_> {
        Work {
            map: &mut self.levels[li],
            changed: &mut self.changed,
            child_buf: &mut self.child_buf,
            parent_buf: &mut self.parent_buf,
            before_buf: &mut self.before_buf,
            rule: self.rule,
            table: &self.table,
            level: u8::try_from(li + 1).unwrap_or(1),
        }
    }
}

/// The borrows one level's update needs.
struct Work<'a> {
    map: &'a mut HashMap<SectionKey, Section>,
    changed: &'a mut HashSet<(u8, SectionKey)>,
    child_buf: &'a mut Grid,
    parent_buf: &'a mut Grid,
    before_buf: &'a mut Grid,
    rule: MipRule,
    table: &'a ClassTable,
    level: u8,
}

impl Work<'_> {
    fn update(&mut self, pkey: SectionKey, kids: &[(usize, &Section)]) -> bool {
        let kids: Vec<(usize, Option<&Section>)> =
            kids.iter().map(|&(c, s)| (c, Some(s))).collect();
        self.update_opt(pkey, &kids)
    }

    /// Redoes the octants `kids` (slot, section; `None` or all air is air)
    /// fill in the parent at `pkey`. Returns whether its contents changed.
    fn update_opt(&mut self, pkey: SectionKey, kids: &[(usize, Option<&Section>)]) -> bool {
        let solid = |s: &Option<&Section>| s.is_some_and(|s| !s.all_air());
        match self.map.get(&pkey) {
            Some(p) => p.unpack_into(self.parent_buf),
            None if !kids.iter().any(|(_, s)| solid(s)) => return false,
            None => self.parent_buf.fill(BlockStateId::AIR),
        }
        self.before_buf.copy_from_slice(&self.parent_buf[..]);
        for (c, s) in kids {
            let child = match s {
                Some(s) if !s.all_air() => {
                    s.unpack_into(self.child_buf);
                    Some(&*self.child_buf)
                }
                _ => None,
            };
            mip_octant(
                self.parent_buf,
                child,
                *c,
                self.level,
                self.rule,
                self.table,
            );
        }
        if self.before_buf[..] == self.parent_buf[..] {
            return false;
        }
        if self.parent_buf.iter().all(|&s| s == BlockStateId::AIR) {
            self.map.remove(&pkey);
        } else {
            self.map.insert(pkey, Section::from_blocks(self.parent_buf));
        }
        self.changed.insert((self.level, pkey));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel::{VoxelClass, index, mip};

    const AIR: BlockStateId = BlockStateId::AIR;
    const STONE: BlockStateId = BlockStateId(1);
    const DIRT: BlockStateId = BlockStateId(2);
    const GRASS: BlockStateId = BlockStateId(3);
    const WATER: BlockStateId = BlockStateId(4);
    const LEAVES: BlockStateId = BlockStateId(5);

    fn class(s: BlockStateId) -> VoxelClass {
        match s {
            AIR => VoxelClass::Air,
            WATER => VoxelClass::Blended,
            LEAVES => VoxelClass::Cutout,
            _ => VoxelClass::Opaque,
        }
    }

    struct Rng(u32);
    impl Rng {
        fn next(&mut self, n: u32) -> u32 {
            self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (self.0 >> 8) % n
        }
    }

    const COLS: i32 = 4;
    const SECTIONS: usize = 4;

    /// Hilly terrain with water, trees' leaves and caves over `COLS²`
    /// columns starting at (-2, -2) (negative coordinates included).
    fn terrain(rng: &mut Rng) -> HashMap<SectionKey, Box<Grid>> {
        let mut w = HashMap::new();
        for cx in -2..COLS - 2 {
            for cz in -2..COLS - 2 {
                for sy in 0..SECTIONS {
                    let mut g = Box::new([AIR; SECTION_VOLUME]);
                    for y in 0..16 {
                        for z in 0..16 {
                            for x in 0..16 {
                                let (wx, wy, wz) = (cx * 16 + x, (sy * 16 + y) as i32, cz * 16 + z);
                                let h =
                                    20 + ((wx * 3 + wz * 5) % 17).abs() + (wx / 7 - wz / 9).abs();
                                g[index(x as usize, y, z as usize)] = if wy < h - 3 {
                                    if rng.next(23) == 0 { AIR } else { STONE }
                                } else if wy < h {
                                    DIRT
                                } else if wy == h {
                                    GRASS
                                } else if wy < 26 {
                                    WATER
                                } else if wy < h + 6 && rng.next(5) == 0 {
                                    LEAVES
                                } else {
                                    AIR
                                };
                            }
                        }
                    }
                    w.insert((cx, sy as i32, cz), g);
                }
            }
        }
        w
    }

    fn section_of(g: &Grid) -> Section {
        Section::from_blocks(g)
    }

    /// Every level built whole with the reference mip.
    fn reference(level0: &HashMap<SectionKey, Box<Grid>>) -> Vec<HashMap<SectionKey, Box<Grid>>> {
        let mut out = Vec::new();
        let mut below: HashMap<SectionKey, Box<Grid>> = level0.clone();
        for level in 1..=MAX_VOXEL_LEVEL {
            let mut keys: Vec<SectionKey> = below.keys().map(|&k| parent_of(k).0).collect();
            keys.sort_unstable();
            keys.dedup();
            let mut next = HashMap::new();
            for k in keys {
                let kids: [Option<&Grid>; 8] = std::array::from_fn(|c| {
                    let (dx, dz, dy) = ((c & 1) as i32, ((c >> 1) & 1) as i32, (c >> 2) as i32);
                    below
                        .get(&(k.0 * 2 + dx, k.1 * 2 + dy, k.2 * 2 + dz))
                        .map(|g| &**g)
                });
                let g = mip(kids, level, MipRule::PROPOSED, &class);
                if g.iter().any(|&s| s != AIR) {
                    next.insert(k, g);
                }
            }
            out.push(next.clone());
            below = next;
        }
        out
    }

    fn assert_matches(p: &Pyramid, level0: &HashMap<SectionKey, Box<Grid>>, what: &str) {
        let want = reference(level0);
        for (i, want) in want.iter().enumerate() {
            let level = i as u8 + 1;
            assert_eq!(
                p.sections_per_level()[i],
                want.len(),
                "{what}: level {level} count"
            );
            for (k, g) in want {
                let mut got = Box::new([AIR; SECTION_VOLUME]);
                p.section(level, *k)
                    .unwrap_or_else(|| panic!("{what}: level {level} {k:?} missing"))
                    .unpack_into(&mut got);
                assert!(got == *g, "{what}: level {level} {k:?} differs");
            }
        }
    }

    fn pyramid() -> Pyramid {
        Pyramid::new(MipRule::PROPOSED, ClassTable::from_fn(8, class))
    }

    fn column(level0: &HashMap<SectionKey, Box<Grid>>, x: i32, z: i32) -> Vec<Section> {
        (0..SECTIONS as i32)
            .map(|sy| section_of(&level0[&(x, sy, z)]))
            .collect()
    }

    #[test]
    fn parent_of_matches_child_order() {
        assert_eq!(parent_of((0, 0, 0)), ((0, 0, 0), 0));
        assert_eq!(parent_of((1, 0, 0)), ((0, 0, 0), 1));
        assert_eq!(parent_of((0, 0, 1)), ((0, 0, 0), 2));
        assert_eq!(parent_of((0, 1, 0)), ((0, 0, 0), 4));
        assert_eq!(parent_of((-1, 3, -2)), ((-1, 1, -1), 5));
    }

    #[test]
    fn built_column_by_column_matches_the_reference() {
        let mut rng = Rng(5);
        let level0 = terrain(&mut rng);
        let mut order: Vec<(i32, i32)> = (-2..COLS - 2)
            .flat_map(|x| (-2..COLS - 2).map(move |z| (x, z)))
            .collect();
        for i in (1..order.len()).rev() {
            order.swap(i, rng.next(i as u32 + 1) as usize);
        }
        let mut p = pyramid();
        for &(x, z) in &order {
            p.insert_column(ColumnPos { x, z }, &column(&level0, x, z));
        }
        assert_matches(&p, &level0, "after inserting");
        // In batches (as the generator delivers them): the same pyramid.
        let mut b = pyramid();
        let cols: Vec<(ColumnPos, Vec<Section>)> = order
            .iter()
            .map(|&(x, z)| (ColumnPos { x, z }, column(&level0, x, z)))
            .collect();
        for chunk in cols.chunks(5) {
            b.insert_columns(chunk.iter().map(|(p, s)| (*p, s.as_slice())));
        }
        assert_matches(&b, &level0, "after inserting in batches");
        assert!(!p.take_changed().is_empty());
        // The same columns again change nothing and are not counted twice.
        for &(x, z) in &order {
            p.insert_column(ColumnPos { x, z }, &column(&level0, x, z));
        }
        assert!(p.take_changed().is_empty());
        assert!(p.complete(1, (-1, 0, -1)));
        assert!(p.complete(1, (0, 3, 0)));
        assert!(!p.complete(2, (0, 0, 0)), "only 4 of its 16 columns");
        assert!(!p.complete(2, (-1, 0, -1)), "only 4 of its 16 columns");
    }

    #[test]
    fn completeness_counts_columns() {
        let mut rng = Rng(9);
        let level0 = terrain(&mut rng);
        let mut p = pyramid();
        for (x, z) in [(0, 0), (1, 0), (0, 1)] {
            p.insert_column(ColumnPos { x, z }, &column(&level0, x, z));
            assert!(!p.complete(1, (0, 0, 0)));
        }
        p.insert_column(ColumnPos { x: 1, z: 1 }, &column(&level0, 1, 1));
        assert!(
            p.complete(1, (0, 5, 0)),
            "any y: completeness is per footprint"
        );
        assert!(!p.complete(0, (0, 0, 0)));
        let done = p.newly_complete();
        assert!(
            !done.is_empty()
                && done
                    .iter()
                    .all(|&(l, (x, _, z))| l == 1 && (x, z) == (0, 0))
        );
        assert!(p.newly_complete().is_empty());
    }

    #[test]
    fn edits_keep_it_equal_to_the_reference() {
        let mut rng = Rng(11);
        let mut level0 = terrain(&mut rng);
        let mut p = pyramid();
        for x in -2..COLS - 2 {
            for z in -2..COLS - 2 {
                p.insert_column(ColumnPos { x, z }, &column(&level0, x, z));
            }
        }
        p.take_changed();
        let states = [AIR, STONE, DIRT, WATER, LEAVES];
        for n in 0..300 {
            let (x, z) = (
                rng.next(COLS as u32) as i32 - 2,
                rng.next(COLS as u32) as i32 - 2,
            );
            let sy = rng.next(SECTIONS as u32) as usize;
            let g = level0.get_mut(&(x, sy as i32, z)).expect("section");
            // Mostly single blocks, sometimes a whole 4³ box (a build).
            let (bx, by, bz) = (
                rng.next(16) as usize,
                rng.next(16) as usize,
                rng.next(16) as usize,
            );
            let s = states[rng.next(5) as usize];
            if n % 10 == 0 {
                for y in by & !3..(by & !3) + 4 {
                    for zz in bz & !3..(bz & !3) + 4 {
                        for xx in bx & !3..(bx & !3) + 4 {
                            g[index(xx, y, zz)] = s;
                        }
                    }
                }
            } else {
                g[index(bx, by, bz)] = s;
            }
            p.section_changed(ColumnPos { x, z }, sy, &section_of(g));
        }
        assert_matches(&p, &level0, "after 300 edits");
        // Clearing everything leaves no section at any level.
        for g in level0.values_mut() {
            g.fill(AIR);
        }
        for x in -2..COLS - 2 {
            for z in -2..COLS - 2 {
                p.insert_column(ColumnPos { x, z }, &column(&level0, x, z));
            }
        }
        assert_eq!(p.sections_per_level(), [0; LEVELS]);
        assert_eq!(p.storage_bytes(), 0);
    }

    #[test]
    fn an_edit_that_changes_nothing_reports_nothing() {
        let mut rng = Rng(2);
        let level0 = terrain(&mut rng);
        let mut p = pyramid();
        p.insert_column(ColumnPos { x: 0, z: 0 }, &column(&level0, 0, 0));
        p.take_changed();
        p.section_changed(
            ColumnPos { x: 0, z: 0 },
            1,
            &section_of(&level0[&(0, 1, 0)]),
        );
        assert!(p.take_changed().is_empty());
    }
}
