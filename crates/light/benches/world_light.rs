//! T1-09: lighting through the world path. Initial light of generated columns
//! (default bounds y -64..320, real generator, seed 7) and single edits
//! through `LightUpdates::process` (snapshot from the world + stored light +
//! frozen border + incremental relight + export of 27 sections), against the
//! ≤ 100 / 200 µs p95 per-edit budget; since T1-34 also through the persistent
//! light window (ADR-0020).

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use criterion::{Criterion, criterion_group, criterion_main};
use light::{LightUpdates, WorldLight, light_column, props_from_registry};
use world::coords::BlockPos;
use world::{BlockStateId, ColumnPos, WorldBounds, WorldMap};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

fn bench_world_light(c: &mut Criterion) {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let b = mods.registry_builder().expect("blocks");
    let reg = Arc::new(b.build().expect("registry"));
    let props = props_from_registry(&reg);
    let src = mods.read("worldgen/overworld.toml").expect("config");
    let bounds = WorldBounds::default();
    let ctx = GenContext::new(
        7,
        WorldgenConfig::from_toml(&src, &reg).expect("config"),
        bounds,
    );
    let p = Pipeline::overworld();
    let mut map = WorldMap::new(Arc::clone(&reg), bounds);
    for x in -4..=4 {
        for z in -4..=4 {
            map.insert_column(
                p.generate(&ctx, ColumnPos { x, z })
                    .into_column(&reg)
                    .expect("bounds"),
            )
            .expect("bounds");
        }
    }
    // Initial lighting of the 7x7 columns, timed per column.
    let mut light = WorldLight::new();
    let mut times = Vec::new();
    let mut totals = (0, 0, 0);
    for x in -3..=3 {
        for z in -3..=3 {
            let t = Instant::now();
            let s = light_column(&map, &mut light, ColumnPos { x, z }, &props).expect("lit");
            times.push(t.elapsed().as_secs_f64() * 1e3);
            totals = (
                totals.0 + s.opaque,
                totals.1 + s.open_sky,
                totals.2 + s.computed,
            );
        }
    }
    times.sort_by(f64::total_cmp);
    eprintln!(
        "initial light: {} columns, p50 {:.1} ms, max {:.1} ms per column; sections opaque/sky/computed = {:?}",
        times.len(),
        times[times.len() / 2],
        times[times.len() - 1],
        totals
    );
    // Single edits through the world path: torch placed / removed at the surface.
    let torch = reg.state_id("core:torch").expect("torch");
    let stone = reg.state_id("core:stone").expect("stone");
    let spots: Vec<BlockPos> = (0..64)
        .map(|i| {
            let (x, z) = ((i * 7) % 48 - 16, (i * 13) % 48 - 16);
            BlockPos::new(x, map.height(x, z).expect("loaded"), z)
        })
        .collect();
    // A roof placed over / removed from a 60-block shaft: the case that still
    // needs the downward direct-sky recompute (T1-16). Dig the shafts first.
    let mut shafts = LightUpdates::without_window();
    let roofs: Vec<BlockPos> = (0..16)
        .map(|i| {
            let (x, z) = ((i * 11) % 40 - 12, (i * 17) % 40 - 12);
            let top = map.height(x, z).expect("loaded");
            for y in top - 60..top {
                let pos = BlockPos::new(x, y, z);
                let old = map.get_block(pos).expect("loaded");
                map.set_block(pos, BlockStateId::AIR).expect("valid");
                shafts.record(pos, props(old));
            }
            BlockPos::new(x, top, z)
        })
        .collect();
    while !shafts.is_empty() {
        shafts.process(&map, &mut light, &props, 8).expect("lit");
    }
    // Every edit lies in the inner 3 × 3 columns around (0, 0), so with the
    // persistent window (T1-34, ADR-0020) all of them go through it once it
    // is warm; `without_window` is the snapshot path of T1-16.
    for (mode, mut updates) in [
        ("snapshot", LightUpdates::without_window()),
        ("window", LightUpdates::new()),
    ] {
        let edit = |updates: &mut LightUpdates,
                    map: &mut WorldMap,
                    light: &mut WorldLight,
                    pos: BlockPos,
                    id: BlockStateId| {
            let old = map.get_block(pos).expect("loaded");
            map.set_block(pos, id).expect("valid");
            updates.record(pos, props(old));
            let t = Instant::now();
            updates.process(map, light, &props, 1).expect("lit");
            t.elapsed()
        };
        // Warm-up: center the window on (0, 0) and load it (not timed).
        let warm = BlockPos::new(8, map.height(8, 8).expect("loaded") + 1, 8);
        edit(&mut updates, &mut map, &mut light, warm, torch);
        for _ in 0..20 {
            updates.process(&map, &mut light, &props, 0).expect("lit");
        }
        edit(&mut updates, &mut map, &mut light, warm, BlockStateId::AIR);
        let report = |name: &str, kind: &str, mut v: Vec<std::time::Duration>| {
            v.sort();
            let q = |f: f64| v[((v.len() - 1) as f64 * f) as usize].as_secs_f64() * 1e6;
            eprintln!(
                "world edit [{mode}] {name} {kind}: {} edits, p50 {:.0} us, p95 {:.0} us, max {:.0} us",
                v.len(),
                q(0.5),
                q(0.95),
                q(1.0)
            );
        };
        for (name, id) in [("torch", torch), ("stone_on_surface", stone)] {
            let (mut add, mut remove) = (Vec::new(), Vec::new());
            for _ in 0..3 {
                for &pos in &spots {
                    let before = map.get_block(pos).expect("loaded");
                    add.push(edit(&mut updates, &mut map, &mut light, pos, id));
                    remove.push(edit(&mut updates, &mut map, &mut light, pos, before));
                }
            }
            report(name, "place", add);
            report(name, "restore", remove);
        }
        let (mut add, mut remove) = (Vec::new(), Vec::new());
        for _ in 0..3 {
            for &pos in &roofs {
                add.push(edit(&mut updates, &mut map, &mut light, pos, stone));
                remove.push(edit(
                    &mut updates,
                    &mut map,
                    &mut light,
                    pos,
                    BlockStateId::AIR,
                ));
            }
        }
        report("roof_over_shaft", "place", add);
        report("roof_over_shaft", "remove", remove);
        eprintln!(
            "[{mode}] edits through the window: {}",
            updates.window_passes()
        );
    }
    let mut g = c.benchmark_group("world_light");
    g.sample_size(10);
    g.bench_function("initial_light_one_column", |b| {
        b.iter(|| {
            black_box(
                light_column(&map, &mut light, ColumnPos { x: 0, z: 0 }, &props).expect("lit"),
            )
        })
    });
    g.finish();
}

/// T1-26: unloading one row of columns at the High profile's 16 chunks
/// (37 columns of the kept area, 37 × 37 lit columns of 24 sections).
fn bench_unload_row(c: &mut Criterion) {
    use light::{Nibbles, SectionLight};
    let bounds = WorldBounds::default();
    const SIDE: i32 = 37;
    let filled = || {
        let mut w = WorldLight::new();
        for x in 0..SIDE {
            for z in 0..SIDE {
                for i in 0..bounds.section_count as i32 {
                    w.insert(
                        world::coords::SectionPos {
                            x,
                            y: bounds.min_section_y + i,
                            z,
                        },
                        SectionLight {
                            block: Nibbles::Single(0),
                            sky: Nibbles::Single(15),
                        },
                    );
                }
            }
        }
        w
    };
    let row = |x: i32| (0..SIDE).map(move |z| ColumnPos { x, z });
    let mut g = c.benchmark_group("world_light_unload_row");
    g.sample_size(10);
    g.bench_function("reference_scan", |b| {
        b.iter_custom(|n| {
            let mut total = std::time::Duration::ZERO;
            for _ in 0..n {
                let mut w = filled();
                let t = Instant::now();
                for col in row(0) {
                    w.remove_column(col);
                }
                total += t.elapsed();
                black_box(w.len());
            }
            total
        })
    });
    g.bench_function("by_key", |b| {
        b.iter_custom(|n| {
            let mut total = std::time::Duration::ZERO;
            for _ in 0..n {
                let mut w = filled();
                let t = Instant::now();
                for col in row(0) {
                    w.remove_column_in(col, bounds);
                }
                total += t.elapsed();
                black_box(w.len());
            }
            total
        })
    });
    g.finish();
}

criterion_group!(benches, bench_world_light, bench_unload_row);
criterion_main!(benches);
