//! T1-52: a coherent walk through `WorldMap::get_block` and the read cursor
//! `WorldMap::reader` vs direct `Section` access.
//!
//! A separate bench binary from `map`: with these cases in the same binary,
//! `map_get_4096` there measured ≈ 33 µs instead of ≈ 24 µs (different code
//! generation of the same `get_block`, VM), which would hide real changes.
//!
//! Budget (proposed in T1-01, performance-budgets "World map get/set"): map
//! `get_block` / `set_block` within 2x of section `get` / `set` on the same cells.
//! Corpus: T0-12 `test_corpus`, seed 0, 8x8 columns, sections 0..8. 4,096 random
//! cells per iteration (fixed RNG); results are per batch, divide by 4,096.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use world::coords::BlockPos;
use world::{
    BlockDef, BlockProps, Column, ColumnPos, RegistryBuilder, Section, WorldBounds, WorldMap,
};
use worldgen::test_corpus::{CorpusArea, test_corpus};

const N: usize = 4096;

fn bench_walk(c: &mut Criterion) {
    // Registry with ten states so the corpus' numeric IDs 0..=9 are all valid.
    let mut b = RegistryBuilder::new();
    b.add_mod(
        "bench",
        (2..10)
            .map(|i| BlockDef::simple(&format!("bench:b{i}"), BlockProps::MISSING))
            .collect(),
    );
    let registry = Arc::new(b.build().expect("valid registry"));
    let bounds = WorldBounds {
        min_section_y: 0,
        section_count: 8,
    };
    let area = CorpusArea {
        x: 0..8,
        y: 0..8,
        z: 0..8,
    };
    let columns = test_corpus(0, &area);
    let mut map = WorldMap::new(Arc::clone(&registry), bounds);
    let mut sections: Vec<Section> = Vec::new();
    for col in &columns {
        sections.extend(col.sections().iter().cloned());
        let column = Column::from_sections(
            ColumnPos { x: col.x, z: col.z },
            bounds,
            col.sections().to_vec(),
            &registry,
        )
        .expect("8 sections");
        map.insert_column(column).expect("same bounds");
    }
    let mut g = c.benchmark_group("world_map");
    g.throughput(Throughput::Elements(N as u64));
    // T1-52: a coherent walk, as mesh gather, light and physics read: a 16^3
    // box at offset (8, 40, 8), so it spans 8 sections, in YZX order.
    let walk: Vec<(BlockPos, usize, usize)> = (0..16)
        .flat_map(|y| (0..16).flat_map(move |z| (0..16).map(move |x| (x + 8, y + 40, z + 8))))
        .map(|(x, y, z): (i32, i32, i32)| {
            let (cx, cz) = (x / 16, z / 16);
            let slot = (cx * 8 + cz) as usize * 8 + (y / 16) as usize;
            let index = (((y % 16) * 16 + z % 16) * 16 + x % 16) as usize;
            (BlockPos::new(x, y, z), slot, index)
        })
        .collect();
    g.bench_function("walk_section_get_4096", |b| {
        b.iter(|| {
            let mut acc = 0u32;
            for &(_, slot, index) in &walk {
                acc = acc.wrapping_add(u32::from(sections[slot].get(index).0));
            }
            black_box(acc)
        })
    });
    g.bench_function("walk_map_get_4096", |b| {
        b.iter(|| {
            let mut acc = 0u32;
            for &(pos, _, _) in &walk {
                acc = acc.wrapping_add(u32::from(map.get_block(pos).map_or(0, |id| id.0)));
            }
            black_box(acc)
        })
    });
    g.bench_function("walk_reader_get_4096", |b| {
        b.iter(|| {
            let mut reader = map.reader();
            let mut acc = 0u32;
            for &(pos, _, _) in &walk {
                acc = acc.wrapping_add(u32::from(reader.get(pos).map_or(0, |id| id.0)));
            }
            black_box(acc)
        })
    });
    g.finish();
}

criterion_group!(benches, bench_walk);
criterion_main!(benches);
