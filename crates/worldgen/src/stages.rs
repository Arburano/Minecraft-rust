//! Built-in overworld stages, configured by mod data (`config.rs`).

use noise::NoiseFn;

use crate::config::{TreeShape, Trees};
use crate::pipeline::{GenContext, ProtoColumn, Stage};

/// Cheap 2D pass: surface height and biome of every block column.
pub struct SurfacePass;

impl Stage for SurfacePass {
    fn id(&self) -> &str {
        "core:surface"
    }

    fn run(&self, ctx: &GenContext, col: &mut ProtoColumn) {
        let (bx, bz) = (col.pos.x * 16, col.pos.z * 16);
        for z in 0..16 {
            for x in 0..16 {
                col.surface[z * 16 + x] = ctx.surface(bx + x as i32, bz + z as i32);
            }
        }
    }
}

/// Stone up to the surface, biome top and filler layers, beaches, sea water.
pub struct TerrainFill;

impl Stage for TerrainFill {
    fn id(&self) -> &str {
        "core:terrain"
    }

    fn run(&self, ctx: &GenContext, col: &mut ProtoColumn) {
        let cfg = &ctx.config;
        let min_y = col.bounds().min_y();
        for z in 0..16 {
            for x in 0..16 {
                let s = col.surface[z * 16 + x];
                let biome = &cfg.biomes[usize::from(s.biome)];
                let beach = s.height <= cfg.sea_level + cfg.beach_max_above_sea;
                let (top, filler) = if beach {
                    (cfg.beach, cfg.beach)
                } else {
                    (biome.top, biome.filler)
                };
                for y in min_y..=s.height {
                    let id = if y == s.height {
                        top
                    } else if y >= s.height - biome.filler_depth {
                        filler
                    } else {
                        cfg.terrain.stone
                    };
                    col.set(x, y, z, id);
                }
                for y in s.height + 1..=cfg.sea_level {
                    col.set(x, y, z, cfg.terrain.fluid);
                }
            }
        }
    }
}

/// 3D-noise caves, sampled on a 4-block grid and interpolated trilinearly
/// (16× fewer noise samples than per block).
pub struct CaveCarver;

const CELL: i32 = 4;

impl Stage for CaveCarver {
    fn id(&self) -> &str {
        "core:caves"
    }

    fn run(&self, ctx: &GenContext, col: &mut ProtoColumn) {
        let c = &ctx.config.caves;
        let top = col
            .surface
            .iter()
            .map(|s| s.height)
            .max()
            .unwrap_or(c.min_y);
        let y0 = c.min_y.max(col.bounds().min_y()).div_euclid(CELL) * CELL;
        let y1 = top - c.max_below_surface;
        if y1 <= y0 {
            return;
        }
        let ny = ((y1 - y0) / CELL + 2) as usize;
        // Noise at grid corners: 5 x ny x 5.
        let (bx, bz) = (col.pos.x * 16, col.pos.z * 16);
        let mut grid = vec![0.0f64; 5 * ny * 5];
        // Spaghetti tunnels: two more noises on the same grid (T1-17 part 2).
        let mut tunnels = if c.spaghetti.is_some() {
            vec![[0.0f64; 2]; 5 * ny * 5]
        } else {
            Vec::new()
        };
        for gy in 0..ny {
            for gz in 0..5 {
                for gx in 0..5 {
                    let (wx, wy, wz) = (
                        f64::from(bx + gx as i32 * CELL),
                        f64::from(y0 + gy as i32 * CELL),
                        f64::from(bz + gz as i32 * CELL),
                    );
                    let p = [wx * c.scale, wy * c.scale * 1.6, wz * c.scale];
                    let i = (gy * 5 + gz) * 5 + gx;
                    grid[i] = ctx.caves.get(p);
                    if let Some(sp) = &c.spaghetti {
                        // Flatter vertically: tunnels run mostly sideways.
                        let q = [wx * sp.scale, wy * sp.scale * 1.8, wz * sp.scale];
                        tunnels[i] = [ctx.tunnels[0].get(q), ctx.tunnels[1].get(q)];
                    }
                }
            }
        }
        let at = |gx: usize, gy: usize, gz: usize| grid[(gy * 5 + gz) * 5 + gx];
        let tunnel = |gx: usize, gy: usize, gz: usize, k: usize| tunnels[(gy * 5 + gz) * 5 + gx][k];
        let radius2 = c.spaghetti.map_or(0.0, |sp| sp.radius * sp.radius);
        let fluid = ctx.config.terrain.fluid;
        let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
        // Per block column: the x/z interpolation at every grid level once
        // (the same arithmetic as per block, so the result is unchanged).
        let mut planes = vec![0.0f64; ny];
        let mut tplanes = vec![[0.0f64; 2]; if radius2 > 0.0 { ny } else { 0 }];
        for z in 0..16 {
            for x in 0..16 {
                let limit = col.surface[z * 16 + x].height - c.max_below_surface;
                let (gx, fx) = (x / 4, (x % 4) as f64 / 4.0);
                let (gz, fz) = (z / 4, (z % 4) as f64 / 4.0);
                for (gy, p) in planes.iter_mut().enumerate() {
                    *p = lerp(
                        lerp(at(gx, gy, gz), at(gx + 1, gy, gz), fx),
                        lerp(at(gx, gy, gz + 1), at(gx + 1, gy, gz + 1), fx),
                        fz,
                    );
                }
                for (gy, p) in tplanes.iter_mut().enumerate() {
                    for (k, v) in p.iter_mut().enumerate() {
                        *v = lerp(
                            lerp(tunnel(gx, gy, gz, k), tunnel(gx + 1, gy, gz, k), fx),
                            lerp(tunnel(gx, gy, gz + 1, k), tunnel(gx + 1, gy, gz + 1, k), fx),
                            fz,
                        );
                    }
                }
                for y in y0.max(c.min_y)..limit.min(y1 + 1) {
                    let gy = ((y - y0) / CELL) as usize;
                    let fy = f64::from((y - y0) % CELL) / f64::from(CELL);
                    let n = lerp(planes[gy], planes[gy + 1], fy);
                    let mut carve = n.abs() > c.threshold;
                    if !carve && radius2 > 0.0 {
                        let a = lerp(tplanes[gy][0], tplanes[gy + 1][0], fy);
                        let b = lerp(tplanes[gy][1], tplanes[gy + 1][1], fy);
                        carve = a * a + b * b < radius2;
                    }
                    if carve && col.get(x, y, z) != fluid {
                        col.set(x, y, z, c.air);
                    }
                }
            }
        }
    }
}

/// Ore veins as short random walks inside the column.
pub struct OreVeins;

impl Stage for OreVeins {
    fn id(&self) -> &str {
        "core:ores"
    }

    fn run(&self, ctx: &GenContext, col: &mut ProtoColumn) {
        let (cx, cz) = (i64::from(col.pos.x), i64::from(col.pos.z));
        for (k, ore) in ctx.config.ores.iter().enumerate() {
            for v in 0..ore.veins_per_column {
                let mut rng = ctx.rng(&[0x0e, cx, cz, k as i64, i64::from(v)]);
                let (mut x, mut y, mut z) = (
                    rng.range(0, 16),
                    rng.range(ore.min_y, ore.max_y),
                    rng.range(0, 16),
                );
                for _ in 0..ore.vein_size {
                    if (0..16).contains(&x) && (0..16).contains(&z) {
                        let (ux, uz) = (x as usize, z as usize);
                        if col.get(ux, y, uz) == ore.replaces {
                            col.set(ux, y, uz, ore.block);
                        }
                    }
                    match rng.next_u64() % 6 {
                        0 => x += 1,
                        1 => x -= 1,
                        2 => y += 1,
                        3 => y -= 1,
                        4 => z += 1,
                        _ => z -= 1,
                    }
                }
            }
        }
    }
}

/// Trees. Each column places the trees whose origins lie in itself and its 8
/// neighbors (a crown reaches 2 blocks), writing only its own cells, so trees
/// across column borders are identical from both sides.
pub struct TreePlacer;

impl Stage for TreePlacer {
    fn id(&self) -> &str {
        "core:trees"
    }

    fn run(&self, ctx: &GenContext, col: &mut ProtoColumn) {
        for ncz in col.pos.z - 1..=col.pos.z + 1 {
            for ncx in col.pos.x - 1..=col.pos.x + 1 {
                trees_in_column(ctx, ncx, ncz, |t| {
                    let kind = &ctx.config.tree_kinds[t.kind];
                    place_tree(col, ctx, kind, t.x, t.base, t.z, t.trunk);
                });
            }
        }
    }
}

/// One tree whose origin lies in a column (see [`trees_in_column`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeSpot {
    /// Trunk position (world x, z).
    pub x: i32,
    /// Trunk position (world z).
    pub z: i32,
    /// The lowest trunk block (one above the ground).
    pub base: i32,
    /// Trunk height in blocks.
    pub trunk: i32,
    /// Index into the config's tree kinds.
    pub kind: usize,
}

impl TreeSpot {
    /// Highest leaf block of the crown.
    #[must_use]
    pub fn crown_top(&self, shape: crate::TreeShape) -> i32 {
        match shape {
            crate::TreeShape::Round => self.base + self.trunk + 1,
            crate::TreeShape::Cone => self.base + self.trunk,
        }
    }
}

/// Half the width of every crown (a crown spans `2 · CROWN_RADIUS + 1`).
pub const CROWN_RADIUS: i32 = 2;

/// The trees whose origins lie in column `(cx, cz)`, in placement order:
/// the same decisions as [`TreePlacer`], which writes them, and the far LOD,
/// which draws them as canopy (T1-33). Deterministic for the seed.
pub fn trees_in_column(ctx: &GenContext, cx: i32, cz: i32, mut f: impl FnMut(TreeSpot)) {
    let cfg = &ctx.config;
    let mut rng = ctx.rng(&[0x7e, i64::from(cx), i64::from(cz)]);
    // Density from the biome at the column's center.
    let center = ctx.surface(cx * 16 + 8, cz * 16 + 8);
    let density = cfg.biomes[usize::from(center.biome)].trees_per_column;
    let mut count = density.floor() as u32;
    if rng.unit() < density.fract() {
        count += 1;
    }
    for _ in 0..count {
        let (ox, oz) = (cx * 16 + rng.range(0, 16), cz * 16 + rng.range(0, 16));
        let s = ctx.surface(ox, oz);
        let biome = &cfg.biomes[usize::from(s.biome)];
        // The kind growing at the origin; no random draw when a biome has
        // one kind, so single-kind data keeps its trees.
        let kind = match biome.trees.len() {
            0 => 0,
            1 => usize::from(biome.trees[0]),
            n => usize::from(biome.trees[rng.range(0, n as i32) as usize]),
        };
        let t = &cfg.tree_kinds[kind];
        let trunk = rng.range(t.min_trunk, t.max_trunk + 1);
        let beach = s.height <= cfg.sea_level + cfg.beach_max_above_sea;
        if beach || biome.trees_per_column <= 0.0 {
            continue;
        }
        f(TreeSpot {
            x: ox,
            z: oz,
            base: s.height + 1,
            trunk,
            kind,
        });
    }
}

/// Writes the leaves of one crown layer (radius `r` ≤ 2) that fall inside
/// this column, only into air.
fn leaf_layer(
    col: &mut ProtoColumn,
    ctx: &GenContext,
    leaves: world::BlockStateId,
    (ox, y, oz): (i32, i32, i32),
    r: i32,
    keep_corners: bool,
) {
    let (bx, bz) = (col.pos.x * 16, col.pos.z * 16);
    for dz in -r..=r {
        for dx in -r..=r {
            if r > 0 && dx.abs() == r && dz.abs() == r && !keep_corners {
                continue; // round the corners
            }
            let (lx, lz) = (ox + dx - bx, oz + dz - bz);
            if (0..16).contains(&lx) && (0..16).contains(&lz) {
                let (lx, lz) = (lx as usize, lz as usize);
                if col.get(lx, y, lz) == ctx.config.caves.air {
                    col.set(lx, y, lz, leaves);
                }
            }
        }
    }
}

fn place_tree(
    col: &mut ProtoColumn,
    ctx: &GenContext,
    t: &Trees,
    ox: i32,
    base: i32,
    oz: i32,
    trunk: i32,
) {
    let (bx, bz) = (col.pos.x * 16, col.pos.z * 16);
    let top = base + trunk;
    // Crown first, only into air, then the trunk over it.
    match t.shape {
        TreeShape::Round => {
            for dy in -2i32..=1 {
                let r: i32 = if dy >= 0 { 1 } else { 2 };
                leaf_layer(col, ctx, t.leaves, (ox, top + dy, oz), r, dy == -1);
            }
        }
        TreeShape::Cone => {
            // A tip above the trunk, then rings of radius 1 and 2 alternating
            // down to two blocks above the ground.
            leaf_layer(col, ctx, t.leaves, (ox, top, oz), 0, false);
            for (i, y) in (base + 2..top).rev().enumerate() {
                let r = if i % 2 == 0 { 1 } else { 2 };
                leaf_layer(col, ctx, t.leaves, (ox, y, oz), r, false);
            }
        }
    }
    let (lx, lz) = (ox - bx, oz - bz);
    if (0..16).contains(&lx) && (0..16).contains(&lz) {
        for y in base..top {
            col.set(lx as usize, y, lz as usize, t.log);
        }
    }
}
