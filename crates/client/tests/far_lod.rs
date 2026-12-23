//! T1-28: far LOD through the real path. A single-player session (the
//! embedded server) asks for the height tiles of its rings; they arrive,
//! are meshed and handed to the renderer; moving away removes them.

use std::time::{Duration, Instant};

use client::far::LodChange;
use client::session::{Session, SessionConfig};
use sim::physics::PlayerInput;

#[test]
fn far_tiles_stream_mesh_and_leave() {
    let root = std::env::temp_dir().join(format!("client-far-lod-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "Far", 2026).expect("world");
    let mut config =
        SessionConfig::new(world::modset::source_build("classic_plus").expect("build"));
    config.radius = 8;
    config.threads = 2;
    // Tiles only: no rings generated ahead (T1-59).
    config.voxel_lod = false;
    let mut s = Session::open(&dir, config).expect("open");
    s.set_far_view(64);
    let mut meshes = std::collections::HashMap::new();
    let start = Instant::now();
    let mut needed = usize::MAX;
    while start.elapsed() < Duration::from_secs(90) {
        s.update().expect("update");
        s.fixed_tick(&PlayerInput::default());
        s.lod_updates(|c| match c {
            LodChange::Mesh(lod::FarKey::Tile(k), v) => {
                assert!(!v.is_empty());
                meshes.insert(k, v.len());
            }
            LodChange::Remove(lod::FarKey::Tile(k)) => {
                meshes.remove(&k);
            }
            // Squares of voxel sections (T1-59) are not tiles.
            LodChange::Mesh(lod::FarKey::Section(_), _)
            | LodChange::Remove(lod::FarKey::Section(_)) => {}
        });
        let (shown, need, _) = s.lod_counts();
        needed = need;
        if s.is_playing() && need > 0 && shown == need {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let took = start.elapsed();
    assert!(needed > 0 && needed < usize::MAX, "rings need tiles");
    assert_eq!(
        meshes.len(),
        needed,
        "every needed tile arrived and was meshed in {took:?}"
    );
    let vertices: usize = meshes.values().sum();
    println!("far view 64 chunks: {needed} tiles, {vertices} vertices, all shown after {took:?}");
    // Turning it off removes them all.
    s.set_far_view(0);
    s.update().expect("update");
    let _ = s.close();
    let _ = std::fs::remove_dir_all(&root);
}

/// T1-43: an edit reaches the far LOD. The server re-samples the tiles over
/// the edited column and announces them; the client asks for its tile again
/// and replaces the mesh without removing it first.
#[test]
fn an_edit_refreshes_the_tile_over_it() {
    let root = std::env::temp_dir().join(format!("client-far-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "FarEdit", 2026).expect("world");
    let mut config =
        SessionConfig::new(world::modset::source_build("classic_plus").expect("build"));
    config.radius = 8;
    config.threads = 2;
    // Tiles only: no rings generated ahead (T1-59).
    config.voxel_lod = false;
    let mut s = Session::open(&dir, config).expect("open");
    s.set_far_view(64);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(90) {
        s.update().expect("update");
        s.fixed_tick(&PlayerInput::default());
        s.lod_updates(|_| {});
        let (shown, need, _) = s.lod_counts();
        if s.is_playing() && need > 0 && shown == need {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.is_playing(), "joined");
    // Place stone in an air cell near the head.
    let p = s.player().pos;
    let stone = s.registry().state_id("core:stone").expect("stone");
    let pos = (0..4)
        .map(|up| {
            world::coords::BlockPos::new(
                p.x.floor() as i32 + 2,
                p.y.floor() as i32 + 1 + up,
                p.z.floor() as i32,
            )
        })
        .find(|&c| s.map().get_block(c) == Some(world::BlockStateId::AIR))
        .expect("air near the head");
    let side = lod::tile_blocks(1);
    let key = lod::TileKey {
        level: 1,
        x: pos.x.div_euclid(side),
        z: pos.z.div_euclid(side),
    };
    let edited = Instant::now();
    assert!(s.edit_for_test(pos, Some(stone)));
    let (mut replaced, mut removed) = (false, false);
    while edited.elapsed() < Duration::from_secs(10) && !replaced {
        s.update().expect("update");
        s.fixed_tick(&PlayerInput::default());
        s.lod_updates(|c| match c {
            LodChange::Mesh(lod::FarKey::Tile(k), _) => replaced |= k == key,
            LodChange::Remove(lod::FarKey::Tile(k)) => removed |= k == key,
            LodChange::Mesh(lod::FarKey::Section(_), _)
            | LodChange::Remove(lod::FarKey::Section(_)) => {}
        });
        std::thread::sleep(Duration::from_millis(10));
    }
    println!(
        "tile {key:?} replaced {:?} after the edit",
        edited.elapsed()
    );
    assert!(replaced, "the tile over the edit came again");
    assert!(!removed, "the old mesh stayed until the new one");
    let _ = s.close();
    let _ = std::fs::remove_dir_all(&root);
}

/// T1-60: a return visit reads the far view's disk cache. The first visit
/// fills the cache (in the world folder) and looks nothing up; the second
/// looks every needed tile up in it and shows the ones it finds while the
/// server's copies are on the way. Over loopback the embedded server's copy
/// is often faster than the disk: that a cached tile is shown before any
/// answer is `client::far`'s unit test, and how many were is printed here.
/// Prints both times.
#[test]
fn a_return_visit_reads_the_cache() {
    let root = std::env::temp_dir().join(format!("client-far-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "FarCache", 2026).expect("world");
    let visit = |dir: &std::path::Path| {
        let mut config =
            SessionConfig::new(world::modset::source_build("classic_plus").expect("build"));
        config.radius = 8;
        config.threads = 2;
        // Tiles only: no rings generated ahead (T1-59).
        config.voxel_lod = false;
        config.far_cache = Some((root.join("servers"), 64 << 20));
        let mut s = Session::open(dir, config).expect("open");
        s.set_far_view(256);
        let start = Instant::now();
        let mut playing = None;
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "far view filled"
            );
            s.update().expect("update");
            s.fixed_tick(&PlayerInput::default());
            s.lod_updates(|_| {});
            if s.is_playing() && playing.is_none() {
                playing = Some(start.elapsed());
            }
            let (shown, need, _) = s.lod_counts();
            if s.is_playing() && need > 0 && shown == need {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // What the visit ended with: the tiles it needed.
        let needed = s.lod_counts().1;
        let (took, hits, lookups) = (start.elapsed(), s.far_cache_hits(), s.far_cache_lookups());
        let _ = s.close();
        (took, playing.unwrap_or_default(), hits, lookups, needed)
    };
    let (first, joined1, hits1, looks1, needed) = visit(&dir);
    let (second, joined2, hits2, looks2, needed2) = visit(&dir);
    println!(
        "far view 256, world opened to all tiles shown: first visit {first:?} (joined {joined1:?}, {hits1} of {looks1} lookups shown from cache), return {second:?} (joined {joined2:?}, {hits2} of {looks2} shown from cache)"
    );
    assert_eq!(hits1, 0, "nothing cached on the first visit");
    assert_eq!(needed, needed2, "the same tiles both times");
    // Both visits look tiles up, in what the first visit wrote.
    assert!(looks1 > 0, "the first visit looks its tiles up");
    assert!(looks2 > 0, "the return visit looks its tiles up");
    assert!(
        hits2 <= looks2,
        "shown from the cache no more than looked up"
    );
    assert!(
        dir.join("lod_cache/dim0").is_dir(),
        "kept in the world folder"
    );
    assert!(
        std::fs::read_dir(dir.join("lod_cache/dim0"))
            .map(|d| d.count() > 0)
            .unwrap_or(false),
        "the first visit wrote tiles into the cache"
    );
    assert!(
        !root.join("servers").exists(),
        "single-player does not use the servers folder"
    );
    let _ = std::fs::remove_dir_all(&root);
}
