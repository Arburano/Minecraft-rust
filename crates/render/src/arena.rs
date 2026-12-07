//! A sub-allocator of ranges in large GPU buffers (T1-60, `lod.md`).
//!
//! Far meshes live in a few large vertex buffers ("blocks") instead of one
//! buffer each: uploads are `queue.write_buffer` into a free range, removals
//! return the range, and a frame binds each block once. This module is the
//! CPU side only: it hands out `(block, offset, len)` in units (vertices);
//! the renderer owns the buffers.
//!
//! **Reuse without fences.** A freed range can be handed out again at once:
//! wgpu orders `queue.write_buffer` after every earlier submission on the
//! queue, so frames already submitted read the old contents before the new
//! ones are copied in.
//!
//! **Policy.** Best fit by size (the smallest free range that fits, lowest
//! offset among equals), splitting off the rest; a freed range merges with
//! its free neighbors. A block is added when no free range fits; a request
//! larger than a block fails.

use std::collections::{BTreeMap, BTreeSet};

/// A range handed out by [`Arena::alloc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Range {
    /// Which block (buffer).
    pub block: u32,
    /// First unit in the block.
    pub offset: u32,
    /// Units.
    pub len: u32,
}

/// Usage numbers, for the debug screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArenaStats {
    /// Blocks (buffers).
    pub blocks: u32,
    /// Units handed out.
    pub used: u64,
    /// Units free in all blocks.
    pub free: u64,
    /// The largest free range.
    pub largest_free: u32,
    /// Free ranges (fragmentation: 1 per block is none).
    pub free_ranges: usize,
    /// The most units ever handed out at once.
    pub high_water: u64,
}

/// Free ranges of one block.
#[derive(Default)]
struct Block {
    /// offset → len.
    by_offset: BTreeMap<u32, u32>,
}

/// The allocator.
pub struct Arena {
    block_units: u32,
    blocks: Vec<Block>,
    /// (len, block, offset) of every free range: best fit is the first
    /// entry at or after `(len, 0, 0)`.
    by_size: BTreeSet<(u32, u32, u32)>,
    used: u64,
    high_water: u64,
}

impl Arena {
    /// An empty arena whose blocks hold `block_units` units each.
    #[must_use]
    pub fn new(block_units: u32) -> Self {
        Self {
            block_units: block_units.max(1),
            blocks: Vec::new(),
            by_size: BTreeSet::new(),
            used: 0,
            high_water: 0,
        }
    }

    /// Units per block.
    #[must_use]
    pub fn block_units(&self) -> u32 {
        self.block_units
    }

    /// Blocks so far (the renderer creates a buffer for each new one).
    #[must_use]
    pub fn blocks(&self) -> u32 {
        self.blocks.len() as u32
    }

    /// A range of `len` units, adding a block when none fits; `None` when
    /// `len` is 0 or larger than a block.
    pub fn alloc(&mut self, len: u32) -> Option<Range> {
        if len == 0 || len > self.block_units {
            return None;
        }
        let found = self.by_size.range((len, 0, 0)..).next().copied();
        let (free_len, block, offset) = match found {
            Some(f) => f,
            None => {
                let block = self.blocks.len() as u32;
                let mut b = Block::default();
                b.by_offset.insert(0, self.block_units);
                self.blocks.push(b);
                self.by_size.insert((self.block_units, block, 0));
                (self.block_units, block, 0)
            }
        };
        self.remove_free(block, offset, free_len);
        if free_len > len {
            self.insert_free(block, offset + len, free_len - len);
        }
        self.used += u64::from(len);
        self.high_water = self.high_water.max(self.used);
        Some(Range { block, offset, len })
    }

    /// Returns a range from [`Self::alloc`]; it merges with free neighbors.
    pub fn free(&mut self, r: Range) {
        let Some(b) = self.blocks.get(r.block as usize) else {
            return;
        };
        let (mut offset, mut len) = (r.offset, r.len);
        let before = b
            .by_offset
            .range(..offset)
            .next_back()
            .map(|(&o, &l)| (o, l));
        let after = b.by_offset.get(&(offset + len)).copied();
        if let Some((o, l)) = before.filter(|(o, l)| o + l == offset) {
            self.remove_free(r.block, o, l);
            offset = o;
            len += l;
        }
        if let Some(l) = after {
            self.remove_free(r.block, r.offset + r.len, l);
            len += l;
        }
        self.insert_free(r.block, offset, len);
        self.used = self.used.saturating_sub(u64::from(r.len));
    }

    /// Forgets every range; blocks stay (their buffers can be reused).
    pub fn reset(&mut self) {
        self.by_size.clear();
        for (i, b) in self.blocks.iter_mut().enumerate() {
            b.by_offset.clear();
            b.by_offset.insert(0, self.block_units);
            self.by_size.insert((self.block_units, i as u32, 0));
        }
        self.used = 0;
    }

    /// Usage numbers.
    #[must_use]
    pub fn stats(&self) -> ArenaStats {
        ArenaStats {
            blocks: self.blocks(),
            used: self.used,
            free: self.by_size.iter().map(|f| u64::from(f.0)).sum(),
            largest_free: self.by_size.iter().next_back().map_or(0, |f| f.0),
            free_ranges: self.by_size.len(),
            high_water: self.high_water,
        }
    }

    fn insert_free(&mut self, block: u32, offset: u32, len: u32) {
        if let Some(b) = self.blocks.get_mut(block as usize) {
            b.by_offset.insert(offset, len);
            self.by_size.insert((len, block, offset));
        }
    }

    fn remove_free(&mut self, block: u32, offset: u32, len: u32) {
        if let Some(b) = self.blocks.get_mut(block as usize) {
            b.by_offset.remove(&offset);
        }
        self.by_size.remove(&(len, block, offset));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The obvious allocator: a list of free ranges per block, scanned in
    /// full for the best fit, merged by sorting. Slow, easy to trust.
    struct Reference {
        units: u32,
        free: Vec<Vec<(u32, u32)>>,
    }

    impl Reference {
        fn alloc(&mut self, len: u32) -> Option<Range> {
            if len == 0 || len > self.units {
                return None;
            }
            let best = self
                .free
                .iter()
                .enumerate()
                .flat_map(|(b, list)| list.iter().map(move |&(o, l)| (l, b as u32, o)))
                .filter(|&(l, _, _)| l >= len)
                .min();
            let (l, block, offset) = match best {
                Some(b) => b,
                None => {
                    self.free.push(vec![(0, self.units)]);
                    (self.units, self.free.len() as u32 - 1, 0)
                }
            };
            let list = &mut self.free[block as usize];
            list.retain(|&(o, _)| o != offset);
            if l > len {
                list.push((offset + len, l - len));
            }
            Some(Range { block, offset, len })
        }

        fn free(&mut self, r: Range) {
            let list = &mut self.free[r.block as usize];
            list.push((r.offset, r.len));
            list.sort_unstable();
            let mut merged: Vec<(u32, u32)> = Vec::new();
            for &(o, l) in list.iter() {
                match merged.last_mut() {
                    Some(last) if last.0 + last.1 == o => last.1 += l,
                    _ => merged.push((o, l)),
                }
            }
            *list = merged;
        }
    }

    /// A small deterministic generator (no new dependency).
    fn lcg(state: &mut u64) -> u32 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*state >> 33) as u32
    }

    #[test]
    fn matches_the_reference_allocator_and_never_overlaps() {
        let mut arena = Arena::new(1_000);
        let mut reference = Reference {
            units: 1_000,
            free: Vec::new(),
        };
        let mut live: Vec<Range> = Vec::new();
        let mut seed = 7u64;
        for step in 0..5_000 {
            if live.is_empty() || lcg(&mut seed) % 3 != 0 {
                let len = 1 + lcg(&mut seed) % 300;
                let a = arena.alloc(len);
                let b = reference.alloc(len);
                assert_eq!(a, b, "step {step}: same choice as the reference");
                if let Some(r) = a {
                    for o in &live {
                        assert!(
                            o.block != r.block
                                || o.offset + o.len <= r.offset
                                || r.offset + r.len <= o.offset,
                            "step {step}: {r:?} overlaps {o:?}"
                        );
                    }
                    live.push(r);
                }
            } else {
                let i = lcg(&mut seed) as usize % live.len();
                let r = live.swap_remove(i);
                arena.free(r);
                reference.free(r);
            }
            let used: u64 = live.iter().map(|r| u64::from(r.len)).sum();
            let s = arena.stats();
            assert_eq!(s.used, used);
            assert_eq!(s.used + s.free, u64::from(s.blocks) * 1_000);
        }
        // Everything returned: one free range per block, no fragments left.
        for r in live.drain(..) {
            arena.free(r);
        }
        let s = arena.stats();
        assert_eq!(s.free_ranges, s.blocks as usize);
        assert_eq!(s.largest_free, 1_000);
        assert!(s.high_water > 1_000, "it grew past one block");
    }

    #[test]
    fn rejects_empty_and_oversized_and_resets() {
        let mut a = Arena::new(64);
        assert_eq!(a.alloc(0), None);
        assert_eq!(a.alloc(65), None);
        let r = a.alloc(64).expect("fits exactly");
        assert_eq!((r.block, r.offset), (0, 0));
        let r2 = a.alloc(1).expect("a second block");
        assert_eq!(r2.block, 1);
        a.reset();
        assert_eq!(a.stats().used, 0);
        assert_eq!(a.alloc(64).map(|r| r.block), Some(0), "blocks are reused");
    }
}
