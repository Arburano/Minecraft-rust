//! T4-05/T4-06: a server drops test ships, the client receives them, sees
//! them fall and meshes them, and drops them when they leave.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use auth::AdmissionPolicy;
use client::session::{Session, SessionConfig};
use mesh::MeshChunkBuilder;
use mesh::grid::mesh_sections;
use server::{Server, ServerConfig};
use sim::physics::PlayerInput;
use world::ModSet;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("client-dims-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for entry in std::fs::read_dir(from).expect("read_dir").flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            std::fs::copy(&path, &target).expect("copy");
        }
    }
}

/// A copy of the source mods plus a module that needs moving grids.
fn mods_root() -> PathBuf {
    let root = temp("grids-mods");
    let (source, _) = world::modset::source_tree();
    copy_dir(&source, &root);
    let dir = root.join("ships_test");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        dir.join("mod.toml"),
        "[mod]\nid = \"ships_test\"\nversion = \"0.1.0\"\n\n\
         [dependencies]\ncore = \"^0.1\"\n\n[requires]\ncapabilities = [\"moving_grids\"]\n",
    )
    .expect("write");
    root
}

fn build(root: &Path) -> ModSet {
    ModSet::resolve(
        "ships_build",
        &["core", "movement", "overworld", "ships_test"],
        root,
    )
    .expect("build")
}

fn server_config(dir: &Path, mods: ModSet) -> ServerConfig {
    let mut config = ServerConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        AdmissionPolicy {
            allow_offline: true,
        },
        dir.to_owned(),
        mods,
    );
    config.seed = Some(11);
    config.view_distance = 6;
    // No voxel LOD rings ahead: not what these tests are about, and costly.
    config.voxel_lod_ahead = 0;
    config.threads = 2;
    config
}

fn session_config(mods: ModSet) -> SessionConfig {
    let mut c = SessionConfig::new(mods);
    c.radius = 8;
    c.threads = 2;
    c
}

/// Runs frames (`update` every 5 ms, a tick every 50 ms) until `done` or `limit`.
fn run(s: &mut Session, limit: Duration, mut done: impl FnMut(&Session) -> bool) -> bool {
    let start = Instant::now();
    let mut next_tick = start;
    let input = PlayerInput::default();
    while start.elapsed() < limit {
        s.update().expect("session update");
        if done(s) {
            return true;
        }
        if Instant::now() >= next_tick {
            s.fixed_tick(&input);
            next_tick += Duration::from_millis(50);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

const LIMIT: Duration = Duration::from_secs(90);

#[test]
fn a_client_sees_the_ships_the_server_drops() {
    let root = mods_root();
    let dir = temp("grids-world");
    let server = Server::start(server_config(&dir, build(&root))).expect("server");
    let mut s = Session::connect(server.local_addr(), "Sailor", session_config(build(&root)))
        .expect("join");
    assert!(run(&mut s, LIMIT, Session::is_playing), "never played");

    s.send_chat("/grids 2");
    assert!(
        run(&mut s, LIMIT, |s| s.grids().iter().count() == 2),
        "no grids arrived"
    );
    let (id, ship) = s.grids().iter().next().expect("ship");
    assert_eq!(ship.grid.block_count(), 1000);
    let start = ship.pose(Instant::now()).position.y;
    assert!(
        run(&mut s, LIMIT, |s| s.grids().get(id).is_some_and(|g| g
            .pose(Instant::now())
            .position
            .y
            < start - 2.0)),
        "the ship did not fall on the client"
    );

    // What the view does with it.
    let registry = s.registry().clone();
    let ship = s.grids().get(id).expect("ship");
    let sections = ship
        .grid
        .sections()
        .map(|(p, sec)| (p, sec.blocks.clone()))
        .collect();
    let meshed = mesh_sections(&mut MeshChunkBuilder::new(), &sections, |b| {
        registry.props(b).transparent
    });
    assert!(meshed.iter().map(|(_, q)| q.len()).sum::<usize>() > 6);
    assert!(s.take_changed_grids().contains(&id));
}
