//! T1-59 part 2 (step 5a): what the meshes of the voxel LOD sections cost
//! on generated terrain.
//!
//! `cargo run --release -p lod --example voxel_lod_mesh [columns_per_side] [build] [caves|solid|sky]`
//!
//! Generates `n × n` columns (default 64: 4,096 columns, 1,024 × 1,024
//! blocks, so that level-4 sections have all their neighbors inside) of the
//! build's overworld (default `classic`, seed 7), builds the pyramid, and
//! meshes every complete section of every level with the terrain's cubic
//! greedy mesher at the section's size ([`lod::SectionMesh`]), neighbors
//! taken from the same pyramid. Only sections whose neighbors all lie in
//! the generated area are counted, so that the area's edge adds no faces.
//!
//! The third argument says what is done with air nobody can see from
//! outside (the caves):
//!
//! - `caves` (default): nothing;
//! - `solid`: the air under each block column's surface is filled with
//!   stone before the pyramid is built (the rule that would lose overhangs,
//!   arches and the space under trees);
//! - `sky`: at every level, air of a section column that is not connected
//!   to the sky within that column is filled (a flood fill from the top
//!   layer, six ways); what is open to the side stays.
//!
//! Prints, per level: sections, sections with faces, vertices, vertices per
//! 1,000 columns, the share of each face direction and the mesh time; then
//! the vertices of the voxel rings of a far view of 256 chunks around 12
//! chunks of full data (level 1 covers the middle too, under the terrain).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_core::jobs::JobPool;
use lod::pyramid::Pyramid;
use lod::voxel::{ClassTable, MAX_VOXEL_LEVEL, MipRule, VoxelClass};
use lod::{LodSection, SectionKey, SectionMesh};
use mesh::section::{SectionInput, SectionMesher};
use world::registry::RenderLayer;
use world::{BlockStateId, ColumnPos, SECTION_SIZE, SECTION_VOLUME, Section, WorldBounds};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

/// A section position at a level: (x, y, z), y counted from the world bottom.
type Key = (i32, i32, i32);

/// Chunks of full data the rings are computed for (the default).
const FULL_DATA: i32 = 12;

fn pct(sorted: &[Duration], q: f64) -> f64 {
    sorted
        .get(((sorted.len().max(1) - 1) as f64 * q) as usize)
        .map_or(0.0, |d| d.as_secs_f64() * 1e3)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let n: i32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(64);
    let build = args.next().unwrap_or_else(|| "classic".to_owned());
    let caves = args.next().unwrap_or_else(|| "caves".to_owned());
    assert!(
        ["caves", "solid", "sky"].contains(&caves.as_str()),
        "third argument: caves, solid or sky"
    );
    let mods = world::modset::source_build(&build).expect("build");
    let reg = mods
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry");
    let src = mods.read("worldgen/overworld.toml").expect("config");
    let cfg = WorldgenConfig::from_toml(&src, &reg).expect("config");
    let ctx = Arc::new(GenContext::new(7, cfg, WorldBounds::default()));
    let pipeline = Arc::new(Pipeline::overworld());
    let pool = JobPool::new(4).expect("pool");
    let positions: Vec<ColumnPos> = (0..n)
        .flat_map(|x| (0..n).map(move |z| ColumnPos { x, z }))
        .collect();
    let mut columns: Vec<(ColumnPos, Vec<Section>)> = pipeline
        .generate_parallel(&ctx, &pool, &positions)
        .into_iter()
        .filter_map(|p| p.into_column(&reg))
        .map(|c| (c.pos(), c.sections().to_vec()))
        .collect();
    println!(
        "build {build}, {} columns ({n} × {n}), {caves}",
        columns.len()
    );

    if caves == "solid" {
        let stone = reg.state_id("core:stone").unwrap_or(BlockStateId(1));
        let side = SECTION_SIZE as usize;
        for (_, sections) in &mut columns {
            for x in 0..side {
                for z in 0..side {
                    let mut top = None;
                    for (sy, s) in sections.iter().enumerate().rev() {
                        if s.all_air() {
                            continue;
                        }
                        if (0..side)
                            .rev()
                            .any(|y| s.get((y * side + z) * side + x) != BlockStateId::AIR)
                        {
                            top = Some(sy);
                            break;
                        }
                    }
                    let Some(top) = top else { continue };
                    for s in sections.iter_mut().take(top + 1) {
                        for y in 0..side {
                            let i = (y * side + z) * side + x;
                            if s.get(i) == BlockStateId::AIR {
                                s.set(i, stone);
                            }
                        }
                    }
                }
            }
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
    let is_opaque = |s: BlockStateId| s != BlockStateId::AIR && reg.props(s).opaque;
    let is_transparent = |b: BlockStateId| b != BlockStateId::AIR && !is_opaque(b);
    let color = |_: u16| [0u32; 2];

    let mut pyramid = Pyramid::new(MipRule::PROPOSED, ClassTable::from_fn(reg.len(), class));
    let t = Instant::now();
    for chunk in columns.chunks(64) {
        pyramid.insert_columns(chunk.iter().map(|(p, s)| (*p, s.as_slice())));
    }
    pyramid.take_changed();
    let _ = pyramid.newly_complete();
    println!(
        "pyramid built in {:.0} ms; sections with blocks per level (1–4): {:?}",
        t.elapsed().as_secs_f64() * 1e3,
        pyramid.sections_per_level()
    );

    // The sections to mesh: the pyramid's, or with the enclosed air filled.
    let height = i32::try_from(columns[0].1.len()).expect("height");
    let mut store: HashMap<(u8, Key), Section> = HashMap::new();
    for lvl in 1..=MAX_VOXEL_LEVEL {
        let (side, top) = (n >> lvl, (height - 1) >> lvl);
        for sx in 0..side {
            for sz in 0..side {
                for sy in 0..=top {
                    let k = (sx, sy, sz);
                    if let Some(s) = pyramid.section(lvl, k) {
                        store.insert((lvl, k), s.clone());
                    }
                }
                if caves != "sky" {
                    continue;
                }
                // One section column as a grid of voxels, (y * 16 + z) * 16 + x.
                let (w, h) = (16usize, (top as usize + 1) * 16);
                let mut grid = vec![BlockStateId::AIR; w * w * h];
                let mut buf = [BlockStateId::AIR; SECTION_VOLUME];
                for sy in 0..=top {
                    if let Some(s) = store.get(&(lvl, (sx, sy, sz))) {
                        s.unpack_into(&mut buf);
                        let base = sy as usize * SECTION_VOLUME;
                        grid[base..base + SECTION_VOLUME].copy_from_slice(&buf);
                    }
                }
                // Open air: reached from the top layer, six ways.
                let mut open = vec![false; grid.len()];
                let mut queue: Vec<usize> = Vec::new();
                for i in grid.len() - w * w..grid.len() {
                    if grid[i] == BlockStateId::AIR {
                        open[i] = true;
                        queue.push(i);
                    }
                }
                while let Some(i) = queue.pop() {
                    let (y, z, x) = (i / (w * w), i / w % w, i % w);
                    for (dy, dz, dx) in [
                        (-1, 0, 0),
                        (1, 0, 0),
                        (0, -1, 0),
                        (0, 1, 0),
                        (0, 0, -1),
                        (0, 0, 1),
                    ] {
                        let (ny, nz, nx) = (y as i32 + dy, z as i32 + dz, x as i32 + dx);
                        if nx < 0
                            || nz < 0
                            || ny < 0
                            || nx >= w as i32
                            || nz >= w as i32
                            || ny >= h as i32
                        {
                            continue;
                        }
                        let j = (ny * w as i32 * w as i32 + nz * w as i32 + nx) as usize;
                        if grid[j] == BlockStateId::AIR && !open[j] {
                            open[j] = true;
                            queue.push(j);
                        }
                    }
                }
                let stone = reg.state_id("core:stone").unwrap_or(BlockStateId(1));
                for sy in 0..=top {
                    let base = sy as usize * SECTION_VOLUME;
                    let slice = &mut grid[base..base + SECTION_VOLUME];
                    if !slice
                        .iter()
                        .enumerate()
                        .any(|(i, v)| *v == BlockStateId::AIR && !open[base + i])
                    {
                        continue;
                    }
                    for (i, v) in slice.iter_mut().enumerate() {
                        if *v == BlockStateId::AIR && !open[base + i] {
                            *v = stone;
                        }
                    }
                    let mut layer = [BlockStateId::AIR; SECTION_VOLUME];
                    layer.copy_from_slice(slice);
                    store.insert((lvl, (sx, sy, sz)), Section::from_blocks(&layer));
                }
            }
        }
    }

    let air = Section::new();
    let mut ring_vertices = 0.0;
    for lvl in 1..=MAX_VOXEL_LEVEL {
        let side = n >> lvl;
        if side < 3 {
            println!("level {lvl}: no section has all its neighbors in {n} × {n} columns");
            continue;
        }
        let (mut mesh, mut out) = (SectionMesh::new(), Vec::new());
        let (mut input, mut quads) = (SectionInput::new(), SectionMesher::new());
        let top = (height - 1) >> lvl;
        let (mut drawn, mut verts, mut most, mut times) = (0usize, 0usize, 0usize, Vec::new());
        // Vertices by face, in the mesher's order.
        let mut by_face = [0usize; 6];
        for sx in 1..side - 1 {
            for sz in 1..side - 1 {
                for sy in 0..=top {
                    let neighbor = |d: [i32; 3]| -> Option<&Section> {
                        let k: Key = (sx + d[0], sy + d[1], sz + d[2]);
                        (0..=top)
                            .contains(&k.1)
                            .then(|| store.get(&(lvl, k)))
                            .flatten()
                    };
                    let faces = [
                        neighbor([0, 1, 0]),
                        neighbor([0, -1, 0]),
                        neighbor([1, 0, 0]),
                        neighbor([-1, 0, 0]),
                        neighbor([0, 0, 1]),
                        neighbor([0, 0, -1]),
                    ];
                    let s = LodSection {
                        key: SectionKey {
                            level: lvl,
                            x: sx,
                            y: sy,
                            z: sz,
                        },
                        section: store.get(&(lvl, (sx, sy, sz))).unwrap_or(&air).clone(),
                        emitters: Vec::new(),
                    };
                    let t = Instant::now();
                    mesh.mesh(&s, faces, is_opaque, color, 0, &mut out);
                    times.push(t.elapsed());
                    drawn += usize::from(!out.is_empty());
                    verts += out.len();
                    most = most.max(out.len());
                    input.gather(&s.section, faces, is_transparent);
                    for (f, list) in quads.mesh(&input).iter().enumerate() {
                        by_face[f] += 6 * list.len();
                    }
                }
            }
        }
        times.sort();
        // Vertices per 1,000 columns of this level's ring, and the ring of a
        // far view of 256 chunks: level n covers `2^(n-1) · 12` to `2^n · 12`
        // chunks, level 1 the middle too.
        let counted = usize::try_from(((side - 2) << lvl) * ((side - 2) << lvl)).expect("area");
        let per_mille = verts as f64 * 1000.0 / counted as f64;
        let lo = if lvl == 1 { 0 } else { FULL_DATA << (lvl - 1) };
        let hi = FULL_DATA << lvl;
        let ring = f64::from((2 * hi) * (2 * hi) - (2 * lo) * (2 * lo));
        ring_vertices += per_mille * ring / 1000.0;
        let share = |part: usize| 100.0 * part as f64 / verts.max(1) as f64;
        println!(
            "level {lvl}: {} sections ({} with faces), vertices {} in all, {:.0} per section with faces, {} at most; mesh p50 {:.3} ms, p99 {:.3} ms; {:.0} vertices per 1,000 columns",
            times.len(),
            drawn,
            verts,
            verts as f64 / drawn.max(1) as f64,
            most,
            pct(&times, 0.5),
            pct(&times, 0.99),
            per_mille,
        );
        println!(
            "    by face: up {:.0} %, down {:.0} %, ±x {:.0} %, ±z {:.0} %",
            share(by_face[0]),
            share(by_face[1]),
            share(by_face[2] + by_face[3]),
            share(by_face[4] + by_face[5]),
        );
    }
    println!(
        "the voxel rings of a far view of 256 chunks around {FULL_DATA} chunks of full data ({caves}): about {:.2} M vertices ({:.0} MiB at 16 bytes)",
        ring_vertices / 1e6,
        ring_vertices * 16.0 / 1048576.0
    );
}
