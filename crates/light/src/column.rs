//! Initial light of a run of sections of one column in a single tall box
//! (T1-34, `docs/architecture/lighting.md`, "Tall boxes for initial light").
//!
//! Lighting each section as the exact center of its own 3×3×3 snapshot loads
//! 27 sections and relights 48³ cells per section, so neighbors are read and
//! relit again and again. A box of the 3×3 columns around the column, from
//! one section below a run of sections to one section above it, gives every
//! section of the run the same exact result (light travels at most 15
//! blocks, and each of them is 16 or more cells from the box's faces) with
//! one load and one BFS: `(k + 2) · 16 · 48²` cells instead of `k · 48³`.
//!
//! The grid uses the snapshot's padded layout (y outermost, one sentinel
//! cell of opacity 15 on every side), so the BFS is the same code with the
//! same neighbor offsets; only the number of y layers differs.

use std::cell::RefCell;

use world::coords::SectionPos;
use world::{BlockStateId, ColumnPos, SECTION_SIZE, SECTION_VOLUME, WorldMap};

use crate::neighborhood::{Channel, EDGE, LightProps, P, P2, relight_channel};
use crate::nibbles::{MAX_LIGHT, Nibbles, SectionLight};
use crate::world_light::{SectionSlot, WorldLight, WorldLightError, section_at};

/// Reused grids: after warm-up a box only allocates if it is taller than
/// any before on this thread.
struct ColumnBox {
    opacity: Vec<u8>,
    block: Channel,
    sky: Channel,
    inc: Vec<u32>,
    ids: Box<[BlockStateId; SECTION_VOLUME]>,
}

thread_local! {
    static SCRATCH: RefCell<Option<ColumnBox>> = const { RefCell::new(None) };
}

#[inline]
fn padded(x: usize, y: usize, z: usize) -> usize {
    ((y + 1) * P + (z + 1)) * P + (x + 1)
}

/// Lights sections `first..=last` of column `pos` (all inside the world)
/// and stores them in `light`. The blocks of the 3×3 columns around must be
/// loaded; no stored light is read.
pub(crate) fn light_run(
    map: &WorldMap,
    light: &mut WorldLight,
    pos: ColumnPos,
    first: i32,
    last: i32,
    props: &impl Fn(BlockStateId) -> LightProps,
) -> Result<(), WorldLightError> {
    SCRATCH.with(|cell| {
        let mut slot = cell.borrow_mut();
        let b = slot.get_or_insert_with(|| ColumnBox {
            opacity: Vec::new(),
            block: Channel::with_len(0),
            sky: Channel::with_len(0),
            inc: Vec::new(),
            ids: Box::new([BlockStateId::AIR; SECTION_VOLUME]),
        });
        b.light(map, light, pos, first, last, props)
    })
}

impl ColumnBox {
    fn light(
        &mut self,
        map: &WorldMap,
        light: &mut WorldLight,
        pos: ColumnPos,
        first: i32,
        last: i32,
        props: &impl Fn(BlockStateId) -> LightProps,
    ) -> Result<(), WorldLightError> {
        let s = SECTION_SIZE as usize;
        // Sections of the box: one below the run, the run, one above.
        let n = (last - first + 3) as usize;
        let height = n * s;
        let len = P2 * (height + 2);
        reset(&mut self.opacity, len, MAX_LIGHT);
        reset(&mut self.block.src, len, 0);
        reset(&mut self.sky.src, len, 0);
        self.block.light.resize(len, 0);
        self.sky.light.resize(len, 0);
        let base_y = first - 1;
        for dy in 0..n {
            for dz in 0..3 {
                for dx in 0..3 {
                    let sp = SectionPos {
                        x: pos.x + dx as i32 - 1,
                        y: base_y + dy as i32,
                        z: pos.z + dz as i32 - 1,
                    };
                    match section_at(map, sp)? {
                        SectionSlot::Loaded(section) if section.palette_len() == 1 => {
                            self.fill(dx, dy, dz, props(section.get(0)));
                        }
                        SectionSlot::Loaded(section) => {
                            section.unpack_into(&mut self.ids);
                            for (j, &id) in self.ids.iter().enumerate() {
                                let p = props(id);
                                let i = padded(
                                    dx * s + j % s,
                                    dy * s + j / (s * s),
                                    dz * s + j / s % s,
                                );
                                self.opacity[i] = p.opacity;
                                self.block.src[i] = p.emission;
                            }
                        }
                        SectionSlot::AboveWorld => self.fill(dx, dy, dz, LightProps::AIR),
                        SectionSlot::BelowWorld => {}
                    }
                }
            }
        }
        // Direct sky: a column open above the box (heightmap) is a source
        // from the box's top down to its first block with opacity > 0, as
        // in a snapshot.
        let (ox, oz) = ((pos.x - 1) * SECTION_SIZE, (pos.z - 1) * SECTION_SIZE);
        let top = base_y * SECTION_SIZE + height as i32;
        for z in 0..EDGE {
            for x in 0..EDGE {
                let h = map
                    .height(ox + x as i32, oz + z as i32)
                    .ok_or(WorldLightError::NotLoaded(pos))?;
                if h > top {
                    continue;
                }
                let mut y = height;
                while y > 0 && self.opacity[padded(x, y - 1, z)] == 0 {
                    y -= 1;
                    self.sky.src[padded(x, y, z)] = MAX_LIGHT;
                }
            }
        }
        relight_channel::<P>(&mut self.block, &self.opacity, &mut self.inc);
        relight_channel::<P>(&mut self.sky, &self.opacity, &mut self.inc);
        let (mut bl, mut sl) = ([0u8; SECTION_VOLUME], [0u8; SECTION_VOLUME]);
        for dy in 1..n - 1 {
            for (j, (b, k)) in bl.iter_mut().zip(sl.iter_mut()).enumerate() {
                let i = padded(s + j % s, dy * s + j / (s * s), s + j / s % s);
                *b = self.block.light[i];
                *k = self.sky.light[i];
            }
            light.insert(
                SectionPos {
                    x: pos.x,
                    y: base_y + dy as i32,
                    z: pos.z,
                },
                SectionLight {
                    block: Nibbles::from_levels(&bl),
                    sky: Nibbles::from_levels(&sl),
                },
            );
        }
        Ok(())
    }

    fn fill(&mut self, dx: usize, dy: usize, dz: usize, p: LightProps) {
        let s = SECTION_SIZE as usize;
        for y in 0..s {
            for z in 0..s {
                let row = padded(dx * s, dy * s + y, dz * s + z);
                self.opacity[row..row + s].fill(p.opacity);
                self.block.src[row..row + s].fill(p.emission);
            }
        }
    }
}

/// `v` as `len` copies of `value`, reusing its allocation.
fn reset(v: &mut Vec<u8>, len: usize, value: u8) {
    v.clear();
    v.resize(len, value);
}
