//! 2-D Super Simplex noise for the rivers of the `climate` engine, with the
//! same result on every platform (T1-70).
//!
//! This is `super_simplex_2d` of the `noise` crate 0.9.0 (MIT OR Apache-2.0,
//! the "noise-rs" developers) with one change: the fourth power of the
//! attenuation is two multiplications instead of `f64::powi`, whose precision
//! Rust does not specify (it may become a call to the platform libm). The rest
//! is `+ - * floor` and table lookups, exact under IEEE 754.

use noise::permutationtable::{NoiseHasher, PermutationTable};

const TO_REAL: f64 = -0.211_324_865_405_187; // (1 / sqrt(2 + 1) - 1) / 2
const TO_SIMPLEX: f64 = 0.366_025_403_784_439; // (sqrt(2 + 1) - 1) / 2
const NORM: f64 = 1.0 / 0.054_282_952_886_616_23;
const DIAG: f64 = std::f64::consts::FRAC_1_SQRT_2;

const GRADIENTS: [[f64; 2]; 8] = [
    [1.0, 0.0],
    [-1.0, 0.0],
    [0.0, 1.0],
    [0.0, -1.0],
    [DIAG, DIAG],
    [-DIAG, DIAG],
    [DIAG, -DIAG],
    [-DIAG, -DIAG],
];

/// Lattice points around a region of the simplex cell: offset in the lattice
/// and offset in real space.
const LATTICE_LOOKUP_2D: [([i8; 2], [f64; 2]); 4 * 8] = [
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([-1, 0], [0.788_675_134_594_813, -0.211_324_865_405_187]),
    ([0, -1], [-0.211_324_865_405_187, 0.788_675_134_594_813]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([0, 1], [0.211_324_865_405_187, -0.788_675_134_594_813]),
    ([1, 0], [-0.788_675_134_594_813, 0.211_324_865_405_187]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([1, 0], [-0.788_675_134_594_813, 0.211_324_865_405_187]),
    ([0, -1], [-0.211_324_865_405_187, 0.788_675_134_594_813]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([2, 1], [-1.366_025_403_784_439, -0.366_025_403_784_439_04]),
    ([1, 0], [-0.788_675_134_594_813, 0.211_324_865_405_187]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([-1, 0], [0.788_675_134_594_813, -0.211_324_865_405_187]),
    ([0, 1], [0.211_324_865_405_187, -0.788_675_134_594_813]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([0, 1], [0.211_324_865_405_187, -0.788_675_134_594_813]),
    ([1, 2], [-0.366_025_403_784_439_04, -1.366_025_403_784_439]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([1, 0], [-0.788_675_134_594_813, 0.211_324_865_405_187]),
    ([0, 1], [0.211_324_865_405_187, -0.788_675_134_594_813]),
    ([0, 0], [0.0, 0.0]),
    ([1, 1], [-0.577_350_269_189_626, -0.577_350_269_189_626]),
    ([2, 1], [-1.366_025_403_784_439, -0.366_025_403_784_439_04]),
    ([1, 2], [-0.366_025_403_784_439_04, -1.366_025_403_784_439]),
];

/// Seeded 2-D Super Simplex noise.
pub(crate) struct RiverNoise(PermutationTable);

impl RiverNoise {
    pub(crate) fn new(seed: u32) -> Self {
        Self(PermutationTable::new(seed))
    }

    pub(crate) fn get(&self, [px, py]: [f64; 2]) -> f64 {
        let skew = (px + py) * TO_SIMPLEX;
        let (sx, sy) = (px + skew, py + skew);
        let (bx, by) = (sx.floor(), sy.floor());
        let (rx, ry) = (sx - bx, sy - by);
        let region = (rx + ry).floor();
        let index = usize::from(region >= 1.0) << 2
            | usize::from(rx - ry * 0.5 + 1.0 - region * 0.5 >= 1.0) << 3
            | usize::from(ry - rx * 0.5 + 1.0 - region * 0.5 >= 1.0) << 4;
        let unskew = (rx + ry) * TO_REAL;
        let (x, y) = (rx + unskew, ry + unskew);
        let mut value = 0.0;
        for &(point, [ox, oy]) in &LATTICE_LOOKUP_2D[index..index + 4] {
            let (dx, dy) = (x + ox, y + oy);
            let attn = (2.0 / 3.0) - (dx * dx + dy * dy);
            if attn > 0.0 {
                let lattice = [
                    bx as isize + isize::from(point[0]),
                    by as isize + isize::from(point[1]),
                ];
                let [gx, gy] = GRADIENTS[self.0.hash(&lattice) % 8];
                let squared = attn * attn;
                value += squared * squared * (gx * dx + gy * dy);
            }
        }
        value * NORM
    }
}

#[cfg(test)]
mod tests {
    use noise::{NoiseFn, SuperSimplex};

    use super::RiverNoise;

    /// The reference is the `noise` crate's implementation.
    #[test]
    fn matches_the_noise_crate() {
        for seed in [0u32, 1, 0xdead_beef] {
            let (ours, reference) = (RiverNoise::new(seed), SuperSimplex::new(seed));
            for i in -20_000i32..20_000 {
                let p = [f64::from(i) * 0.0137, f64::from(i % 977) * -0.291 + 0.5];
                let (a, b) = (ours.get(p), reference.get(p));
                // Bit for bit on Linux; elsewhere the reference's `powi` may
                // round differently, which is why it was replaced.
                if cfg!(target_os = "linux") {
                    assert_eq!(a.to_bits(), b.to_bits(), "seed {seed} at {p:?}");
                } else {
                    assert!((a - b).abs() < 1e-12, "seed {seed} at {p:?}: {a} {b}");
                }
            }
        }
    }
}
