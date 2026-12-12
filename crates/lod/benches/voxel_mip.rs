//! T1-59 part 2: one level-1 mip step on generated terrain, the reference
//! rule ([`lod::voxel::mip`]) against the optimized one
//! ([`lod::voxel::mip_into`]).
//!
//! Generates 8 × 8 columns of the `classic` overworld (seed 7) and builds
//! every level-1 section over them that holds any non-air world section;
//! one iteration builds all of them, so the time divided by the printed
//! section count is the cost of one mip step.

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use engine_core::jobs::JobPool;
use lod::voxel::{ClassTable, MipRule, VoxelClass, mip, mip_into};
use world::registry::RenderLayer;
use world::{BlockStateId, ColumnPos, SECTION_VOLUME, WorldBounds};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

type Grid = Box<[BlockStateId; SECTION_VOLUME]>;
type Key = (i32, i32, i32);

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
    let positions: Vec<ColumnPos> = (0..8)
        .flat_map(|x| (0..8).map(move |z| ColumnPos { x, z }))
        .collect();
    let protos = Arc::new(Pipeline::overworld()).generate_parallel(&ctx, &pool, &positions);
    let mut level0: HashMap<Key, Grid> = HashMap::new();
    for p in protos {
        let Some(col) = p.into_column(&reg) else {
            continue;
        };
        let pos = col.pos();
        for (sy, s) in col.sections().iter().enumerate() {
            if s.all_air() {
                continue;
            }
            let mut g = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
            s.unpack_into(&mut g);
            level0.insert((pos.x, sy as i32, pos.z), g);
        }
    }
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
    let table = ClassTable::from_fn(reg.len(), class);
    let mut keys: Vec<Key> = level0
        .keys()
        .map(|&(x, y, z)| (x.div_euclid(2), y.div_euclid(2), z.div_euclid(2)))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let groups: Vec<[Option<&[BlockStateId; SECTION_VOLUME]>; 8]> = keys
        .iter()
        .map(|&(x, y, z)| {
            std::array::from_fn(|c| {
                let (dx, dz, dy) = ((c & 1) as i32, ((c >> 1) & 1) as i32, (c >> 2) as i32);
                level0
                    .get(&(x * 2 + dx, y * 2 + dy, z * 2 + dz))
                    .map(|g| &**g)
            })
        })
        .collect();
    println!("voxel_mip: {} level-1 sections per iteration", groups.len());
    let rule = MipRule::PROPOSED;
    let mut g = c.benchmark_group("voxel_mip_level1");
    g.throughput(Throughput::Elements(groups.len() as u64));
    g.bench_function("reference", |b| {
        b.iter(|| {
            for kids in &groups {
                black_box(mip(*kids, 1, rule, &class));
            }
        });
    });
    let mut out = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
    g.bench_function("optimized", |b| {
        b.iter(|| {
            for kids in &groups {
                mip_into(&mut out, *kids, 1, rule, &table);
                black_box(&out);
            }
        });
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
