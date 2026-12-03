//! Time per column of each generation stage (T1-31 diagnostics):
//! `stage_cost [build] [columns]`. Single thread; the cost of a stage is
//! the pipeline's time up to it minus the time up to the stage before.
use std::time::Instant;

use world::{ColumnPos, WorldBounds};
use worldgen::{GenContext, Pipeline, ProtoColumn, Stage, WorldgenConfig};

struct Noop(String);
impl Stage for Noop {
    fn id(&self) -> &str {
        &self.0
    }
    fn run(&self, _: &GenContext, _: &mut ProtoColumn) {}
}

fn main() {
    let mut args = std::env::args().skip(1);
    let build = args.next().unwrap_or_else(|| "classic_plus".into());
    let n: i32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(16);
    let mods = world::modset::source_build(&build).expect("build");
    let reg = mods.registry_builder().expect("b").build().expect("r");
    let cfg = WorldgenConfig::from_toml(&mods.read("worldgen/overworld.toml").expect("c"), &reg)
        .expect("cfg");
    let ctx = GenContext::new(2026, cfg, WorldBounds::default());
    let ids: Vec<String> = Pipeline::overworld()
        .ids()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let positions: Vec<ColumnPos> = (0..n)
        .flat_map(|z| {
            (0..n).map(move |x| ColumnPos {
                x: x + 40,
                z: z - 30,
            })
        })
        .collect();
    let mut prev = 0.0;
    println!("{build}: {} columns, one thread", positions.len());
    for k in 1..=ids.len() {
        let mut p = Pipeline::overworld();
        for id in &ids[k..] {
            p.replace(id, Box::new(Noop(id.clone())));
        }
        let t = Instant::now();
        for &pos in &positions {
            std::hint::black_box(p.generate(&ctx, pos));
        }
        let per = t.elapsed().as_secs_f64() * 1000.0 / positions.len() as f64;
        println!(
            "{:<20} {:>7.2} ms/column (total {:.2})",
            ids[k - 1],
            per - prev,
            per
        );
        prev = per;
    }
    let p = Pipeline::overworld();
    let t = Instant::now();
    for &pos in &positions {
        std::hint::black_box(p.generate(&ctx, pos).into_column(&reg));
    }
    let per = t.elapsed().as_secs_f64() * 1000.0 / positions.len() as f64;
    println!(
        "{:<20} {:>7.2} ms/column (total {:.2})",
        "+ into_column",
        per - prev,
        per
    );
}
