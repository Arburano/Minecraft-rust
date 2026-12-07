//! Biome tints for grass and leaves (T1-46, design in T1-38).
//!
//! Every column carries a 16 × 16 biome index (`world::Column::biome`). The
//! client turns it into per-block-column colors: each block column takes the
//! average of the biome tints in the 5 × 5 block columns around it, reaching
//! two blocks into the neighbouring columns, so borders fade over five
//! blocks. The renderer keeps the result in a 2D tint atlas and multiplies
//! it into the gray grass and leaf textures in the fragment shader (a tint in
//! the quad would stop greedy merging at every border).

use world::{ColumnPos, WorldMap};

/// Blend radius in blocks: the average covers `(2 · BLEND_RADIUS + 1)²`
/// block columns.
pub const BLEND_RADIUS: i32 = 2;

/// Grass and foliage colors (sRGB) of each biome of a dimension, by biome
/// index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TintPalette {
    grass: Vec<[u8; 3]>,
    foliage: Vec<[u8; 3]>,
}

impl Default for TintPalette {
    /// One biome with the default colors.
    fn default() -> Self {
        Self {
            grass: vec![worldgen::DEFAULT_GRASS_TINT],
            foliage: vec![worldgen::DEFAULT_FOLIAGE_TINT],
        }
    }
}

impl TintPalette {
    /// The palette of a generator config, in its biome order (the order the
    /// generator's biome indices refer to).
    #[must_use]
    pub fn from_config(config: &worldgen::WorldgenConfig) -> Self {
        if config.biomes.is_empty() {
            return Self::default();
        }
        Self {
            grass: config.biomes.iter().map(|b| b.grass_tint).collect(),
            foliage: config.biomes.iter().map(|b| b.foliage_tint).collect(),
        }
    }

    /// Grass and foliage of biome `index`; an index outside the palette (a
    /// server with more biomes) takes the defaults.
    #[must_use]
    pub fn get(&self, index: u8) -> ([u8; 3], [u8; 3]) {
        let i = usize::from(index);
        (
            self.grass
                .get(i)
                .copied()
                .unwrap_or(worldgen::DEFAULT_GRASS_TINT),
            self.foliage
                .get(i)
                .copied()
                .unwrap_or(worldgen::DEFAULT_FOLIAGE_TINT),
        )
    }
}

/// Blended tints of one column: per `(z * 16 + x)`, RGBA8 with alpha 255.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnTints {
    /// Grass colors.
    pub grass: [[u8; 4]; 256],
    /// Foliage colors.
    pub foliage: [[u8; 4]; 256],
    /// Whether all eight neighbours were present. A column blended without
    /// some of them is blended again when they arrive.
    pub complete: bool,
}

/// Blends the tints of column `pos` from the biome indices of the loaded
/// columns. Block columns of missing neighbours are left out of the average.
/// Returns `None` if `pos` itself is not loaded.
#[must_use]
pub fn blend_column(map: &WorldMap, pos: ColumnPos, palette: &TintPalette) -> Option<ColumnTints> {
    map.column(pos)?;
    // Biome indices of the 20 × 20 block area around the column (`None`
    // where the neighbour is missing).
    const SIDE: usize = 16 + 2 * BLEND_RADIUS as usize;
    let mut area = [None::<u8>; SIDE * SIDE];
    let mut complete = true;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let Some(col) = map.column(ColumnPos {
                x: pos.x + dx,
                z: pos.z + dz,
            }) else {
                complete = false;
                continue;
            };
            for (az, slot) in area.chunks_exact_mut(SIDE).enumerate() {
                let wz = az as i32 - BLEND_RADIUS - dz * 16;
                if !(0..16).contains(&wz) {
                    continue;
                }
                for (ax, s) in slot.iter_mut().enumerate() {
                    let wx = ax as i32 - BLEND_RADIUS - dx * 16;
                    if (0..16).contains(&wx) {
                        *s = Some(col.biome(wx as usize, wz as usize));
                    }
                }
            }
        }
    }
    Some(blend_area(&area, SIDE, palette, complete))
}

/// The 5 × 5 average over a `side × side` area of biome indices (the column
/// at offset `BLEND_RADIUS`), skipping `None`.
fn blend_area(
    area: &[Option<u8>],
    side: usize,
    palette: &TintPalette,
    complete: bool,
) -> ColumnTints {
    let mut out = ColumnTints {
        grass: [[0, 0, 0, 255]; 256],
        foliage: [[0, 0, 0, 255]; 256],
        complete,
    };
    let r = BLEND_RADIUS as usize;
    for z in 0..16 {
        for x in 0..16 {
            let (mut g, mut f, mut n) = ([0u32; 3], [0u32; 3], 0u32);
            for az in z..=z + 2 * r {
                for ax in x..=x + 2 * r {
                    let Some(b) = area[az * side + ax] else {
                        continue;
                    };
                    let (bg, bf) = palette.get(b);
                    for c in 0..3 {
                        g[c] += u32::from(bg[c]);
                        f[c] += u32::from(bf[c]);
                    }
                    n += 1;
                }
            }
            // The center is always present, so `n >= 1`.
            let n = n.max(1);
            let i = z * 16 + x;
            for c in 0..3 {
                out.grass[i][c] = ((g[c] + n / 2) / n) as u8;
                out.foliage[i][c] = ((f[c] + n / 2) / n) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use world::{Column, WorldBounds};

    fn palette() -> TintPalette {
        TintPalette {
            grass: vec![[100, 200, 0], [200, 100, 50]],
            foliage: vec![[10, 20, 30], [30, 20, 10]],
        }
    }

    fn column(pos: ColumnPos, biome: impl Fn(usize, usize) -> u8) -> Column {
        let mut c = Column::new(pos, WorldBounds::default());
        let b: Vec<u8> = (0..256).map(|i| biome(i % 16, i / 16)).collect();
        assert!(c.set_biomes(&b));
        c
    }

    fn map_of(columns: Vec<Column>) -> WorldMap {
        let registry = world::RegistryBuilder::new().build().expect("registry");
        let mut map = WorldMap::new(std::sync::Arc::new(registry), WorldBounds::default());
        for c in columns {
            map.insert_column(c).expect("fits");
        }
        map
    }

    #[test]
    fn one_biome_is_its_own_color_and_unknown_indices_take_defaults() {
        let pos = ColumnPos { x: 0, z: 0 };
        let map = map_of(vec![column(pos, |_, _| 1)]);
        let t = blend_column(&map, pos, &palette()).expect("loaded");
        assert!(!t.complete, "no neighbours");
        assert!(t.grass.iter().all(|c| *c == [200, 100, 50, 255]));
        assert!(t.foliage.iter().all(|c| *c == [30, 20, 10, 255]));
        assert_eq!(
            palette().get(9),
            (worldgen::DEFAULT_GRASS_TINT, worldgen::DEFAULT_FOLIAGE_TINT)
        );
        assert!(blend_column(&map, ColumnPos { x: 5, z: 5 }, &palette()).is_none());
    }

    /// A border between biome 0 (x < 16 in world blocks) and biome 1 fades
    /// over five blocks, also across the column edge, and is symmetric.
    #[test]
    fn a_two_biome_border_fades_over_five_blocks() {
        let mut cols = Vec::new();
        for z in -1..=1 {
            for x in -1..=2 {
                let pos = ColumnPos { x, z };
                cols.push(column(pos, move |_, _| u8::from(x >= 1)));
            }
        }
        let map = map_of(cols);
        let p = palette();
        let left = blend_column(&map, ColumnPos { x: 0, z: 0 }, &p).expect("left");
        let right = blend_column(&map, ColumnPos { x: 1, z: 0 }, &p).expect("right");
        assert!(left.complete && right.complete);
        // Grass red channel: biome 0 = 100, biome 1 = 200. World x = 13..18
        // are within two blocks of the border at x = 16.
        let red = |t: &ColumnTints, x: usize| t.grass[5 * 16 + x][0];
        assert_eq!(red(&left, 0), 100);
        assert_eq!(red(&left, 13), 100);
        assert_eq!(red(&left, 14), 120, "one of five columns over the border");
        assert_eq!(red(&left, 15), 140);
        assert_eq!(red(&right, 0), 160);
        assert_eq!(red(&right, 1), 180);
        assert_eq!(red(&right, 2), 200);
        // Every row is the same (the border runs along z).
        for z in 0..16 {
            assert_eq!(left.grass[z * 16 + 15], left.grass[5 * 16 + 15]);
        }
    }

    #[test]
    fn missing_neighbours_are_left_out_of_the_average() {
        let center = ColumnPos { x: 0, z: 0 };
        let map = map_of(vec![
            column(center, |_, _| 0),
            column(ColumnPos { x: 1, z: 0 }, |_, _| 1),
        ]);
        let t = blend_column(&map, center, &palette()).expect("loaded");
        assert!(!t.complete);
        // At x = 15 the 5 × 5 window covers 3 own and 2 neighbour block
        // columns per row (rows in the missing z neighbours are left out).
        assert_eq!(t.grass[15][0], 140);
        // Next to a missing neighbour: only the own biome counts.
        assert_eq!(t.grass[0][0], 100);
    }
}

#[cfg(test)]
mod default_tests {
    /// The renderer's atlas starts with the generator's default tints, so a
    /// column looks the same before and after its tints arrive when its
    /// biome has none of its own.
    #[test]
    fn renderer_and_generator_defaults_agree() {
        use render::terrain::renderer as r;
        assert_eq!(r::DEFAULT_GRASS_TINT, worldgen::DEFAULT_GRASS_TINT);
        assert_eq!(r::DEFAULT_FOLIAGE_TINT, worldgen::DEFAULT_FOLIAGE_TINT);
    }
}
