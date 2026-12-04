//! Initial light cost per column on generated terrain (T1-31):
//! `cargo run --release -p light --example initial_light [build] [seed]`.
//! Prints p50 / max per column and how many sections took each path.

use std::sync::Arc;
use std::time::Instant;

use light::{WorldLight, light_column, props_from_registry};
use world::{ColumnPos, WorldBounds, WorldMap};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

fn main() {
    let mut args = std::env::args().skip(1);
    let build = args
        .next()
        .unwrap_or_else(|| world::modset::DEFAULT_BUILD.to_owned());
    let seed: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(7);
    let mods = world::modset::source_build(&build).expect("build");
    let reg = Arc::new(
        mods.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    );
    let props = props_from_registry(&reg);
    let src = mods.read("worldgen/overworld.toml").expect("config");
    let bounds = WorldBounds::default();
    let ctx = GenContext::new(
        seed,
        WorldgenConfig::from_toml(&src, &reg).expect("config"),
        bounds,
    );
    let p = Pipeline::overworld();
    let mut map = WorldMap::new(Arc::clone(&reg), bounds);
    let r = 6;
    for x in -r - 1..=r + 1 {
        for z in -r - 1..=r + 1 {
            map.insert_column(
                p.generate(&ctx, ColumnPos { x, z })
                    .into_column(&reg)
                    .expect("bounds"),
            )
            .expect("bounds");
        }
    }
    let mut light = WorldLight::new();
    let mut times = Vec::new();
    let mut totals = (0, 0, 0, 0);
    for x in -r..=r {
        for z in -r..=r {
            let t = Instant::now();
            let s = light_column(&map, &mut light, ColumnPos { x, z }, &props).expect("lit");
            times.push(t.elapsed().as_secs_f64() * 1e3);
            totals = (
                totals.0 + s.opaque,
                totals.1 + s.open_sky,
                totals.2 + s.buried,
                totals.3 + s.computed,
            );
        }
    }
    times.sort_by(f64::total_cmp);
    let n = times.len();
    println!(
        "{build} seed {seed}: {n} columns, p50 {:.2} ms, p90 {:.2} ms, max {:.2} ms per column; sections opaque/open sky/buried/computed = {:?} (per column {:.1} computed)",
        times[n / 2],
        times[n * 9 / 10],
        times[n - 1],
        totals,
        f64::from(totals.3) / n as f64
    );
}
