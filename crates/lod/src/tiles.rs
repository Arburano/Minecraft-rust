//! Height tiles: 32 × 32 samples of the surface height and top block at a
//! spacing of `2^(level+1)` blocks, chosen in rings that double in distance.

use bytemuck::{Pod, Zeroable};

/// Samples per tile side.
pub const TILE_SAMPLES: usize = 32;
/// The coarsest level (64 blocks between samples, 2,048-block tiles).
pub const MAX_LEVEL: u8 = 5;

/// Blocks between two samples of `level` (1 → 4 … 5 → 64).
#[must_use]
pub fn spacing(level: u8) -> i32 {
    1 << (i32::from(level.clamp(1, MAX_LEVEL)) + 1)
}

/// The side of a tile of `level`, in blocks.
#[must_use]
pub fn tile_blocks(level: u8) -> i32 {
    spacing(level) * TILE_SAMPLES as i32
}

/// A tile: its level and its position in units of its own size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    /// 1 ..= [`MAX_LEVEL`].
    pub level: u8,
    /// Tile column, in tiles of this level.
    pub x: i32,
    /// Tile row, in tiles of this level.
    pub z: i32,
}

impl TileKey {
    /// The block coordinates of the tile's minimum corner.
    #[must_use]
    pub fn origin(self) -> (i32, i32) {
        let s = tile_blocks(self.level);
        (self.x * s, self.z * s)
    }

    /// The world position (block x, z) of sample `(i, j)`: the middle of its
    /// cell.
    #[must_use]
    pub fn sample_pos(self, i: usize, j: usize) -> (i32, i32) {
        let (ox, oz) = self.origin();
        let s = spacing(self.level);
        (ox + i as i32 * s + s / 2, oz + j as i32 * s + s / 2)
    }

    /// Chebyshev distance from `(cx, cz)` to the nearest and the farthest
    /// point of the tile's square.
    fn distances(self, cx: f64, cz: f64) -> (f64, f64) {
        let (ox, oz) = self.origin();
        let s = f64::from(tile_blocks(self.level));
        let (x0, z0) = (f64::from(ox), f64::from(oz));
        let (x1, z1) = (x0 + s, z0 + s);
        let near = (x0 - cx).max(cx - x1).max(z0 - cz).max(cz - z1).max(0.0);
        let far = (cx - x0)
            .abs()
            .max((cx - x1).abs())
            .max((cz - z0).abs())
            .max((cz - z1).abs());
        (near, far)
    }
}

/// The tiles needed around `(cx, cz)` (blocks) out to `outer` (blocks,
/// Chebyshev, like the full-data area), sized by the full-data distance
/// `inner`: level 1 covers from the player to `inner·2`, level `n > 1` the
/// ring from `inner·2^(n-1)` to `inner·2^n`. Level 1 lies under the
/// full-data area too (T1-32): it stands in for columns not ready yet, and
/// the renderer hides it where the real terrain is drawn. A tile is taken
/// when its square reaches into its level's ring. `out` is cleared and
/// filled nearest first; it stays empty unless `outer > inner`.
pub fn ring_tiles(cx: f64, cz: f64, inner: f64, outer: f64, out: &mut Vec<TileKey>) {
    out.clear();
    if outer <= inner || inner <= 0.0 {
        return;
    }
    let mut keyed: Vec<(f64, TileKey)> = Vec::new();
    for level in 1..=MAX_LEVEL {
        let lo = if level == 1 {
            0.0
        } else {
            inner * f64::from(1u32 << (level - 1))
        };
        if lo >= outer {
            break;
        }
        let hi = if level == MAX_LEVEL {
            outer
        } else {
            (inner * f64::from(1u32 << level)).min(outer)
        };
        let size = f64::from(tile_blocks(level));
        let x0 = ((cx - hi) / size).floor() as i32;
        let x1 = ((cx + hi) / size).floor() as i32;
        let z0 = ((cz - hi) / size).floor() as i32;
        let z1 = ((cz + hi) / size).floor() as i32;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let key = TileKey { level, x, z };
                let (near, far) = key.distances(cx, cz);
                if near < hi && (far > lo || level == 1) {
                    keyed.push((near, key));
                }
            }
        }
    }
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    out.extend(keyed.into_iter().map(|(_, k)| k));
}

/// A horizontal view cone: tiles inside it are drawn finer while zoomed in
/// (T1-33), since a zoom of `2^k` makes them look `k` levels closer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCone {
    /// Unit view direction on the ground (x, z).
    pub dir: [f64; 2],
    /// Half the horizontal opening, radians.
    pub half_angle: f64,
    /// How many levels finer tiles in the cone become.
    pub levels: u8,
}

impl TileKey {
    /// Whether the tile's square reaches into `cone` seen from `(cx, cz)`.
    fn in_cone(self, cx: f64, cz: f64, cone: &ViewCone) -> bool {
        let (ox, oz) = self.origin();
        let half = f64::from(tile_blocks(self.level)) / 2.0;
        let (vx, vz) = (f64::from(ox) + half - cx, f64::from(oz) + half - cz);
        let d = vx.hypot(vz);
        let r = half * std::f64::consts::SQRT_2;
        if d <= r {
            return true;
        }
        let cos = ((vx * cone.dir[0] + vz * cone.dir[1]) / d).clamp(-1.0, 1.0);
        cos.acos() <= cone.half_angle + (r / d).asin()
    }

    /// The tiles of `level` (≤ this one's) covering exactly this tile.
    fn descendants(self, level: u8, out: &mut Vec<TileKey>) {
        let k = self.level.saturating_sub(level);
        let n = 1i32 << k;
        for z in 0..n {
            for x in 0..n {
                out.push(TileKey {
                    level: self.level - k,
                    x: self.x * n + x,
                    z: self.z * n + z,
                });
            }
        }
    }
}

/// Makes the tiles of `tiles` (from [`ring_tiles`]) that reach into `cone`
/// finer: each is replaced by its descendants `cone.levels` levels down (to
/// level 1 at least), which cover exactly its square, so nothing overlaps
/// that did not already. The result stays nearest first.
pub fn refine_in_view(cx: f64, cz: f64, cone: &ViewCone, tiles: &mut Vec<TileKey>) {
    if cone.levels == 0 {
        return;
    }
    let mut out: Vec<TileKey> = Vec::with_capacity(tiles.len());
    for &t in tiles.iter() {
        if t.level > 1 && t.in_cone(cx, cz, cone) {
            t.descendants(t.level.saturating_sub(cone.levels).max(1), &mut out);
        } else {
            out.push(t);
        }
    }
    let mut keyed: Vec<(f64, TileKey)> = out
        .into_iter()
        .map(|k| (k.distances(cx, cz).0, k))
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    // A finer ring tile may also be a descendant of a refined one.
    keyed.dedup_by_key(|e| e.1);
    tiles.clear();
    tiles.extend(keyed.into_iter().map(|(_, k)| k));
}

/// A tile's samples: the height of the topmost block and its state, row by
/// row (`j * 32 + i`, `i` along x).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodTile {
    /// Which tile.
    pub key: TileKey,
    /// y of the topmost block (water counts: its surface).
    pub heights: Vec<i16>,
    /// Block state of that block.
    pub blocks: Vec<u16>,
}

impl LodTile {
    /// Samples every cell with `sample(x, z) -> (height, block)`.
    pub fn sample(key: TileKey, mut sample: impl FnMut(i32, i32) -> (i16, u16)) -> Self {
        let n = TILE_SAMPLES * TILE_SAMPLES;
        let (mut heights, mut blocks) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for j in 0..TILE_SAMPLES {
            for i in 0..TILE_SAMPLES {
                let (x, z) = key.sample_pos(i, j);
                let (h, b) = sample(x, z);
                heights.push(h);
                blocks.push(b);
            }
        }
        Self {
            key,
            heights,
            blocks,
        }
    }

    /// Whether the sample arrays have the size of a tile.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        let n = TILE_SAMPLES * TILE_SAMPLES;
        self.heights.len() == n
            && self.blocks.len() == n
            && (1..=MAX_LEVEL).contains(&self.key.level)
    }
}

/// A vertex of a LOD mesh: world position and an RGBA8 color.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct LodVertex {
    /// World position in blocks.
    pub pos: [f32; 3],
    /// RGBA8, little-endian (`r` in the low byte).
    pub color: u32,
}

/// Scales a color's red, green and blue by `f`.
pub(crate) fn shade(color: u32, f: f32) -> u32 {
    let c = |shift: u32| (((color >> shift) & 0xff) as f32 * f) as u32;
    c(0) | c(8) << 8 | c(16) << 16 | (color & 0xff00_0000)
}

/// Meshes a tile into triangles (`out` is cleared first): a flat top per
/// sample at its height + 1, walls down to lower neighbors inside the tile,
/// and skirts at the tile's edges that reach `2 × spacing` below the cell,
/// so neighboring tiles of any level meet without gaps. The tile sits
/// `level / 2` blocks lower than its true height, so a finer level drawn
/// over the same place wins the depth test. `color(block)` gives a block's
/// RGBA8 colors: `[top, side]`, the side one for its walls (T1-33).
pub fn mesh_tile(tile: &LodTile, color: impl Fn(u16) -> [u32; 2], out: &mut Vec<LodVertex>) {
    out.clear();
    if !tile.is_complete() {
        return;
    }
    let n = TILE_SAMPLES;
    let s = spacing(tile.key.level) as f32;
    let (ox, oz) = tile.key.origin();
    let drop = f32::from(tile.key.level) * 0.5;
    let top = |i: usize, j: usize| f32::from(tile.heights[j * n + i]) + 1.0 - drop;
    let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3], col: u32| {
        for p in [a, b, c, a, c, d] {
            out.push(LodVertex { pos: p, color: col });
        }
    };
    for j in 0..n {
        for i in 0..n {
            let [col, side] = color(tile.blocks[j * n + i]);
            let y = top(i, j);
            let x0 = ox as f32 + i as f32 * s;
            let z0 = oz as f32 + j as f32 * s;
            let (x1, z1) = (x0 + s, z0 + s);
            quad([x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0], col);
            // Walls: +x, -x, +z, -z.
            let skirt = y - 2.0 * s;
            let wall = |ni: isize, nj: isize| -> Option<f32> {
                if ni < 0 || nj < 0 || ni >= n as isize || nj >= n as isize {
                    return Some(skirt);
                }
                let ny = top(ni as usize, nj as usize);
                (ny < y).then_some(ny)
            };
            let (ii, jj) = (i as isize, j as isize);
            if let Some(b) = wall(ii + 1, jj) {
                quad(
                    [x1, y, z0],
                    [x1, y, z1],
                    [x1, b, z1],
                    [x1, b, z0],
                    shade(side, 0.8),
                );
            }
            if let Some(b) = wall(ii - 1, jj) {
                quad(
                    [x0, y, z1],
                    [x0, y, z0],
                    [x0, b, z0],
                    [x0, b, z1],
                    shade(side, 0.8),
                );
            }
            if let Some(b) = wall(ii, jj + 1) {
                quad(
                    [x1, y, z1],
                    [x0, y, z1],
                    [x0, b, z1],
                    [x1, b, z1],
                    shade(side, 0.65),
                );
            }
            if let Some(b) = wall(ii, jj - 1) {
                quad(
                    [x0, y, z0],
                    [x1, y, z0],
                    [x1, b, z0],
                    [x0, b, z0],
                    shade(side, 0.65),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_double() {
        assert_eq!([1, 2, 3, 4, 5].map(spacing), [4, 8, 16, 32, 64]);
        assert_eq!(tile_blocks(1), 128);
        assert_eq!(tile_blocks(5), 2048);
        let k = TileKey {
            level: 2,
            x: -1,
            z: 3,
        };
        assert_eq!(k.origin(), (-256, 768));
        assert_eq!(k.sample_pos(0, 0), (-252, 772));
        assert_eq!(k.sample_pos(31, 31), (-256 + 31 * 8 + 4, 768 + 31 * 8 + 4));
    }

    /// Reference: every point of the area out to `outer` lies in a tile of
    /// the level whose ring holds it (level 1 under the full-data area too).
    #[test]
    fn rings_cover_the_area_without_holes() {
        let (cx, cz) = (1234.5, -987.25);
        let (inner, outer) = (12.0 * 16.0, 256.0 * 16.0);
        let mut tiles = Vec::new();
        ring_tiles(cx, cz, inner, outer, &mut tiles);
        let set: std::collections::HashSet<TileKey> = tiles.iter().copied().collect();
        assert_eq!(set.len(), tiles.len(), "no duplicates");
        let mut probes = 0;
        for k in -64..=64 {
            for m in -64..=64 {
                let (px, pz) = (cx + f64::from(k) * 63.7, cz + f64::from(m) * 63.7);
                let d = (px - cx).abs().max((pz - cz).abs());
                if d >= outer {
                    continue;
                }
                probes += 1;
                // The level whose ring holds the point.
                let level = (1..=MAX_LEVEL)
                    .find(|&l| d <= inner * f64::from(1u32 << l) || l == MAX_LEVEL)
                    .expect("a level");
                let size = f64::from(tile_blocks(level));
                let key = TileKey {
                    level,
                    x: (px / size).floor() as i32,
                    z: (pz / size).floor() as i32,
                };
                assert!(set.contains(&key), "{px},{pz} at {d} needs {key:?}");
            }
        }
        assert!(probes > 5000);
        // Nearest first, and the counts stay small at 256 chunks.
        assert_eq!(tiles[0].level, 1);
        assert!(tiles.len() < 420, "{} tiles", tiles.len());
        // A smaller far view needs fewer tiles; none without a far view past
        // the inner edge.
        let mut near = Vec::new();
        ring_tiles(cx, cz, inner, 64.0 * 16.0, &mut near);
        assert!(near.len() < tiles.len());
        ring_tiles(cx, cz, inner, inner, &mut near);
        assert!(near.is_empty());
    }

    /// Zoomed in, tiles ahead get finer and keep covering every point the
    /// coarse ones did; tiles behind stay as they were.
    #[test]
    fn a_zoom_refines_the_tiles_ahead_only() {
        let (cx, cz) = (300.0, -40.0);
        let (inner, outer) = (12.0 * 16.0, 128.0 * 16.0);
        let mut base = Vec::new();
        ring_tiles(cx, cz, inner, outer, &mut base);
        let cone = ViewCone {
            dir: [0.0, -1.0],
            half_angle: 0.15,
            levels: 2,
        };
        let mut fine = base.clone();
        refine_in_view(cx, cz, &cone, &mut fine);
        assert!(fine.len() > base.len());
        let set: std::collections::HashSet<TileKey> = fine.iter().copied().collect();
        assert_eq!(set.len(), fine.len(), "no duplicates");
        // Every coarse tile is either kept or exactly covered by finer ones.
        let covers = |p: (i32, i32)| {
            fine.iter().any(|k| {
                let (ox, oz) = k.origin();
                let s = tile_blocks(k.level);
                (ox..ox + s).contains(&p.0) && (oz..oz + s).contains(&p.1)
            })
        };
        for k in &base {
            let (ox, oz) = k.origin();
            let s = tile_blocks(k.level);
            for p in [(ox, oz), (ox + s - 1, oz + s - 1), (ox + s / 2, oz + s / 3)] {
                assert!(covers(p), "{k:?} lost {p:?}");
            }
        }
        // Ahead (−z), far away: a level-3 tile where level 5 was.
        let ahead = (cx as i32, cz as i32 - 1500);
        let level_at = |p: (i32, i32)| {
            fine.iter()
                .filter(|k| {
                    let (ox, oz) = k.origin();
                    let s = tile_blocks(k.level);
                    (ox..ox + s).contains(&p.0) && (oz..oz + s).contains(&p.1)
                })
                .map(|k| k.level)
                .min()
        };
        let before = base
            .iter()
            .filter(|k| {
                let (ox, oz) = k.origin();
                let s = tile_blocks(k.level);
                (ox..ox + s).contains(&ahead.0) && (oz..oz + s).contains(&ahead.1)
            })
            .map(|k| k.level)
            .min()
            .expect("covered");
        assert_eq!(level_at(ahead), Some(before - 2));
        // Behind (+z): untouched.
        let behind = (cx as i32, cz as i32 + 1500);
        let back = fine.iter().filter(|k| {
            let (ox, oz) = k.origin();
            let s = tile_blocks(k.level);
            (ox..ox + s).contains(&behind.0) && (oz..oz + s).contains(&behind.1)
        });
        for k in back {
            assert!(base.contains(k), "{k:?} behind changed");
        }
        // No zoom, no change.
        let mut same = base.clone();
        refine_in_view(cx, cz, &ViewCone { levels: 0, ..cone }, &mut same);
        assert_eq!(same, base);
    }

    #[test]
    fn a_tile_meshes_tops_walls_and_skirts() {
        let key = TileKey {
            level: 1,
            x: 0,
            z: 0,
        };
        // A single 10-block step in the middle.
        let tile = LodTile::sample(key, |x, _| (if x < 64 { 70 } else { 60 }, 7));
        assert!(tile.is_complete());
        let mut v = Vec::new();
        mesh_tile(&tile, |b| [u32::from(b) | 0xff00_0000; 2], &mut v);
        let n = TILE_SAMPLES;
        // Tops, one wall per row at the step, skirts along the 4 edges.
        let quads = n * n + n + 4 * n;
        assert_eq!(v.len(), quads * 6);
        let ys: Vec<f32> = v.iter().map(|p| p.pos[1]).collect();
        let max = ys.iter().copied().fold(f32::MIN, f32::max);
        assert!(
            (max - 70.5).abs() < 1e-6,
            "top at 71 minus half a block: {max}"
        );
        let min = ys.iter().copied().fold(f32::MAX, f32::min);
        assert!(
            (min - (60.5 - 8.0)).abs() < 1e-6,
            "skirt 2 spacings down: {min}"
        );
        // A broken tile meshes to nothing.
        let broken = LodTile {
            heights: vec![0; 3],
            ..tile
        };
        mesh_tile(&broken, |_| [0; 2], &mut v);
        assert!(v.is_empty());
    }
}
