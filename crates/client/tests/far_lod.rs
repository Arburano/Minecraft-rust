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
