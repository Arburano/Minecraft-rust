//! Height profile across the steepest mountain found near the origin
//! (diagnostics for mountain shape): `profile [seed]`.
use world::WorldBounds;
use worldgen::{GenContext, WorldgenConfig};
fn main() {
    let seed: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(2026);
    let mods = world::modset::source_build("classic_plus").expect("build");
    let reg = mods.registry_builder().expect("b").build().expect("r");
    let cfg = WorldgenConfig::from_toml(&mods.read("worldgen/overworld.toml").expect("c"), &reg)
        .expect("cfg");
    let ctx = GenContext::new(seed, cfg, WorldBounds::default());
    // The highest point of a 4 km square, then the widths of the mountain.
    let mut top = (i32::MIN, 0, 0);
    for z in (-2000..2000).step_by(8) {
        for x in (-2000..2000).step_by(8) {
            let h = ctx.surface(x, z).height;
            if h > top.0 {
                top = (h, x, z);
            }
        }
    }
    let (h, x, z) = top;
    println!("peak {h} at {x},{z}");
    // Width above heights: along x and z.
    for level in [h - 10, h - 30, h - 60] {
        let width = |dx: i32, dz: i32| {
            let mut n = 0;
            for s in [-1, 1] {
                let mut d = 1;
                while d < 600 && ctx.surface(x + s * d * dx, z + s * d * dz).height >= level {
                    d += 1;
                }
                n += d - 1;
            }
            n
        };
        println!(
            "  wider than {} blocks: x {} z {}",
            level,
            width(1, 0),
            width(0, 1)
        );
    }
    let mut mountains = 0;
    let mut n = 0;
    for gz in -100..100 {
        for gx in -100..100 {
            n += 1;
            if ctx.surface(gx * 40, gz * 40).height > 124 {
                mountains += 1;
            }
        }
    }
    println!(
        "share above y 124: {:.1}%",
        100.0 * f64::from(mountains) / f64::from(n)
    );
}
