//! T1-59: voxel LOD squares through the real path. A single-player session
//! (the embedded server, which generates the rings ahead by default) asks
//! for the sections of the squares around the player; they arrive, are
//! meshed and handed to the renderer as whole squares.

use std::time::{Duration, Instant};

use client::far::LodChange;
use client::session::{Session, SessionConfig};
use sim::physics::PlayerInput;

/// T1-59 (step 5d): a single-player world generates the voxel LOD rings
/// ahead (the embedded server's default) and the squares of the nearest
/// ring around the player are handed over drawn from sections, each as a
/// whole. The voxel far view switched off drops every square at once (the
/// height tiles stay), and switched on again they come back. Prints how
/// long the nearest ring took; the farther rings follow as their columns
/// are generated (not waited for here: minutes on a slow machine).
#[test]
fn squares_from_sections_show_in_a_single_player_world() {
    let root = std::env::temp_dir().join(format!("client-voxel-lod-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "Voxel", 2026).expect("world");
    let mut config =
        SessionConfig::new(world::modset::source_build("classic_plus").expect("build"));
    config.radius = 8;
    config.threads = 2;
    let mut s = Session::open(&dir, config).expect("open");
    s.set_far_view(64);

    let (mut tiles, mut removed, mut vertices) = (0usize, 0usize, 0usize);
    // The squares of the nearest ring (level 1), by where the player
    // stands: their columns are the play area's own and the first ones
    // generated ahead.
    let mut wanted = Vec::new();
    let mut shown: std::collections::HashSet<lod::SquareKey> = std::collections::HashSet::new();
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "{} of {} squares from sections, {} tiles, {:?} (drawn, wanted, keys asked)",
            shown.len(),
            wanted.len(),
            tiles,
            s.voxel_counts()
        );
        s.update().expect("update");
        s.fixed_tick(&PlayerInput::default());
        s.lod_updates(|c| match c {
            LodChange::Mesh(k, v) => match k {
                lod::FarKey::Tile(_) => tiles += 1,
                lod::FarKey::Section(k) => {
                    vertices += v.len();
                    shown.insert(k);
                }
            },
            LodChange::Remove(lod::FarKey::Section(_)) => removed += 1,
            LodChange::Remove(lod::FarKey::Tile(_)) => {}
        });
        if wanted.is_empty() {
            let p = s.player().pos;
            lod::ring_squares(p[0], p[2], 8.0 * 16.0, 64.0 * 16.0, &mut wanted);
            wanted.retain(|k| k.level == 1);
            assert!(!wanted.is_empty(), "a nearest ring of squares");
        }
        if wanted.iter().all(|k| shown.contains(k)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (took, counts) = (start.elapsed(), s.voxel_counts());
    println!(
        "far view 64 chunks around 8 chunks: the nearest ring ({} squares) drawn from sections after {took:?}; then {} squares drawn of all levels, {vertices} vertices in the nearest ring; {:?} (drawn, wanted, keys asked)",
        wanted.len(),
        counts.0,
        counts
    );
    assert!(vertices > 0, "the squares hold something");
    assert!(tiles > 0, "the height tiles are still loaded under them");
    assert_eq!(removed, 0, "nothing to remove while standing still");
    assert_eq!(
        counts.0,
        shown.len(),
        "what the view draws is what it handed over"
    );

    // Off: every square goes at once; the view wants none.
    s.set_voxel_lod(false);
    s.update().expect("update");
    removed = 0;
    s.lod_updates(|c| {
        if matches!(c, LodChange::Remove(lod::FarKey::Section(_))) {
            removed += 1;
        }
    });
    assert_eq!(removed, counts.0, "every square drawn from sections goes");
    assert_eq!((s.voxel_counts().0, s.voxel_counts().1), (0, 0));

    // On again: the same squares come back from the server's sections.
    s.set_voxel_lod(true);
    let (mut back, start) = (std::collections::HashSet::new(), Instant::now());
    while !wanted.iter().all(|k| back.contains(k)) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{} of {} squares came back, {:?} (drawn, wanted, keys asked)",
            back.len(),
            wanted.len(),
            s.voxel_counts()
        );
        s.update().expect("update");
        s.fixed_tick(&PlayerInput::default());
        s.lod_updates(|c| {
            if let LodChange::Mesh(lod::FarKey::Section(k), _) = c {
                back.insert(k);
            }
        });
        std::thread::sleep(Duration::from_millis(5));
    }
    println!(
        "the nearest ring back after the voxel far view was switched on again: {:?}",
        start.elapsed()
    );
    let _ = s.close();
    let _ = std::fs::remove_dir_all(&root);
}
