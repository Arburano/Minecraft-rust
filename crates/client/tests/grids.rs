//! T4-05/T4-06: a server drops test ships, the client receives them, sees
//! them fall and meshes them, and drops them when they leave.

use std::collections::BTreeMap;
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
    // Flat, treeless ground: ships dropped on hills roll over, and nothing
    // but a deck lying flat can be boarded.
    let path = root.join("overworld/data/worldgen/overworld.toml");
    let flat: String = std::fs::read_to_string(&path)
        .expect("worldgen")
        .lines()
        .map(|l| {
            match l.split_once('=').map(|(k, _)| k.trim()) {
                Some("amplitude") => "amplitude = 0",
                Some("roughness") => "roughness = 0",
                Some("trees_per_column") => "trees_per_column = 0.0",
                _ => l,
            }
            .to_owned()
                + "\n"
        })
        .collect();
    std::fs::write(path, flat).expect("write worldgen");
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

/// Like [`run`], but `control` gives each tick's input and says when to stop.
fn drive(s: &mut Session, mut control: impl FnMut(&mut Session) -> Option<PlayerInput>) -> bool {
    let start = Instant::now();
    let mut next_tick = start;
    while start.elapsed() < LIMIT {
        s.update().expect("session update");
        if Instant::now() >= next_tick {
            let Some(input) = control(s) else {
                return true;
            };
            s.fixed_tick(&input);
            next_tick += Duration::from_millis(50);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// Flies over the ship, lets go and lands on its roof: the client and the
/// server agree that the player rides it, without further corrections.
fn board_a_ship(s: &mut Session) {
    // Wait for one that has come to rest lying flat (others may still roll
    // down a slope).
    let mut seen: BTreeMap<u64, (glam::DVec3, u32)> = BTreeMap::new();
    let mut found = None;
    drive(s, |s| {
        for (id, g) in s.grids().iter() {
            let pose = g.pose(Instant::now());
            let e = seen.entry(id).or_insert((pose.position, 0));
            e.1 = if (pose.position - e.0).length() > 1e-2 {
                0
            } else {
                e.1 + 1
            };
            e.0 = pose.position;
            if e.1 >= 40 && (pose.rotation * glam::Vec3::Y).y > 0.95 {
                found = Some(id);
            }
        }
        found.is_none().then(PlayerInput::default)
    });
    let ups: Vec<_> = s
        .grids()
        .iter()
        .map(|(_, g)| {
            let p = g.pose(Instant::now());
            (p.position, (p.rotation * glam::Vec3::Y).y)
        })
        .collect();
    let id = found.unwrap_or_else(|| panic!("no ship rests flat: {ups:?}"));
    let start = s.camera(1.0).0.y;
    let pose = s.grids().get(id).expect("ship").pose(Instant::now());
    let roof = pose.to_world(glam::DVec3::new(12.0, 11.0, 4.0));
    let mut toggled = false;
    assert!(
        drive(s, |s| {
            let eye = s.camera(1.0).0;
            let to = roof - eye;
            let (yaw, _) = s.yaw_pitch();
            s.look((-to.x).atan2(-to.z) - yaw, 0.0);
            if rand_tick() {
                eprintln!("DBG eye {eye:.1} roof {roof:.1} rot {:?}", pose.rotation);
            }
            let high = eye.y > roof.y.max(start) + 6.0;
            let near = to.x.hypot(to.z) < 1.0;
            if high && near {
                return None;
            }
            let toggle_fly = !toggled;
            toggled = true;
            Some(PlayerInput {
                toggle_fly,
                jump: !high,
                forward: f64::from(u8::from(high && !near)),
                ..PlayerInput::default()
            })
        }),
        "never reached the roof"
    );
    let mut toggled = false;
    assert!(
        drive(s, |s| {
            let toggle_fly = !toggled;
            toggled = true;
            s.riding().is_none().then(|| PlayerInput {
                toggle_fly,
                ..PlayerInput::default()
            })
        }),
        "never came aboard"
    );
    assert_eq!(s.riding(), Some(id));
    let mut ticks = 0;
    let mut settled = 0;
    let mut feet = 0.0;
    assert!(drive(s, |s| {
        ticks += 1;
        if ticks == 40 {
            settled = s.net_stats().expect("stats").corrections;
            feet = s.camera(1.0).0.y;
        }
        (ticks < 100).then(PlayerInput::default)
    }));
    assert_eq!(s.riding(), Some(id), "fell off while standing");
    assert_eq!(
        s.net_stats().expect("stats").corrections,
        settled,
        "prediction aboard disagrees with the server"
    );
    assert!((s.camera(1.0).0.y - feet).abs() < 0.05);
}

fn rand_tick() -> bool {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 100 == 0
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

    s.send_chat("/grids 4");
    assert!(
        run(&mut s, LIMIT, |s| s.grids().iter().count() == 4),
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
    board_a_ship(&mut s);
}
