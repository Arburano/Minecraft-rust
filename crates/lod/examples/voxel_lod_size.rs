//! T1-59 part 1: what voxel LOD levels 1–4 would cost on generated terrain
//! (numbers for ADR-0023).
//!
//! `cargo run --release -p lod --example voxel_lod_size [columns_per_side] [build]`
//!
//! Generates `n × n` columns (default 32: 1,024 columns, 512 × 512 blocks)
//! of the build's overworld (default `classic`, seed 7), then builds the
//! pyramid with the reference mip ([`lod::voxel::mip`]) and prints, per
//! level: sections, non-empty sections, in-memory palette bytes, zstd bytes,
//! and the time of one mip step. Then the cost of one edit: the 4 ancestors
//! rebuilt whole, and kept current one voxel per level.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_core::jobs::JobPool;
use lod::pyramid::Pyramid;
use lod::voxel::{ClassTable, MAX_VOXEL_LEVEL, MipRule, VoxelClass, mip, mip_into, remip_at};
use world::registry::RenderLayer;
use world::{BlockStateId, ColumnPos, SECTION_VOLUME, Section, WorldBounds};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

type Grid = Box<[BlockStateId; SECTION_VOLUME]>;
/// Section position at a level: (x, y, z), y counted from the world bottom.
type Key = (i32, i32, i32);

fn sizes(g: &[BlockStateId; SECTION_VOLUME]) -> (usize, usize) {
    let s = Section::from_blocks(g);
    let mut enc = Vec::new();
    s.encode(&mut enc);
    let z = zstd::bulk::compress(&enc, 3).map_or(enc.len(), |v| v.len());
    (s.storage_bytes(), z)
}

fn children(
    level: &HashMap<Key, Grid>,
    (x, y, z): Key,
) -> [Option<&[BlockStateId; SECTION_VOLUME]>; 8] {
    std::array::from_fn(|c| {
        let (dx, dz, dy) = ((c & 1) as i32, ((c >> 1) & 1) as i32, (c >> 2) as i32);
        level
            .get(&(x * 2 + dx, y * 2 + dy, z * 2 + dz))
            .map(|g| &**g)
    })
}

fn pct(sorted: &[Duration], q: f64) -> f64 {
    sorted
        .get(((sorted.len().max(1) - 1) as f64 * q) as usize)
        .map_or(0.0, |d| d.as_secs_f64() * 1e3)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let n: i32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(32);
    let build = args.next().unwrap_or_else(|| "classic".to_owned());
    let mods = world::modset::source_build(&build).expect("build");
    let reg = mods
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry");
    let src = mods.read("worldgen/overworld.toml").expect("config");
    let cfg = WorldgenConfig::from_toml(&src, &reg).expect("config");
    let bounds = WorldBounds::default();
    let ctx = Arc::new(GenContext::new(7, cfg, bounds));
    let pipeline = Arc::new(Pipeline::overworld());
    let pool = JobPool::new(4).expect("pool");
    let positions: Vec<ColumnPos> = (0..n)
        .flat_map(|x| (0..n).map(move |z| ColumnPos { x, z }))
        .collect();
    let t = Instant::now();
    let protos = pipeline.generate_parallel(&ctx, &pool, &positions);
    println!(
        "build {build}, {} columns ({n} × {n}) generated in {:.1} s",
        protos.len(),
        t.elapsed().as_secs_f64()
    );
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

    // Level 0: the world sections (non-air only), and their own sizes.
    let mut level: HashMap<Key, Grid> = HashMap::new();
    let (mut col_mem, mut col_zstd) = (0usize, 0usize);
    let mut columns: Vec<(ColumnPos, Vec<Section>)> = Vec::new();
    for p in protos {
        let Some(col) = p.into_column(&reg) else {
            continue;
        };
        let pos = col.pos();
        columns.push((pos, col.sections().to_vec()));
        let mut enc = Vec::new();
        for (sy, s) in col.sections().iter().enumerate() {
            col_mem += s.storage_bytes();
            s.encode(&mut enc);
            if s.all_air() {
                continue;
            }
            let mut g = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
            s.unpack_into(&mut g);
            level.insert((pos.x, sy as i32, pos.z), g);
        }
        col_zstd += zstd::bulk::compress(&enc, 3).map_or(enc.len(), |v| v.len());
    }
    let cols = (n * n) as f64;
    println!(
        "level 0 (columns): {} non-air sections, memory {:.1} MiB, zstd {:.1} MiB ({:.1} KiB per column)",
        level.len(),
        col_mem as f64 / 1048576.0,
        col_zstd as f64 / 1048576.0,
        col_zstd as f64 / 1024.0 / cols
    );

    let rule = MipRule::PROPOSED;
    let table = ClassTable::from_fn(reg.len(), class);
    let mut fast = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
    let mut pyramid: Vec<HashMap<Key, Grid>> = vec![level];
    let (mut all_mem, mut all_zstd) = (0usize, 0usize);
    let mut step_p50 = Vec::new();
    for lvl in 1..=MAX_VOXEL_LEVEL {
        let below = &pyramid[usize::from(lvl - 1)];
        let mut keys: Vec<Key> = below
            .keys()
            .map(|&(x, y, z)| (x.div_euclid(2), y.div_euclid(2), z.div_euclid(2)))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let mut next = HashMap::new();
        let mut times = Vec::with_capacity(keys.len());
        let mut fast_times = Vec::with_capacity(keys.len());
        let (mut mem, mut zst, mut empty) = (0usize, 0usize, 0usize);
        for k in keys {
            let t = Instant::now();
            let g = mip(children(below, k), lvl, rule, &class);
            times.push(t.elapsed());
            // The optimized mip (part 2), checked against the reference.
            let t = Instant::now();
            mip_into(&mut fast, children(below, k), lvl, rule, &table);
            fast_times.push(t.elapsed());
            assert_eq!(*fast, *g, "optimized mip differs at level {lvl}, {k:?}");
            if g.iter().all(|&s| s == BlockStateId::AIR) {
                empty += 1;
                continue;
            }
            let (m, z) = sizes(&g);
            mem += m;
            zst += z;
            next.insert(k, g);
        }
        times.sort();
        fast_times.sort();
        step_p50.push(pct(&times, 0.5));
        println!(
            "level {lvl}: {} sections built ({empty} came out empty), memory {:.2} MiB, zstd {:.2} MiB ({:.0} bytes per section), mip p50 {:.3} ms, p99 {:.3} ms; optimized p50 {:.4} ms, p99 {:.4} ms (same result)",
            next.len(),
            mem as f64 / 1048576.0,
            zst as f64 / 1048576.0,
            zst as f64 / next.len().max(1) as f64,
            pct(&times, 0.5),
            pct(&times, 0.99),
            pct(&fast_times, 0.5),
            pct(&fast_times, 0.99),
        );
        all_mem += mem;
        all_zstd += zst;
        pyramid.push(next);
    }
    println!(
        "levels 1–{MAX_VOXEL_LEVEL}: memory {:.2} MiB ({:.1} % of the columns' {:.1} MiB), zstd {:.2} MiB ({:.1} % of the columns'); per 1,000 columns: memory {:.2} MiB, zstd {:.2} MiB",
        all_mem as f64 / 1048576.0,
        100.0 * all_mem as f64 / col_mem as f64,
        col_mem as f64 / 1048576.0,
        all_zstd as f64 / 1048576.0,
        100.0 * all_zstd as f64 / col_zstd as f64,
        all_mem as f64 / 1048576.0 * 1000.0 / cols,
        all_zstd as f64 / 1048576.0 * 1000.0 / cols,
    );

    // The pyramid (part 2): built column by column, checked against the
    // reference levels above, then kept current by section edits.
    let mut pyr = Pyramid::new(rule, table.clone());
    let mut insert_times = Vec::with_capacity(columns.len());
    for (pos, sections) in &columns {
        let t = Instant::now();
        pyr.insert_column(*pos, sections);
        insert_times.push(t.elapsed());
    }
    for lvl in 1..=MAX_VOXEL_LEVEL {
        let want = &pyramid[usize::from(lvl)];
        assert_eq!(pyr.sections_per_level()[usize::from(lvl - 1)], want.len());
        let mut got = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
        for (k, g) in want {
            pyr.section(lvl, *k)
                .expect("pyramid section")
                .unpack_into(&mut got);
            assert_eq!(*got, **g, "pyramid differs at level {lvl}, {k:?}");
        }
    }
    let total: Duration = insert_times.iter().sum();
    insert_times.sort();
    println!(
        "pyramid built column by column (same as the reference): {:.1} ms for {} columns, per column p50 {:.3} ms, p99 {:.3} ms; memory {:.2} MiB",
        total.as_secs_f64() * 1e3,
        columns.len(),
        pct(&insert_times, 0.5),
        pct(&insert_times, 0.99),
        pyr.storage_bytes() as f64 / 1048576.0
    );
    // The same in batches of 64 columns (a generator batch).
    let mut batched = Pyramid::new(rule, table.clone());
    let mut batch_times = Vec::new();
    for chunk in columns.chunks(64) {
        let t = Instant::now();
        batched.insert_columns(chunk.iter().map(|(p, s)| (*p, s.as_slice())));
        batch_times.push(t.elapsed());
    }
    assert_eq!(batched.sections_per_level(), pyr.sections_per_level());
    let total: Duration = batch_times.iter().sum();
    println!(
        "pyramid built in batches of 64 columns: {:.1} ms, {:.3} ms per column",
        total.as_secs_f64() * 1e3,
        total.as_secs_f64() * 1e3 / columns.len() as f64
    );
    pyr.take_changed();
    let mut pedit_times = Vec::with_capacity(1000);
    let n_columns = columns.len();
    for i in 0..1000usize {
        let (pos, sections) = &mut columns[(i * 37) % n_columns];
        let sy = 3 + i % 4;
        let Some(sec) = sections.get_mut(sy) else {
            continue;
        };
        let local = ((i * 5) % 16, (i * 3) % 16, (i * 7) % 16);
        let b = if i % 2 == 0 {
            BlockStateId::AIR
        } else {
            BlockStateId(1)
        };
        sec.set(lod::voxel::index(local.0, local.1, local.2), b);
        let t = Instant::now();
        pyr.section_changed(*pos, sy, sec);
        pedit_times.push(t.elapsed());
    }
    pedit_times.sort();
    println!(
        "pyramid, one section edit (octant per level, 1,000 edits, {} sections changed): p50 {:.1} µs, p99 {:.1} µs, max {:.1} µs",
        pyr.take_changed().len(),
        pct(&pedit_times, 0.5) * 1e3,
        pct(&pedit_times, 0.99) * 1e3,
        pct(&pedit_times, 1.0) * 1e3,
    );

    // One edit: a block in section (3, 5, 3) changes; its 4 ancestors are
    // rebuilt one level after the other (median of 20).
    let mut edit_times = Vec::new();
    for i in 0..20 {
        let key0: Key = (3 + i % 4, 5, 3 + i / 4);
        if let Some(g) = pyramid[0].get_mut(&key0) {
            g[lod::voxel::index(7, 7, 7)] = BlockStateId::AIR;
        }
        let t = Instant::now();
        let mut k = key0;
        for lvl in 1..=MAX_VOXEL_LEVEL {
            k = (k.0.div_euclid(2), k.1.div_euclid(2), k.2.div_euclid(2));
            let g = mip(
                children(&pyramid[usize::from(lvl - 1)], k),
                lvl,
                rule,
                &class,
            );
            pyramid[usize::from(lvl)].insert(k, g);
        }
        edit_times.push(t.elapsed());
    }
    edit_times.sort();
    // The same edits kept current incrementally: one voxel per level
    // ([`remip_at`]), all 4 levels even when a level does not change.
    let mut inc_times = Vec::new();
    for i in 0..1000usize {
        let ii = i as i32;
        let key0: Key = (3 + ii % 16, 4 + ii % 3, 3 + (ii / 16) % 16);
        let local = ((i * 5) % 16, (i * 3) % 16, (i * 7) % 16);
        if let Some(g) = pyramid[0].get_mut(&key0) {
            g[lod::voxel::index(local.0, local.1, local.2)] = BlockStateId::AIR;
        }
        let t = Instant::now();
        let (mut k, mut at) = (key0, local);
        for lvl in 1..=MAX_VOXEL_LEVEL {
            let parent_key = (k.0.div_euclid(2), k.1.div_euclid(2), k.2.div_euclid(2));
            let child = (((k.1 - parent_key.1 * 2) * 2 + (k.2 - parent_key.2 * 2)) * 2
                + (k.0 - parent_key.0 * 2)) as usize;
            let (below, above) = pyramid.split_at_mut(usize::from(lvl));
            let kids = children(&below[usize::from(lvl - 1)], parent_key);
            let parent = above[0]
                .entry(parent_key)
                .or_insert_with(|| Box::new([BlockStateId::AIR; SECTION_VOLUME]));
            let (pos, _changed) = remip_at(parent, kids, child, at, lvl, rule, &class);
            k = parent_key;
            at = pos;
        }
        inc_times.push(t.elapsed());
    }
    inc_times.sort();
    println!(
        "one edit kept current incrementally (one voxel per level, 1,000 edits): p50 {:.2} µs, p99 {:.2} µs, max {:.2} µs",
        pct(&inc_times, 0.5) * 1e3,
        pct(&inc_times, 0.99) * 1e3,
        pct(&inc_times, 1.0) * 1e3,
    );
    println!(
        "one edit, 4 ancestors rebuilt (reference mip): p50 {:.3} ms, max {:.3} ms (sum of level p50s {:.3} ms)",
        pct(&edit_times, 0.5),
        pct(&edit_times, 1.0),
        step_p50.iter().sum::<f64>()
    );
}
