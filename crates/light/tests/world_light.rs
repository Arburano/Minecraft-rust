//! T1-09: world-level lighting equals a fresh initial lighting of the final
//! world, through initial shortcuts, queued edits and sky changes.

use std::sync::Arc;

use light::{
    LightUpdates, WorldLight, WorldLightError, light_column, props_from_registry,
    snapshot_from_world,
};
use world::coords::{BlockPos, SectionPos};
use world::{BlockStateId, ColumnPos, Registry, WorldBounds, WorldMap};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

const BOUNDS: WorldBounds = WorldBounds {
    min_section_y: 0,
    section_count: 8,
};

fn data() -> world::ModSet {
    world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build")
}

fn registry() -> Arc<Registry> {
    let mods = data();
    let b = mods.registry_builder().expect("blocks");
    Arc::new(b.build().expect("registry"))
}

/// Generated columns in `-r..=r` around the origin.
fn world(reg: &Arc<Registry>, r: i32, seed: u64) -> WorldMap {
    world_in(reg, r, seed, BOUNDS)
}

fn world_in(reg: &Arc<Registry>, r: i32, seed: u64, bounds: WorldBounds) -> WorldMap {
    let src = data().read("worldgen/overworld.toml").expect("config");
    let ctx = GenContext::new(
        seed,
        WorldgenConfig::from_toml(&src, reg).expect("config"),
        bounds,
    );
    let p = Pipeline::overworld();
    let mut map = WorldMap::new(Arc::clone(reg), bounds);
    for x in -r..=r {
        for z in -r..=r {
            let col = p
                .generate(&ctx, ColumnPos { x, z })
                .into_column(reg)
                .expect("bounds");
            map.insert_column(col).expect("bounds");
        }
    }
    map
}

fn light_area(map: &WorldMap, r: i32, reg: &Registry) -> WorldLight {
    let props = props_from_registry(reg);
    let mut light = WorldLight::new();
    for x in -r..=r {
        for z in -r..=r {
            light_column(map, &mut light, ColumnPos { x, z }, &props).expect("neighbors loaded");
        }
    }
    light
}

#[test]
fn shortcuts_match_full_relight() {
    let totals = shortcuts_match_full_relight_in(BOUNDS, 5);
    assert!(
        totals[1] > 0 && totals[3] > 0,
        "both shortcut and BFS paths used: {totals:?}"
    );
}

/// The full default height (T1-31): deep sections under covered columns
/// take the buried shortcut, and it must equal the BFS too.
#[test]
fn buried_shortcut_matches_full_relight_at_full_height() {
    for seed in [5, 7] {
        let totals = shortcuts_match_full_relight_in(WorldBounds::default(), seed);
        assert!(totals[2] > 0, "buried shortcut used: {totals:?}");
    }
}

/// Lights the 5×5 middle and checks each section against a snapshot BFS;
/// returns opaque / open sky / buried / computed counts.
fn shortcuts_match_full_relight_in(bounds: WorldBounds, seed: u64) -> [u32; 4] {
    let reg = registry();
    let map = world_in(&reg, 3, seed, bounds);
    let props = props_from_registry(&reg);
    let mut light = WorldLight::new();
    let mut totals = [0; 4];
    for x in -2..=2 {
        for z in -2..=2 {
            let s = light_column(&map, &mut light, ColumnPos { x, z }, &props).expect("lit");
            totals[0] += s.opaque;
            totals[1] += s.open_sky;
            totals[2] += s.buried;
            totals[3] += s.computed;
            for i in 0..bounds.section_count as i32 {
                let sp = SectionPos {
                    x,
                    y: bounds.min_section_y + i,
                    z,
                };
                let mut snap =
                    snapshot_from_world(&map, &light, sp, &props, false).expect("snapshot");
                snap.full_relight();
                assert_eq!(light.get(sp), Some(&snap.section_light(1, 1, 1)), "{sp:?}");
            }
        }
    }
    totals
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// T1-69: relighting an edit needs only the 3×3 columns around it lit, also
/// on the first pass of a queue (the client may not have lit further yet).
#[test]
fn edits_need_only_the_neighbor_columns_lit() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let torch = reg.state_id("core:torch").expect("torch");
    let mut map = world(&reg, 2, 1);
    // Cells at the corners and the middle of column (0, 0).
    for (x, z) in [(0, 0), (15, 15), (8, 8)] {
        let mut light = light_area(&map, 1, &reg);
        let h = map.height(x, z).expect("loaded");
        for (pos, id) in [
            (BlockPos::new(x, h - 1, z), BlockStateId::AIR),
            (BlockPos::new(x, h + 2, z), torch),
        ] {
            let old = map.get_block(pos).expect("loaded");
            map.set_block(pos, id).expect("valid");
            let mut updates = LightUpdates::new();
            updates.record(pos, props(old));
            while !updates.is_empty() {
                updates
                    .process(&map, &mut light, &props, 1)
                    .expect("relit with 3x3 columns lit");
            }
        }
        let fresh = light_area(&map, 1, &reg);
        for sy in 0..8 {
            let sp = SectionPos { x: 0, y: sy, z: 0 };
            assert_eq!(light.get(sp), fresh.get(sp), "({x}, {z}), section {sp:?}");
        }
    }
}

#[test]
fn queued_edits_equal_fresh_lighting() {
    let reg = registry();
    let props = props_from_registry(&reg);
    for seed in [1u64, 2, 3] {
        let mut map = world(&reg, 4, seed);
        let mut light = light_area(&map, 3, &reg);
        let id = |n: &str| reg.state_id(n).expect(n);
        let kinds = [
            BlockStateId::AIR,
            id("core:stone"),
            id("core:torch"),
            id("core:glowstone"),
            id("core:glass"),
            id("core:water"),
        ];
        let mut rng = Rng(seed * 0x9e37_79b9 + 1);
        let mut updates = LightUpdates::new();
        let mut processed = 0;
        for step in 0..60 {
            // Edits in the inner 3x3 columns, biased to the surface and caves.
            let (x, z) = (rng.below(48) as i32 - 16, rng.below(48) as i32 - 16);
            let h = map.height(x, z).expect("loaded");
            let y = (h - 8 + rng.below(16) as i32).clamp(0, 127);
            let pos = BlockPos::new(x, y, z);
            let new = kinds[rng.below(kinds.len() as u64) as usize];
            let old = map.get_block(pos).expect("loaded");
            map.set_block(pos, new).expect("valid");
            updates.record(pos, props(old));
            if step % 3 == 0 {
                processed += updates
                    .process(&map, &mut light, &props, 1)
                    .expect("lit around");
            }
        }
        while !updates.is_empty() {
            processed += updates
                .process(&map, &mut light, &props, 1)
                .expect("lit around");
        }
        assert!(processed > 10);
        let fresh = light_area(&map, 2, &reg);
        for x in -2..=2 {
            for z in -2..=2 {
                for sy in 0..8 {
                    let sp = SectionPos { x, y: sy, z };
                    assert_eq!(light.get(sp), fresh.get(sp), "seed {seed}, section {sp:?}");
                }
            }
        }
    }
}

/// Sky-changing edits at every depth relative to section borders: shafts of
/// random depth are dug from the surface, roofed and opened at random heights
/// (often a section's top or bottom rows), in random batch sizes. T1-16 skips
/// the downward recompute when a change stays inside the snapshot, so this
/// checks the boundary of that rule.
#[test]
fn sky_edits_at_section_borders_equal_fresh_lighting() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let stone = reg.state_id("core:stone").expect("stone");
    let glass = reg.state_id("core:glass").expect("glass");
    let water = reg.state_id("core:water").expect("water");
    for seed in [4u64, 5, 6, 7, 8] {
        let mut map = world(&reg, 4, seed);
        let mut light = light_area(&map, 3, &reg);
        let mut rng = Rng(seed * 0x51_7cc1 + 7);
        let mut updates = LightUpdates::new();
        let edit = |map: &mut WorldMap, updates: &mut LightUpdates, pos: BlockPos, id| {
            if !(0..128).contains(&pos.y) {
                return;
            }
            let old = map.get_block(pos).expect("loaded");
            map.set_block(pos, id).expect("valid");
            updates.record(pos, props(old));
        };
        for _ in 0..12 {
            let (x, z) = (rng.below(24) as i32 - 12, rng.below(40) as i32 - 12);
            let top = map.height(x, z).expect("loaded");
            let depth = 1 + rng.below(48) as i32;
            let bottom = (top - depth).max(4);
            for y in bottom..top {
                edit(
                    &mut map,
                    &mut updates,
                    BlockPos::new(x, y, z),
                    BlockStateId::AIR,
                );
            }
            // A room under the shaft, so changed sky light has somewhere to
            // spread below the snapshot.
            let (rw, rh) = (1 + rng.below(4) as i32, 1 + rng.below(5) as i32);
            for y in (bottom - rh).max(1)..bottom {
                for dz in -rw..=rw {
                    for dx in -rw..=rw {
                        edit(
                            &mut map,
                            &mut updates,
                            BlockPos::new(x + dx, y, z + dz),
                            BlockStateId::AIR,
                        );
                    }
                }
            }
            // A roof at a section border row (or anywhere), then maybe open it.
            let border = [0, 1, 14, 15][rng.below(4) as usize];
            // A tunnel stepping down from the room's corner: a path for light
            // below the room's floor, away from the sky column.
            let floor = (bottom - rh).max(1);
            for k in 0..16 {
                let p = BlockPos::new(x + rw + 1 + k, floor - k, z);
                if p.y >= 1 {
                    edit(&mut map, &mut updates, p, BlockStateId::AIR);
                    edit(
                        &mut map,
                        &mut updates,
                        BlockPos::new(p.x, p.y + 1, p.z),
                        BlockStateId::AIR,
                    );
                }
            }
            let section = bottom.div_euclid(16) + rng.below(3) as i32;
            let roof_y = if rng.below(3) == 0 {
                top + rng.below(6) as i32
            } else {
                section * 16 + border
            };
            let roof = [stone, glass, water][rng.below(3) as usize];
            edit(&mut map, &mut updates, BlockPos::new(x, roof_y, z), roof);
            if rng.below(2) == 0 {
                edit(
                    &mut map,
                    &mut updates,
                    BlockPos::new(x, roof_y, z),
                    BlockStateId::AIR,
                );
            }
            if rng.below(2) == 0 {
                let batch = 1 + rng.below(3) as usize;
                updates
                    .process(&map, &mut light, &props, batch)
                    .expect("lit");
            }
        }
        while !updates.is_empty() {
            updates.process(&map, &mut light, &props, 1).expect("lit");
        }
        let fresh = light_area(&map, 2, &reg);
        for x in -2..=2 {
            for z in -2..=2 {
                for sy in 0..8 {
                    let sp = SectionPos { x, y: sy, z };
                    assert_eq!(light.get(sp), fresh.get(sp), "seed {seed}, section {sp:?}");
                }
            }
        }
    }
}

/// The exact cases the T1-16 shortcut must not skip: a roof placed on (or
/// removed from) the bottom row of section 4 (y 64) changes a shaft's sky run
/// that ends 1, 5 or 12 cells above the snapshot's bottom (snapshot y
/// 48..95), and a hole next to the shaft carries that light below the
/// snapshot (down to y 30). The light under y 48 must change too. At 12
/// cells this is the deepest run whose change still reaches the border
/// (15 − 12 − 1 down − 1 sideways = 1); the rule recomputes below 15.
#[test]
fn roof_over_a_shallow_run_darkens_below_the_snapshot() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let stone = reg.state_id("core:stone").expect("stone");
    for (floor, roof_open_first) in [
        (49, false),
        (53, false),
        (53, true),
        (60, false),
        (60, true),
    ] {
        let mut map = world(&reg, 3, 12);
        let (x, z) = (8, 8);
        let air = BlockStateId::AIR;
        for y in floor..128 {
            map.set_block(BlockPos::new(x, y, z), air).expect("valid");
        }
        map.set_block(BlockPos::new(x, floor - 1, z), stone)
            .expect("valid");
        for y in floor..floor + 2 {
            for dx in -2..=2 {
                for dz in -2..=2 {
                    if (dx, dz) != (0, 0) {
                        map.set_block(BlockPos::new(x + dx, y, z + dz), air)
                            .expect("valid");
                    }
                }
            }
        }
        for y in 30..floor {
            map.set_block(BlockPos::new(x + 1, y, z), air)
                .expect("valid");
        }
        let roof = BlockPos::new(x, 64, z);
        if roof_open_first {
            map.set_block(roof, stone).expect("valid");
        }
        let mut light = light_area(&map, 2, &reg);
        let mut updates = LightUpdates::new();
        let (old, new) = if roof_open_first {
            (stone, air)
        } else {
            (air, stone)
        };
        map.set_block(roof, new).expect("valid");
        updates.record(roof, props(old));
        while !updates.is_empty() {
            updates.process(&map, &mut light, &props, 1).expect("lit");
        }
        let fresh = light_area(&map, 1, &reg);
        for sy in 0..8 {
            let sp = SectionPos { x: 0, y: sy, z: 0 };
            assert_eq!(
                light.get(sp),
                fresh.get(sp),
                "floor {floor}, roof open first {roof_open_first}: {sp:?}"
            );
        }
    }
}

#[test]
fn breaking_a_cave_roof_relights_far_below() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let mut map = world(&reg, 3, 9);
    // Carve a shaft from y 100 down to y 8 at (5, 5), sealed at the top.
    let stone = reg.state_id("core:stone").expect("stone");
    for y in 8..120 {
        map.set_block(BlockPos::new(5, y, 5), BlockStateId::AIR)
            .expect("valid");
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            map.set_block(BlockPos::new(5 + dx, y, 5 + dz), stone)
                .expect("valid");
        }
    }
    map.set_block(BlockPos::new(5, 120, 5), stone)
        .expect("valid");
    let mut light = light_area(&map, 2, &reg);
    assert_eq!(
        light.at(BlockPos::new(5, 10, 5)).map(|l| l.1),
        Some(0),
        "sealed shaft is dark"
    );
    let mut updates = LightUpdates::new();
    map.set_block(BlockPos::new(5, 120, 5), BlockStateId::AIR)
        .expect("valid");
    updates.record(BlockPos::new(5, 120, 5), props(stone));
    while !updates.is_empty() {
        updates.process(&map, &mut light, &props, 1).expect("lit");
    }
    assert_eq!(
        light.at(BlockPos::new(5, 10, 5)).map(|l| l.1),
        Some(15),
        "sky reaches 110 blocks down"
    );
    let fresh = light_area(&map, 1, &reg);
    for sy in 0..8 {
        let sp = SectionPos { x: 0, y: sy, z: 0 };
        assert_eq!(light.get(sp), fresh.get(sp), "{sp:?}");
    }
}

#[test]
fn storage_blob_round_trips_and_unlit_neighbors_are_errors() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let map = world(&reg, 2, 4);
    let light = light_area(&map, 1, &reg);
    let blob = light.encode_column(ColumnPos::default(), BOUNDS);
    let mut back = WorldLight::new();
    back.decode_column(ColumnPos::default(), BOUNDS, &blob)
        .expect("decodes");
    for sy in 0..8 {
        let sp = SectionPos { x: 0, y: sy, z: 0 };
        assert_eq!(back.get(sp), light.get(sp));
    }
    assert!(
        back.decode_column(ColumnPos::default(), BOUNDS, &blob[..blob.len() - 1])
            .is_err()
    );
    // The border of a snapshot centered at column 1 needs column 2's light (unlit).
    let err = snapshot_from_world(&map, &light, SectionPos { x: 1, y: 3, z: 0 }, &props, true);
    assert!(matches!(err, Err(WorldLightError::NotLit(_))));
}

/// T1-26: removing a column by its sections' keys leaves exactly what the
/// reference (a scan of every lit section) leaves.
#[test]
fn removing_a_column_by_key_matches_the_reference_scan() {
    use light::{Nibbles, SectionLight};
    let fill = || {
        let mut w = WorldLight::new();
        for x in -5..=5 {
            for z in -5..=5 {
                // Some sections unlit, as above the terrain.
                for i in 0..BOUNDS.section_count as i32 {
                    if (x + z + i).rem_euclid(5) == 0 {
                        continue;
                    }
                    let level = ((x * 7 + z * 3 + i).rem_euclid(16)) as u8;
                    w.insert(
                        SectionPos { x, y: i, z },
                        SectionLight {
                            block: Nibbles::Single(level),
                            sky: Nibbles::Single(15 - level),
                        },
                    );
                }
            }
        }
        w
    };
    let (mut by_key, mut reference) = (fill(), fill());
    let gone = [
        ColumnPos { x: 0, z: 0 },
        ColumnPos { x: -5, z: 3 },
        ColumnPos { x: 5, z: 5 },
        // Not loaded at all.
        ColumnPos { x: 40, z: -40 },
    ];
    for c in gone {
        by_key.remove_column_in(c, BOUNDS);
        reference.remove_column(c);
    }
    assert_eq!(by_key.len(), reference.len());
    assert!(by_key.len() < fill().len());
    for x in -6..=6 {
        for z in -6..=6 {
            for y in -1..=BOUNDS.section_count as i32 {
                let p = SectionPos { x, y, z };
                assert_eq!(by_key.get(p), reference.get(p), "{p:?}");
            }
        }
    }
}

/// T1-34 (ADR-0020): edits relit on the persistent light window equal fresh
/// lighting, and so do the same edits through the snapshot path. The window
/// is warmed first, then edits of every kind (torches, glowstone, stone,
/// glass, water, digging, deep shafts opened and roofed) are relit on it.
#[test]
fn window_edits_equal_fresh_lighting_and_the_snapshot_path() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let id = |n: &str| reg.state_id(n).expect(n);
    let kinds = [
        BlockStateId::AIR,
        id("core:stone"),
        id("core:torch"),
        id("core:glowstone"),
        id("core:glass"),
        id("core:water"),
    ];
    for seed in [11u64, 12, 13] {
        for windowed in [true, false] {
            let mut map = world(&reg, 5, seed);
            let mut light = light_area(&map, 4, &reg);
            let mut updates = if windowed {
                LightUpdates::new()
            } else {
                LightUpdates::without_window()
            };
            // A first edit in column (0, 0) centers the window; then warm it while
            // the edit is still pending (stone over open sky: a decrease the
            // window must see against the light it loads).
            let first = BlockPos::new(8, map.height(8, 8).expect("loaded"), 8);
            let old = map.get_block(first).expect("loaded");
            map.set_block(first, kinds[1]).expect("valid");
            updates.record(first, props(old));
            for _ in 0..20 {
                updates.process(&map, &mut light, &props, 0).expect("lit");
            }
            assert_eq!(updates.window_ready(&light), windowed, "seed {seed}");
            let mut rng = Rng(seed * 0x2545_f491 + 3);
            let edit = |map: &mut WorldMap, updates: &mut LightUpdates, pos: BlockPos, b| {
                if !(1..128).contains(&pos.y) {
                    return;
                }
                let old = map.get_block(pos).expect("loaded");
                map.set_block(pos, b).expect("valid");
                updates.record(pos, props(old));
            };
            for step in 0..80 {
                // Inner 3 × 3 columns of the window: -16..32.
                let (x, z) = (rng.below(48) as i32 - 16, rng.below(48) as i32 - 16);
                let h = map.height(x, z).expect("loaded");
                if step % 10 == 9 {
                    // A shaft from the surface, sometimes roofed again.
                    let depth = 4 + rng.below(60) as i32;
                    for y in (h - depth).max(2)..h {
                        edit(&mut map, &mut updates, BlockPos::new(x, y, z), kinds[0]);
                    }
                    if rng.below(2) == 0 {
                        let roof = kinds[1 + rng.below(5) as usize];
                        edit(&mut map, &mut updates, BlockPos::new(x, h + 2, z), roof);
                    }
                } else {
                    let y = h - 8 + rng.below(16) as i32;
                    let b = kinds[rng.below(kinds.len() as u64) as usize];
                    edit(&mut map, &mut updates, BlockPos::new(x, y, z), b);
                }
                if step % 4 == 0 {
                    updates
                        .process(&map, &mut light, &props, 1 + rng.below(3) as usize)
                        .expect("lit");
                }
            }
            while !updates.is_empty() {
                updates.process(&map, &mut light, &props, 1).expect("lit");
            }
            if windowed {
                assert!(
                    updates.window_ready(&light),
                    "still current after its edits"
                );
                assert!(updates.window_passes() > 20, "{}", updates.window_passes());
            } else {
                assert_eq!(updates.window_passes(), 0);
            }
            let fresh = light_area(&map, 3, &reg);
            for x in -3..=3 {
                for z in -3..=3 {
                    for sy in 0..8 {
                        let sp = SectionPos { x, y: sy, z };
                        assert_eq!(
                            light.get(sp),
                            fresh.get(sp),
                            "seed {seed}, window {windowed}, section {sp:?}"
                        );
                    }
                }
            }
        }
    }
}

/// T1-70: an edit that is pending while the window loads its column (the
/// window holds the old properties), then relit by the snapshot path without
/// changing any light, must not leave the window with the old opacity.
#[test]
fn window_drops_old_opacity_after_a_lightless_snapshot_edit() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let torch = reg.state_id("core:torch").expect("torch");
    let mut map = world(&reg, 5, 11);
    let mut light = light_area(&map, 4, &reg);
    let mut updates = LightUpdates::new();
    // Deep in solid rock: no light before the edit, none after it.
    let cave = BlockPos::new(8, 3, 8);
    let old = map.get_block(cave).expect("loaded");
    assert!(props(old).opacity >= 15);
    map.set_block(cave, BlockStateId::AIR).expect("valid");
    updates.record(cave, props(old));
    // Load columns 0..15 of the window (the edited one is number 12), then
    // relight while it is still not ready: the snapshot path.
    for _ in 0..5 {
        updates.process(&map, &mut light, &props, 0).expect("lit");
    }
    assert!(!updates.window_ready(&light));
    updates.process(&map, &mut light, &props, 1).expect("lit");
    assert_eq!((updates.len(), updates.window_passes()), (0, 0));
    for _ in 0..20 {
        updates.process(&map, &mut light, &props, 0).expect("lit");
    }
    assert!(updates.window_ready(&light));
    // A torch next to the cave: its light must enter it.
    let next = BlockPos::new(9, 3, 8);
    let old = map.get_block(next).expect("loaded");
    map.set_block(next, torch).expect("valid");
    updates.record(next, props(old));
    updates.process(&map, &mut light, &props, 1).expect("lit");
    assert_eq!(updates.window_passes(), 1);
    let fresh = light_area(&map, 3, &reg);
    assert!(
        fresh.at(cave).expect("lit").0 > 0,
        "torch light reaches the cave"
    );
    assert_eq!(light.at(cave), fresh.at(cave));
    let sp = cave.section();
    assert_eq!(light.get(sp), fresh.get(sp));
}

fn assert_equal_light(light: &WorldLight, fresh: &WorldLight, xs: std::ops::RangeInclusive<i32>) {
    for x in xs {
        for z in -1..=1 {
            for y in 0..8 {
                let sp = SectionPos { x, y, z };
                assert_eq!(light.get(sp), fresh.get(sp), "section {sp:?}");
            }
        }
    }
}

/// T1-70: a pass that fails keeps its edits, holds back only the edits near
/// it, and relights them once the missing light is there.
#[test]
fn a_failed_relight_is_retried_and_does_not_block_far_edits() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let torch = reg.state_id("core:torch").expect("torch");
    for windowed in [true, false] {
        let mut map = world(&reg, 5, 1);
        let mut light = light_area(&map, 4, &reg);
        light.remove_column(ColumnPos { x: 1, z: 0 });
        let mut updates = if windowed {
            LightUpdates::new()
        } else {
            LightUpdates::without_window()
        };
        // One next to the unlit column, one three columns away from it.
        for x in [15, -40] {
            let pos = BlockPos::new(x, map.height(x, 8).expect("loaded"), 8);
            let old = map.get_block(pos).expect("loaded");
            map.set_block(pos, torch).expect("valid");
            updates.record(pos, props(old));
        }
        let e = updates
            .process(&map, &mut light, &props, 8)
            .expect_err("a column is unlit");
        assert!(matches!(e, WorldLightError::NotLit(s) if s.x == 1), "{e}");
        assert_eq!(updates.len(), 1, "only the far edit was relit");
        for _ in 0..3 {
            let _ = updates.process(&map, &mut light, &props, 8);
        }
        assert_eq!(updates.len(), 1, "the failed edit is kept");
        light_column(&map, &mut light, ColumnPos { x: 1, z: 0 }, &props).expect("lit");
        updates
            .process(&map, &mut light, &props, 8)
            .expect("retried");
        assert!(updates.is_empty());
        assert_equal_light(&light, &light_area(&map, 4, &reg), -3..=1);
    }
}

/// T1-70: a pass that fails after storing part of its light (the recompute
/// below reads columns two away) ends in the right light when retried.
#[test]
fn a_partly_stored_relight_is_completed_by_the_retry() {
    let reg = registry();
    let props = props_from_registry(&reg);
    let stone = reg.state_id("core:stone").expect("stone");
    let mut map = world(&reg, 5, 1);
    let mut light = light_area(&map, 3, &reg);
    // High above the ground: the direct-sky run changes all the way down.
    let pos = BlockPos::new(8, 100, 8);
    for block in [stone, BlockStateId::AIR] {
        let old = map.get_block(pos).expect("loaded");
        map.set_block(pos, block).expect("valid");
        let mut updates = LightUpdates::without_window();
        updates.record(pos, props(old));
        let far = ColumnPos { x: 2, z: 0 };
        let column = map.remove_column(far).expect("loaded");
        let e = updates
            .process(&map, &mut light, &props, 1)
            .expect_err("a column two away is missing");
        assert_eq!(e, WorldLightError::NotLoaded(far));
        assert_eq!(updates.len(), 1);
        map.insert_column(column).expect("bounds");
        // Any stored light starts the retry.
        light_column(&map, &mut light, ColumnPos { x: -3, z: -3 }, &props).expect("lit");
        updates
            .process(&map, &mut light, &props, 1)
            .expect("retried");
        assert!(updates.is_empty());
        assert_equal_light(&light, &light_area(&map, 3, &reg), -1..=1);
    }
}
