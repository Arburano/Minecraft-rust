//! Greedy box merge of a section's solid mask (ADR-0019 §2,
//! `moving-structures.md` "Colliders from blocks"): the same idea as greedy
//! meshing, in 3D. A grid section's collider is the union of these boxes;
//! terrain sections near grids use the same merge.

use world::{BlockStateId, Section};

/// A 16³ solid mask: row `y * 16 + z`, bit `x`.
pub type SolidMask = [u16; 256];

/// An axis-aligned box of cells inside a section: `min` inclusive, `max`
/// exclusive, in cells (`0..=16`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellBox {
    /// Lower corner, inclusive.
    pub min: [u8; 3],
    /// Upper corner, exclusive.
    pub max: [u8; 3],
}

impl CellBox {
    /// Number of cells inside.
    #[must_use]
    pub fn volume(&self) -> u32 {
        (0..3)
            .map(|a| u32::from(self.max[a] - self.min[a]))
            .product()
    }
}

/// Builds the solid mask of `section` with `solid(state)` (a lookup table by
/// state id in practice). Returns the number of solid cells.
pub fn solid_mask(
    section: &Section,
    solid: impl Fn(BlockStateId) -> bool,
    mask: &mut SolidMask,
) -> u32 {
    let mut count = 0;
    for (row, bits) in mask.iter_mut().enumerate() {
        let mut r = 0u16;
        for x in 0..16 {
            if solid(section.get(row * 16 + x)) {
                r |= 1 << x;
            }
        }
        count += r.count_ones();
        *bits = r;
    }
    count
}

/// Greedy merge: takes the lowest free run along x, grows it along z, then
/// along y, removes it from the mask and repeats. Every solid cell ends up in
/// exactly one box. `out` is cleared first.
pub fn merge_boxes(mask: &SolidMask, out: &mut Vec<CellBox>) {
    out.clear();
    let mut m = *mask;
    for y in 0..16usize {
        for z in 0..16usize {
            loop {
                let row = m[y * 16 + z];
                if row == 0 {
                    break;
                }
                let x0 = row.trailing_zeros();
                let run = (!(row >> x0)).trailing_zeros().min(16 - x0);
                let bits: u16 = (((1u32 << run) - 1) << x0) as u16;
                let mut z1 = z + 1;
                while z1 < 16 && m[y * 16 + z1] & bits == bits {
                    z1 += 1;
                }
                let mut y1 = y + 1;
                'grow: while y1 < 16 {
                    for zz in z..z1 {
                        if m[y1 * 16 + zz] & bits != bits {
                            break 'grow;
                        }
                    }
                    y1 += 1;
                }
                for yy in y..y1 {
                    for zz in z..z1 {
                        m[yy * 16 + zz] &= !bits;
                    }
                }
                out.push(CellBox {
                    min: [x0 as u8, y as u8, z as u8],
                    max: [(x0 + run) as u8, y1 as u8, z1 as u8],
                });
            }
        }
    }
}

/// Reference implementation: one box per solid cell.
pub fn merge_boxes_reference(mask: &SolidMask, out: &mut Vec<CellBox>) {
    out.clear();
    for (row, &bits) in mask.iter().enumerate() {
        let (y, z) = ((row / 16) as u8, (row % 16) as u8);
        for x in 0..16u8 {
            if bits & (1 << x) != 0 {
                out.push(CellBox {
                    min: [x, y, z],
                    max: [x + 1, y + 1, z + 1],
                });
            }
        }
    }
}

/// Rasterizes boxes back into a mask; `None` if two boxes overlap.
#[must_use]
pub fn rasterize(boxes: &[CellBox]) -> Option<SolidMask> {
    let mut m = [0u16; 256];
    for b in boxes {
        let bits: u16 = (((1u32 << (b.max[0] - b.min[0])) - 1) << b.min[0]) as u16;
        for y in b.min[1]..b.max[1] {
            for z in b.min[2]..b.max[2] {
                let row = &mut m[usize::from(y) * 16 + usize::from(z)];
                if *row & bits != 0 {
                    return None;
                }
                *row |= bits;
            }
        }
    }
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random_mask(seed: &mut u64, fill: u64) -> SolidMask {
        let mut m = [0u16; 256];
        for row in &mut m {
            for x in 0..16 {
                *seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                if (*seed >> 33) % 100 < fill {
                    *row |= 1 << x;
                }
            }
        }
        m
    }

    #[test]
    fn full_and_empty() {
        let mut out = Vec::new();
        merge_boxes(&[0xFFFF; 256], &mut out);
        assert_eq!(
            out,
            vec![CellBox {
                min: [0, 0, 0],
                max: [16, 16, 16]
            }]
        );
        merge_boxes(&[0; 256], &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn merge_covers_the_mask_exactly_like_the_reference() {
        let mut seed = 7;
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for fill in [1, 10, 50, 90, 99, 100] {
            for _ in 0..20 {
                let mask = random_mask(&mut seed, fill);
                merge_boxes(&mask, &mut a);
                merge_boxes_reference(&mask, &mut b);
                assert_eq!(rasterize(&a), Some(mask));
                assert_eq!(rasterize(&b), Some(mask));
                assert!(a.len() <= b.len());
                let cells: u32 = a.iter().map(CellBox::volume).sum();
                assert_eq!(cells, mask.iter().map(|r| r.count_ones()).sum::<u32>());
            }
        }
    }

    #[test]
    fn a_slab_is_one_box() {
        let mut mask = [0u16; 256];
        for z in 2..9 {
            mask[3 * 16 + z] = 0b0111_1110;
        }
        let mut out = Vec::new();
        merge_boxes(&mask, &mut out);
        assert_eq!(
            out,
            vec![CellBox {
                min: [1, 3, 2],
                max: [7, 4, 9]
            }]
        );
    }
}
