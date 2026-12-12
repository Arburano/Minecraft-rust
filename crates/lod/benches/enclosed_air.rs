//! T1-59 part 2 (ADR-0024): finding the enclosed air of section columns on
//! generated terrain, per level.
//!
//! Generates 16 × 16 columns of the `classic` overworld (seed 7), builds
//! the pyramid and, per level, every complete section column of the area
//! as the server's voxel LOD service reads it. One iteration scans them
//! all, so the time divided by the printed column count is the cost of
//! one column: what a changed section costs the service before it is
//! served (an edit touches four columns, one per level).

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use engine_core::jobs::JobPool;
use lod::enclosed::EnclosedAir;
use lod::pyramid::Pyramid;
use lod::voxel::{ClassTable, MAX_VOXEL_LEVEL, MipRule, VoxelClass};
use world::registry::RenderLayer;
use world::{BlockStateId, ColumnPos, Section, WorldBounds};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

fn bench(c: &mut Criterion) {
    let mods = world::modset::source_build("classic").expect("build");
    let reg = mods
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry");
    let src = mods.read("worldgen/overworld.toml").expect("config");
    let cfg = WorldgenConfig::from_toml(&src, &reg).expect("config");
    let ctx = Arc::new(GenContext::new(7, cfg, WorldBounds::default()));
    let pool = JobPool::new(4).expect("pool");
    let positions: Vec<ColumnPos> = (0..16)
        .flat_map(|x| (0..16).map(move |z| ColumnPos { x, z }))
        .collect();
    let columns: Vec<(ColumnPos, Vec<Section>)> = Arc::new(Pipeline::overworld())
        .generate_parallel(&ctx, &pool, &positions)
        .into_iter()
        .filter_map(|p| p.into_column(&reg))
        .map(|c| (c.pos(), c.sections().to_vec()))
        .collect();
    let class = |s: BlockStateId| {
        if s == BlockStateId::AIR {
            return VoxelClass::Air;
        }
        let p = reg.props(s);
        if p.opaque {
            VoxelClass::Opaque
        } else if p.render_layer == RenderLayer::Translucent {
            VoxelClass::Blended
        } else {
            VoxelClass::Cutout
        }
    };
    let mut pyramid = Pyramid::new(MipRule::PROPOSED, ClassTable::from_fn(reg.len(), class));
    pyramid.insert_columns(columns.iter().map(|(p, s)| (*p, s.as_slice())));
    let height = i32::try_from(columns[0].1.len()).expect("height");
    let mut filler = EnclosedAir::new();
    for level in 1..=MAX_VOXEL_LEVEL {
        let (side, top) = (16 >> level, (height - 1) >> level);
        let p = &pyramid;
        let cols: Vec<Vec<Option<&Section>>> = (0..side)
            .flat_map(|sx| {
                (0..side).map(move |sz| (0..=top).map(|y| p.section(level, (sx, y, sz))).collect())
            })
            .collect();
        println!(
            "enclosed_air: level {level}, {} section columns per iteration",
            cols.len()
        );
        let mut g = c.benchmark_group(format!("enclosed_air_level{level}"));
        g.throughput(Throughput::Elements(cols.len() as u64));
        g.bench_function("scan", |b| {
            b.iter(|| {
                for col in &cols {
                    black_box(filler.scan(black_box(col)));
                }
            });
        });
        g.finish();
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
