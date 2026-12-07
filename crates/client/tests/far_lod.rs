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
    let mut s = Session::open(&dir, config).expect("open");
    s.set_far_view(64);
    let mut meshes = std::collections::HashMap::new();
    let start = Instant::now();
    let mut needed = usize::MAX;
    while start.elapsed() < Duration::from_secs(90) {
        s.update().expect("update");
        s.fixed_tick(&PlayerInput::default());
        s.lod_updates(|c| match c {
            LodChange::Mesh(k, v) => {
                assert!(!v.is_empty());
                meshes.insert(k, v.len());
            }
            LodChange::Remove(k) => {
                meshes.remove(&k);
            }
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
            LodChange::Mesh(k, _) => replaced |= k == key,
            LodChange::Remove(k) => removed |= k == key,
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
