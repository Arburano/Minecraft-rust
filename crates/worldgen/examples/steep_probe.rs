//! Finds the steepest neighbor step of the climate engine (diagnostics).
use world::WorldBounds;
use worldgen::{GenContext, WorldgenConfig};
fn main() {
    let mods = world::modset::source_build("classic_plus").expect("build");
    let reg = mods.registry_builder().expect("b").build().expect("r");
    let cfg = WorldgenConfig::from_toml(&mods.read("worldgen/overworld.toml").expect("c"), &reg)
        .expect("cfg");
    let ctx = GenContext::new(2026, cfg, WorldBounds::default());
    let mut worst = (0, 0, 0);
    for gz in -125..125 {
        for gx in -125..125 {
            let (x, z) = (gx * 48, gz * 48);
            let d = (ctx.surface(x, z).height - ctx.surface(x + 1, z).height).abs();
            if d > worst.0 {
                worst = (d, x, z);
            }
        }
    }
    // Dense: every block of 1024 x 1024, steps where a river cut the land.
    let mut dense = (0, 0, 0);
    let mut river_cols = 0;
    for z in 0..1024 {
        for x in -1024..0 {
            let (h, k) = ctx.climate(x, z);
            let (h2, k2) = ctx.climate(x + 1, z);
            let (h3, _) = ctx.climate(x, z + 1);
            if k.river > 0.0 || k2.river > 0.0 {
                river_cols += 1;
                let d = (h - h2).abs().max((h - h3).abs());
                if d > dense.0 {
                    dense = (d, x, z);
                }
            }
        }
    }
    println!(
        "dense near rivers: steepest {} at {},{} over {river_cols} river columns",
        dense.0, dense.1, dense.2
    );
    let (_, x, z) = worst;
    println!("step {} at {x},{z}", worst.0);
    for dx in -6..=6 {
        let (h, k) = ctx.climate(x + dx, z);
        println!(
            "x {:>6}: h {h:>4} river {:.2} cont {:.3}",
            x + dx,
            k.river,
            k.continentalness
        );
    }
}
