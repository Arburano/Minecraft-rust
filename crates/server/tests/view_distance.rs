//! T1-30: the streamed radius follows the client's render distance.
//!
//! A player that asks for a smaller view gets only the columns within it;
//! asking for a larger one streams the rest; shrinking it again makes the
//! server forget the far columns.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec3;
use protocol::ServerEvent;
use server::game::{ToConn, ToWorld, World, WorldSetup};
use server::storage::Storage;
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::storage::WorldStore;
use world::{ColumnPos, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

fn data() -> world::ModSet {
    world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build")
}

fn world(tag: &str, view: i32, sim: i32, region_threads: usize) -> (World, PathBuf) {
    let dir = std::env::temp_dir().join(format!("server-regions-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let mods = data();
    let b = mods.registry_builder().expect("blocks");
    let registry = Arc::new(b.build().expect("registry"));
    let gen_src = mods.read("worldgen/overworld.toml").expect("gen");
    let ctx = Arc::new(GenContext::new(
        7,
        WorldgenConfig::from_toml(&gen_src, &registry).expect("gen"),
        WorldBounds::default(),
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
        .expect("physics");
    let store = WorldStore::open(&dir, &registry, WorldBounds::default()).expect("store");
    let storage = Storage::start(store, Arc::clone(&registry), 0).expect("storage");
    let w = World::new(
        WorldSetup {
            registry,
            context: ctx,
            physics,
            dir: dir.clone(),
            view_distance: view,
            sim_distance: sim,
            threads: 2,
            region_threads,
            entity_limits: server::entities::EntityLimits::from_mods(&data()).expect("limits"),
            subsystems: Default::default(),
            dimension: (0, world::dimension::OVERWORLD.to_owned()),
        },
        storage,
    )
    .expect("world");
    (w, dir)
}

fn cheb(c: ColumnPos) -> i32 {
    c.x.abs().max(c.z.abs())
}

/// Ticks until the player holds every column within `want` (or time runs
/// out), acknowledging each delivery; returns what the player holds.
fn stream(
    w: &mut World,
    rx: &mut UnboundedReceiver<ToConn>,
    held: &mut HashSet<ColumnPos>,
    want: i32,
) {
    let (tx, inbox) = crossbeam_channel::unbounded();
    let start = Instant::now();
    let full = ((2 * want + 1) * (2 * want + 1)) as usize;
    while start.elapsed() < Duration::from_secs(60) {
        w.tick(&inbox);
        while let Ok(m) = rx.try_recv() {
            match m {
                ToConn::Column { pos, .. } => {
                    held.insert(pos);
                    tx.send(ToWorld::Delivered {
                        id: "p".into(),
                        pos,
                        ok: true,
                    })
                    .expect("send");
                }
                ToConn::Event(ServerEvent::ForgetColumn { column, .. }) => {
                    held.remove(&ColumnPos {
                        x: column.x,
                        z: column.z,
                    });
                }
                _ => {}
            }
        }
        if held.iter().filter(|&&c| cheb(c) <= want).count() == full
            && held.iter().all(|&c| cheb(c) <= want + 2)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_streamed_radius_follows_the_requested_view() {
    let (mut w, dir) = world("view", 8, 4, 2);
    let (tx, mut rx) = unbounded_channel();
    w.insert_player_for_test("p", DVec3::new(8.5, 120.0, 8.5), tx);
    let (ctl, inbox) = crossbeam_channel::unbounded();
    let mut held = HashSet::new();

    // A smaller view than the world's: nothing beyond it is sent.
    ctl.send(ToWorld::ViewDistance {
        id: "p".into(),
        columns: 3,
    })
    .expect("send");
    w.tick(&inbox);
    stream(&mut w, &mut rx, &mut held, 3);
    assert_eq!(held.len(), 49, "exactly the 7 × 7 columns of view 3");
    assert!(held.iter().all(|&c| cheb(c) <= 3));

    // Larger: the rest streams in, up to the world's view.
    ctl.send(ToWorld::ViewDistance {
        id: "p".into(),
        columns: 100,
    })
    .expect("send");
    w.tick(&inbox);
    stream(&mut w, &mut rx, &mut held, 8);
    assert_eq!(held.len(), 17 * 17, "clamped to the world's view of 8");

    // Smaller again: the far columns are forgotten (beyond the margin).
    ctl.send(ToWorld::ViewDistance {
        id: "p".into(),
        columns: 2,
    })
    .expect("send");
    w.tick(&inbox);
    stream(&mut w, &mut rx, &mut held, 2);
    assert!(
        held.iter().all(|&c| cheb(c) <= 2 + 2),
        "kept only within view + margin"
    );
    drop(w);
    let _ = std::fs::remove_dir_all(dir);
}

/// T1-34: generated columns are written to the world's region files, so
/// coming back loads them instead of generating them again; the stored
/// blocks are the generated ones.
#[test]
fn generated_columns_are_cached_on_disk() {
    let (mut w, dir) = world("cache", 8, 4, 2);
    let (tx, mut rx) = unbounded_channel();
    w.insert_player_for_test("p", DVec3::new(8.5, 120.0, 8.5), tx);
    let (ctl, inbox) = crossbeam_channel::unbounded();
    ctl.send(ToWorld::ViewDistance {
        id: "p".into(),
        columns: 2,
    })
    .expect("send");
    w.tick(&inbox);
    let mut held = HashSet::new();
    stream(&mut w, &mut rx, &mut held, 2);
    assert_eq!(held.len(), 25);
    drop(w);
    let mods = data();
    let registry = mods
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry");
    let ctx = GenContext::new(
        7,
        WorldgenConfig::from_toml(
            &mods.read("worldgen/overworld.toml").expect("gen"),
            &registry,
        )
        .expect("gen"),
        WorldBounds::default(),
    );
    let mut store = WorldStore::open(&dir, &registry, WorldBounds::default()).expect("store");
    for c in &held {
        let record = store.load(*c).expect("readable").expect("cached on disk");
        let fresh = worldgen::Pipeline::overworld()
            .generate(&ctx, *c)
            .into_column(&registry)
            .expect("column");
        for (a, b) in record.sections.iter().zip(fresh.sections()) {
            for i in (0..4096).step_by(97) {
                assert_eq!(a.get(i), b.get(i), "{c:?}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
