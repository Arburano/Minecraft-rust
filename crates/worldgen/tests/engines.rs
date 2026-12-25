//! Landscape engines (worldgen.md, "Engines"): the `climate` engine of the
//! `overworld_plus` module is deterministic, varied, continuous and keeps
//! trees exact across column borders; configs are checked.

use std::collections::HashSet;
use std::sync::Arc;

use engine_core::jobs::JobPool;
use world::{BlockStateId, ColumnPos, Registry, WorldBounds};
use worldgen::{
    ConfigError, Engine, GenContext, Pipeline, ProtoColumn, Stage, TreeShape, WorldgenConfig,
};

fn plus() -> world::ModSet {
    world::modset::source_build("classic_plus").expect("build")
}

fn registry() -> Registry {
    plus()
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry")
}

fn source() -> String {
    plus().read("worldgen/overworld.toml").expect("config")
}

fn context(reg: &Registry, seed: u64) -> GenContext {
    let config = WorldgenConfig::from_toml(&source(), reg).expect("valid config");
    GenContext::new(seed, config, WorldBounds::default())
}

#[test]
fn builds_pick_their_engine() {
    let reg = registry();
    assert!(matches!(context(&reg, 1).config.engine, Engine::Climate(_)));
    let classic = world::modset::source_build("classic").expect("classic");
    let creg = classic.registry_builder().expect("b").build().expect("r");
    let src = classic.read("worldgen/overworld.toml").expect("config");
    let cfg = WorldgenConfig::from_toml(&src, &creg).expect("classic config");
    assert_eq!(cfg.engine.name(), "classic");
    // The classic build does not carry the advanced module's blocks.
    assert!(creg.state_id("overworld_plus:spruce_log").is_none());
}

#[test]
fn climate_columns_are_deterministic() {
    let reg = registry();
    let ctx = Arc::new(context(&reg, 99));
    let pipeline = Arc::new(Pipeline::overworld());
    let positions: Vec<ColumnPos> = (-2..2)
        .flat_map(|x| (-2..2).map(move |z| ColumnPos { x, z }))
        .collect();
    let serial: Vec<u64> = positions
        .iter()
        .map(|&p| pipeline.generate(&ctx, p).hash())
        .collect();
    let again = Arc::new(context(&reg, 99));
    let pool = JobPool::new(3).expect("pool");
    let parallel: Vec<u64> = pipeline
        .generate_parallel(&again, &pool, &positions)
        .iter()
        .map(ProtoColumn::hash)
        .collect();
    assert_eq!(serial, parallel, "positions are already sorted by (x, z)");
    let other = context(&reg, 100);
    assert_ne!(serial[0], pipeline.generate(&other, positions[0]).hash());
}

#[test]
fn climate_landscape_is_varied_and_continuous() {
    let reg = registry();
    let ctx = context(&reg, 2026);
    let sea = ctx.config.sea_level;
    let (mut ocean, mut mountain, mut biomes) = (0, 0, HashSet::new());
    let mut steepest = 0;
    // 12 km × 12 km, every 48 blocks, plus the next block for the slope.
    for gz in -125..125 {
        for gx in -125..125 {
            let (x, z) = (gx * 48, gz * 48);
            let s = ctx.surface(x, z);
            let next = ctx.surface(x + 1, z);
            steepest = steepest.max((s.height - next.height).abs());
            biomes.insert(s.biome);
            if s.height < sea - 10 {
                ocean += 1;
            }
            if s.height > sea + 60 {
                mountain += 1;
            }
        }
    }
    let n = 250 * 250;
    assert!(ocean * 20 > n, "oceans: {ocean} of {n}");
    assert!(mountain * 100 > n, "mountains: {mountain} of {n}");
    assert!(biomes.len() >= 7, "only {} biomes", biomes.len());
    // Continuous height: no cliffs taller than a few blocks between neighbors.
    assert!(steepest <= 6, "a {steepest}-block step between neighbors");
}

#[test]
fn every_tree_kind_is_complete_across_column_borders() {
    let reg = registry();
    let ctx = context(&reg, 7);
    let full = Pipeline::overworld();
    let mut no_trees = Pipeline::overworld();
    struct Nothing;
    impl Stage for Nothing {
        fn id(&self) -> &str {
            "core:trees"
        }
        fn run(&self, _: &GenContext, _: &mut ProtoColumn) {}
    }
    assert!(no_trees.replace("core:trees", Box::new(Nothing)));
    // Forested 3×3 groups of columns, three per tree kind.
    let kinds = ctx.config.tree_kinds.len();
    let mut found = vec![0usize; kinds];
    let mut area = Vec::new();
    'search: for gz in -60..60 {
        for gx in -60..60 {
            let (cx, cz) = (gx * 6, gz * 6);
            let s = ctx.surface(cx * 16 + 8, cz * 16 + 8);
            let biome = &ctx.config.biomes[usize::from(s.biome)];
            let grows: Vec<usize> = if biome.trees.is_empty() {
                vec![0]
            } else {
                biome.trees.iter().map(|&k| usize::from(k)).collect()
            };
            if biome.trees_per_column >= 2.0 && grows.iter().any(|&k| found[k] < 3) {
                for k in grows {
                    found[k] += 1;
                }
                for z in cz - 1..=cz + 1 {
                    for x in cx - 1..=cx + 1 {
                        area.push(ColumnPos { x, z });
                    }
                }
            }
            if found.iter().all(|&n| n >= 3) {
                break 'search;
            }
        }
    }
    assert!(found.iter().all(|&n| n >= 3), "forests per kind: {found:?}");
    let after: Vec<ProtoColumn> = area.iter().map(|&p| full.generate(&ctx, p)).collect();
    let before: Vec<ProtoColumn> = area.iter().map(|&p| no_trees.generate(&ctx, p)).collect();
    let at = |cols: &[ProtoColumn], wx: i32, y: i32, wz: i32| {
        let pos = ColumnPos {
            x: wx.div_euclid(16),
            z: wz.div_euclid(16),
        };
        cols.iter()
            .find(|c| c.pos == pos)
            .map(|c| c.get(wx.rem_euclid(16) as usize, y, wz.rem_euclid(16) as usize))
    };
    let logs: HashSet<BlockStateId> = ctx.config.tree_kinds.iter().map(|t| t.log).collect();
    let (mut per_kind, mut border) = (vec![0usize; ctx.config.tree_kinds.len()], 0usize);
    for c in &after {
        for z in 0..16 {
            for x in 0..16 {
                for y in -63..319 {
                    let log = c.get(x, y, z);
                    if !logs.contains(&log) || c.get(x, y + 1, z) == log {
                        continue;
                    }
                    let Some(k) = ctx.config.tree_kinds.iter().position(|t| t.log == log) else {
                        continue;
                    };
                    let kind = &ctx.config.tree_kinds[k];
                    let (wx, wz) = (c.pos.x * 16 + x as i32, c.pos.z * 16 + z as i32);
                    let top = y + 1;
                    let mut base = y;
                    while c.get(x, base - 1, z) == log {
                        base -= 1;
                    }
                    // The crown cells of this shape: (dy from top, radius, keep corners).
                    let layers: Vec<(i32, i32, bool)> =
                        match kind.shape {
                            TreeShape::Round => (-2..=1)
                                .map(|dy| (dy, if dy >= 0 { 1 } else { 2 }, dy == -1))
                                .collect(),
                            TreeShape::Cone => std::iter::once((0, 0, false))
                                .chain((base + 2..top).rev().enumerate().map(|(i, yy)| {
                                    (yy - top, if i % 2 == 0 { 1 } else { 2 }, false)
                                }))
                                .collect(),
                        };
                    let mut crosses = false;
                    for (dy, r, corners) in layers {
                        for dz in -r..=r {
                            for dx in -r..=r {
                                if r > 0 && dx.abs() == r && dz.abs() == r && !corners {
                                    continue;
                                }
                                let (cx, cy, cz) = (wx + dx, top + dy, wz + dz);
                                let (Some(was), Some(now)) =
                                    (at(&before, cx, cy, cz), at(&after, cx, cy, cz))
                                else {
                                    continue; // outside the generated area
                                };
                                if cx.div_euclid(16) != c.pos.x || cz.div_euclid(16) != c.pos.z {
                                    crosses = true;
                                }
                                if was == BlockStateId::AIR {
                                    assert!(
                                        logs.contains(&now)
                                            || ctx
                                                .config
                                                .tree_kinds
                                                .iter()
                                                .any(|t| t.leaves == now),
                                        "crown hole at {cx},{cy},{cz} ({:?})",
                                        kind.shape
                                    );
                                }
                            }
                        }
                    }
                    per_kind[k] += 1;
                    border += usize::from(crosses);
                }
            }
        }
    }
    assert!(
        per_kind.iter().all(|&n| n > 3),
        "trees per kind: {per_kind:?}"
    );
    assert!(
        border > 0,
        "no crown crosses a border; the test proves nothing"
    );
}

#[test]
fn configs_are_checked() {
    let reg = registry();
    let src = source();
    let err = |text: &str| WorldgenConfig::from_toml(text, &reg).err();
    assert!(matches!(
        err(&src.replace("engine = \"climate\"", "engine = \"voronoi\"")),
        Some(ConfigError::Invalid(_))
    ));
    let without_table = src.replace("[climate]", "[unused]");
    assert!(err(&without_table).is_some());
    assert!(matches!(
        err(&src.replace("trees = [\"birch\"]", "trees = [\"palm\"]")),
        Some(ConfigError::Invalid(_))
    ));
    assert!(matches!(
        err(&src.replace("engine = \"climate\"", "engine = \"classic\"")),
        Some(ConfigError::Invalid(_))
    ));
}

/// T1-27 part 2: a mod that extends `worldgen:overworld` adds a biome and a
/// tree kind to `overworld_plus` without copying its file; generation stays
/// deterministic; a biome id used twice is refused with both mods named.
#[test]
fn a_mod_adds_a_biome_and_a_tree_kind_to_the_climate_generator() {
    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).expect("mkdir");
        for e in std::fs::read_dir(from).expect("read_dir").flatten() {
            let (p, t) = (e.path(), to.join(e.file_name()));
            if p.is_dir() {
                copy_dir(&p, &t);
            } else {
                std::fs::copy(&p, &t).expect("copy");
            }
        }
    }
    let root = std::env::temp_dir().join(format!("worldgen-merge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&world::modset::source_tree().0, &root);
    let add_mod = |id: &str, biome: &str| {
        let dir = root.join(id);
        std::fs::create_dir_all(dir.join("data/worldgen")).expect("mkdir");
        std::fs::write(
            dir.join("mod.toml"),
            format!(
                "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\nextends = [\"worldgen:overworld\"]\n\n\
                 [dependencies]\noverworld_plus = \"^0.1\"\n"
            ),
        )
        .expect("write");
        std::fs::write(
            dir.join("data/worldgen/overworld.toml"),
            format!(
                "[[biomes]]\nid = \"{biome}\"\nclimate = {{ humidity = [0.85, 1.0], temperature = [0.5, 1.0] }}\n\
                 top = \"core:dirt\"\nfiller = \"core:dirt\"\nfiller_depth = 2\ntrees_per_column = 2.0\n\
                 trees = [\"{id}_tree\"]\n\n\
                 [[tree_kinds]]\nid = \"{id}_tree\"\nlog = \"core:oak_log\"\nleaves = \"overworld_plus:birch_leaves\"\n\
                 min_trunk = 7\nmax_trunk = 9\n"
            ),
        )
        .expect("write");
    };
    add_mod("swamp_test", "test_swamp");
    let mods = world::ModSet::resolve(
        "merge_test",
        &["core", "movement", "overworld_plus", "swamp_test"],
        &root,
    )
    .expect("build");
    let reg = mods
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry");
    let slot = world::modset::worldgen_slot("overworld");
    let src = mods
        .read_slot(&slot, "worldgen/overworld.toml")
        .expect("merged");
    let config = WorldgenConfig::from_toml(&src, &reg).expect("valid merged config");
    let ids: Vec<&str> = config.biomes.iter().map(|b| b.id.as_str()).collect();
    let at = |id: &str| ids.iter().position(|b| *b == id).expect(id);
    assert_eq!(
        ids.last(),
        Some(&"plains"),
        "the catch-all stays last: {ids:?}"
    );
    assert_eq!(at("test_swamp"), at("plains") - 1, "{ids:?}");
    assert_eq!(
        config.tree_kinds.len(),
        4,
        "default, birch, spruce and the new one"
    );
    // Deterministic with the merged lists.
    let pipeline = Pipeline::overworld();
    let a = GenContext::new(5, config.clone(), WorldBounds::default());
    let b = GenContext::new(5, config, WorldBounds::default());
    for x in -2..2 {
        for z in -2..2 {
            let p = ColumnPos {
                x: x * 40,
                z: z * 40,
            };
            assert_eq!(
                pipeline.generate(&a, p).hash(),
                pipeline.generate(&b, p).hash()
            );
        }
    }
    // Without the extending mod the build reads the provider's lists only.
    let plain = world::ModSet::resolve("plain", &["core", "movement", "overworld_plus"], &root)
        .expect("build");
    let src = plain
        .read_slot(&slot, "worldgen/overworld.toml")
        .expect("read");
    let config = WorldgenConfig::from_toml(&src, &reg).expect("valid");
    assert!(config.biomes.iter().all(|b| b.id != "test_swamp"));
    // A second mod reusing the biome id is refused, naming both mods.
    add_mod("swamp_copy", "test_swamp");
    let both = world::ModSet::resolve(
        "dup",
        &[
            "core",
            "movement",
            "overworld_plus",
            "swamp_test",
            "swamp_copy",
        ],
        &root,
    )
    .expect("build");
    let e = both
        .read_slot(&slot, "worldgen/overworld.toml")
        .expect_err("duplicate biome")
        .to_string();
    assert!(e.contains("swamp_test") && e.contains("swamp_copy"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

/// T1-17 part 2: rivers cut water channels into land and the `river` biome
/// lines them; spaghetti tunnels add caves; frayed borders change some
/// border columns and nothing far from a border.
#[test]
fn rivers_tunnels_and_frayed_borders() {
    let reg = registry();
    let ctx = context(&reg, 2026);
    let sea = ctx.config.sea_level;
    let river_biome = ctx
        .config
        .biomes
        .iter()
        .position(|b| b.id == "river")
        .expect("river biome") as u8;
    let (mut channels, mut lined) = (0, 0);
    for gz in -100..100 {
        for gx in -100..100 {
            let (x, z) = (gx * 24, gz * 24);
            let (h, k) = ctx.climate(x, z);
            if k.river >= 0.5 && k.continentalness > 0.0 {
                assert!(h < sea, "a river channel at {x},{z} is dry: height {h}");
                channels += 1;
                lined += usize::from(ctx.surface(x, z).biome == river_biome);
            }
        }
    }
    assert!(channels > 20, "only {channels} river channel samples");
    assert_eq!(lined, channels, "every channel is the river biome");

    // Tunnels: the same columns with and without spaghetti.
    let air_under = |src: &str| {
        let cfg = WorldgenConfig::from_toml(src, &reg).expect("config");
        assert!(cfg.caves.spaghetti.is_some() == src.contains("spaghetti ="));
        let c = GenContext::new(7, cfg, WorldBounds::default());
        let p = Pipeline::overworld();
        let mut air = 0;
        for x in 0..4 {
            for z in 0..4 {
                let col = p.generate(&c, ColumnPos { x: x * 3, z: z * 3 });
                for y in -60..30 {
                    for (bx, bz) in [(3, 3), (8, 8), (12, 4)] {
                        air += usize::from(col.get(bx, y, bz) == BlockStateId::AIR);
                    }
                }
            }
        }
        air
    };
    let src = source();
    let without: String = src
        .lines()
        .filter(|l| !l.starts_with("spaghetti ="))
        .collect::<Vec<_>>()
        .join("\n");
    let (with, plain) = (air_under(&src), air_under(&without));
    assert!(
        with > plain,
        "tunnels add caves: {with} vs {plain} air blocks"
    );

    // Frayed borders: with `blend = 0` the biome map has clean contours.
    let sharp_src = src.replace("blend = 3", "blend = 0");
    assert_ne!(sharp_src, src);
    let sharp = GenContext::new(
        2026,
        WorldgenConfig::from_toml(&sharp_src, &reg).expect("config"),
        WorldBounds::default(),
    );
    let (mut differ, mut far_differ) = (0, 0);
    for z in 0..400 {
        for x in 0..400 {
            let (a, b) = (ctx.surface(x, z), sharp.surface(x, z));
            assert_eq!(a.height, b.height, "blending never moves the ground");
            if a.biome != b.biome {
                differ += 1;
                // A frayed column has the other biome within a few blocks.
                let near = (-12..=12).any(|d| {
                    sharp.surface(x + d, z).biome == a.biome
                        || sharp.surface(x, z + d).biome == a.biome
                });
                far_differ += usize::from(!near);
            }
        }
    }
    assert!(differ > 0, "borders fray");
    assert_eq!(far_differ, 0, "fraying stays near borders");
}

/// T1-28: `GenContext::top` is the topmost block the full pipeline places
/// where no tree, cave or ore reaches the surface.
#[test]
fn the_top_block_matches_the_generated_column() {
    let reg = registry();
    let ctx = context(&reg, 2026);
    let pipeline = Pipeline::overworld();
    let (mut checked, mut matched) = (0, 0);
    for c in 0..6 {
        let pos = ColumnPos {
            x: c * 37 - 90,
            z: c * 23 - 40,
        };
        let col = pipeline.generate(&ctx, pos);
        for z in (0..16).step_by(3) {
            for x in (0..16).step_by(3) {
                let (wx, wz) = (pos.x * 16 + x as i32, pos.z * 16 + z as i32);
                let mut y = 319;
                while y > -64 && col.get(x, y, z) == BlockStateId::AIR {
                    y -= 1;
                }
                let (ty, tb) = ctx.top(wx, wz);
                checked += 1;
                // Trees stand on top of the surface; elsewhere it matches.
                matched += usize::from(ty == y && tb == col.get(x, y, z));
                assert!(ty <= y, "top {ty} above the generated {y} at {wx},{wz}");
            }
        }
    }
    assert!(matched * 10 >= checked * 9, "{matched} of {checked} match");
}

/// T1-46: a finished column keeps the biome of every block column, as the
/// cheap surface pass picks it.
#[test]
fn generated_columns_keep_their_biome_index() {
    let reg = registry();
    let ctx = context(&reg, 2026);
    let pipeline = Pipeline::overworld();
    let mut seen = HashSet::new();
    for (cx, cz) in [(0, 0), (40, -7), (-90, 130), (300, 300)] {
        let pos = ColumnPos { x: cx, z: cz };
        let column = pipeline
            .generate(&ctx, pos)
            .into_column(&reg)
            .expect("column");
        for z in 0..16 {
            for x in 0..16 {
                let s = ctx.surface(cx * 16 + x as i32, cz * 16 + z as i32);
                assert_eq!(column.biome(x, z), s.biome, "({cx}, {cz}) local ({x}, {z})");
                seen.insert(s.biome);
            }
        }
    }
    assert!(!seen.is_empty());
}

/// T1-46: biome tints come from the data; a biome without them takes the
/// defaults, and a malformed color is refused.
#[test]
fn biome_tints_are_read_and_checked() {
    let reg = registry();
    let cfg = context(&reg, 1).config;
    let swamp = cfg.biomes.iter().find(|b| b.id == "swamp").expect("swamp");
    let desert = cfg
        .biomes
        .iter()
        .find(|b| b.id == "desert")
        .expect("desert");
    assert_ne!(swamp.grass_tint, desert.grass_tint);
    let src = source();
    let stripped: String = src
        .lines()
        .filter(|l| !l.starts_with("grass_tint") && !l.starts_with("foliage_tint"))
        .collect::<Vec<_>>()
        .join("\n");
    let plain = WorldgenConfig::from_toml(&stripped, &reg).expect("valid without tints");
    assert!(plain.biomes.iter().all(|b| {
        b.grass_tint == worldgen::DEFAULT_GRASS_TINT
            && b.foliage_tint == worldgen::DEFAULT_FOLIAGE_TINT
    }));
    for bad in ["91bd59", "#91bd5", "#91bd5g", "#ééé"] {
        let mut first = true;
        let broken: String = src
            .lines()
            .map(|l| {
                if first && l.starts_with("grass_tint") {
                    first = false;
                    format!("grass_tint = {bad:?}")
                } else {
                    l.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let err = WorldgenConfig::from_toml(&broken, &reg).expect_err("refused");
        assert!(err.to_string().contains("grass_tint"), "{bad}: {err}");
    }
}

/// T1-70: the `climate` engine gives the same world on every platform: a
/// golden hash over the blocks of a few columns (river valleys among them)
/// and the bits of their climate samples.
#[test]
fn climate_columns_match_the_golden_hash() {
    let reg = registry();
    let ctx = context(&reg, 2026);
    let pipeline = Pipeline::overworld();
    // The first columns along a diagonal with a river, and two without one.
    let river = |p: &ColumnPos| ctx.climate(p.x * 16 + 8, p.z * 16 + 8).1.river > 0.0;
    let mut positions: Vec<ColumnPos> = (0..4000)
        .map(|i| ColumnPos { x: i, z: i / 3 })
        .filter(river)
        .take(4)
        .collect();
    assert_eq!(positions.len(), 4, "river columns found");
    positions.extend([ColumnPos { x: -7, z: 3 }, ColumnPos { x: 250, z: -90 }]);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |v: u64| {
        for byte in v.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for p in positions {
        add(pipeline.generate(&ctx, p).hash());
        for i in 0..256 {
            let (height, k) = ctx.climate(p.x * 16 + i % 16, p.z * 16 + i / 16);
            add(height as u64);
            for v in [
                k.continentalness,
                k.erosion,
                k.ridges,
                k.temperature,
                k.humidity,
                k.river,
            ] {
                add(v.to_bits());
            }
        }
    }
    assert_eq!(hash, 0x390f_ae6c_c16c_8ec5, "got {hash:#018x}");
}
