//! T4-09: private instances. A test module adds a `crypt` instance template
//! with a stored platform; a player enters an instance, sees the platform,
//! leaves to where it was, and instances come and go without leaving folders
//! or threads behind.
//!
//! Run the memory measurement with
//! `cargo test --release -p client --test instances -- --nocapture`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use auth::AdmissionPolicy;
use client::session::{Session, SessionConfig};
use server::{Server, ServerConfig};
use sim::physics::PlayerInput;
use world::coords::BlockPos;
use world::storage::WorldStore;
use world::{Column, ColumnPos, ModSet, WorldBounds};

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

/// The crypt: 8 sections, y 0..128.
const CRYPT_BOUNDS: WorldBounds = WorldBounds {
    min_section_y: 0,
    section_count: 8,
};

/// The platform's height in the template.
const FLOOR: i32 = 100;

/// A copy of the source mods plus a module with the `crypt` template.
fn mods_root(tag: &str) -> PathBuf {
    let root = temp(&format!("{tag}-mods"));
    let (source, _) = world::modset::source_tree();
    copy_dir(&source, &root);
    let dir = root.join("crypt_test");
    std::fs::create_dir_all(dir.join("data/dimensions")).expect("mkdir");
    std::fs::create_dir_all(dir.join("data/worldgen")).expect("mkdir");
    std::fs::write(
        dir.join("mod.toml"),
        "[mod]\nid = \"crypt_test\"\nversion = \"0.1.0\"\nprovides = [\"worldgen:crypt\"]\n\n\
         [dependencies]\ncore = \"^0.1\"\n\n[requires]\ncapabilities = [\"instances\"]\n",
    )
    .expect("write");
    std::fs::write(
        dir.join("data/dimensions/crypt.toml"),
        "id = \"crypt\"\ngenerator = \"worldgen/crypt.toml\"\nheight = [0, 128]\nsky = \"fixed\"\n\
         [instance]\ntemplate = \"templates/crypt\"\nlimit = 2\nidle_seconds = 3\n\
         spawn = [8.5, 101.0, 8.5]\n",
    )
    .expect("write");
    std::fs::copy(
        source.join("overworld/data/worldgen/overworld.toml"),
        dir.join("data/worldgen/crypt.toml"),
    )
    .expect("copy generator");
    // The stored area: a stone floor far above any generated ground.
    let registry = build(&root)
        .registry_builder()
        .expect("blocks")
        .build()
        .expect("registry");
    let stone = registry.state_id("core:stone").expect("stone");
    let mut store = WorldStore::open(&dir.join("data/templates/crypt"), &registry, CRYPT_BOUNDS)
        .expect("template store");
    for cx in -1..=1 {
        for cz in -1..=1 {
            let mut column = Column::new(ColumnPos { x: cx, z: cz }, CRYPT_BOUNDS);
            for x in 0..16 {
                for z in 0..16 {
                    column.set(x, FLOOR, z, stone, &registry);
                }
            }
            store
                .save(&server::columns::record(&column))
                .expect("save template column");
        }
    }
    drop(store);
    root
}

fn build(root: &Path) -> ModSet {
    ModSet::resolve(
        "crypt_build",
        &["core", "movement", "overworld", "crypt_test"],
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

/// Resident memory (MiB) and threads of this process; zeros off Linux.
fn usage() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (field("VmRSS:") / 1024, field("Threads:"))
}

fn folders(world: &Path) -> usize {
    std::fs::read_dir(world.join("instances")).map_or(0, |d| d.count())
}

#[test]
fn an_instance_is_played_and_removed_without_leaks() {
    let root = mods_root("play");
    let dir = temp("play-world");
    let server = Server::start(server_config(&dir, build(&root))).expect("server");
    assert_eq!(server.dimensions(), ["crypt", "overworld"]);
    let (crypt, overworld) = (0u8, 1u8);
    let instances = server.instances().expect("instance API").clone();
    let id = auth::Identity::offline("Delver")
        .expect("name")
        .id()
        .to_string();

    let mut s = Session::connect(server.local_addr(), "Delver", session_config(build(&root)))
        .expect("join");
    assert!(run(&mut s, LIMIT, Session::is_playing), "never played");

    // Parties and limits.
    let other = instances
        .create("crypt", &["someone else".to_owned()])
        .expect("create");
    assert!(
        instances
            .enter(&id, other)
            .expect_err("party")
            .contains("party")
    );
    let mine = instances
        .create("crypt", std::slice::from_ref(&id))
        .expect("create");
    assert!(
        instances
            .create("crypt", &[])
            .expect_err("limit")
            .contains("limit")
    );
    assert!(instances.create("nowhere", &[]).is_err());
    assert_eq!(folders(&dir), 2);

    let before = *s.player();
    instances.enter(&id, mine).expect("enter");
    assert!(
        run(&mut s, LIMIT, |s| s.dimension() == crypt
            && s.is_playing()
            && s.map()
                .get_block(BlockPos {
                    x: 8,
                    y: FLOOR,
                    z: 8
                })
                .is_some_and(
                    |b| s.map().registry().name(b) == Some("core:stone")
                )),
        "the template's floor never arrived"
    );
    assert_eq!(s.map().bounds(), CRYPT_BOUNDS);
    assert!(instances.enter(&id, other).is_err(), "already inside one");
    let listed = instances.list().expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].players, std::slice::from_ref(&id));

    // Removing it returns the player to where it entered from.
    instances.remove(mine).expect("remove");
    assert!(
        run(&mut s, LIMIT, |s| s.dimension() == overworld
            && s.is_playing()),
        "never came back"
    );
    let back = s.player().pos;
    assert!(
        (back.x - before.pos.x).abs() < 1.0 && (back.z - before.pos.z).abs() < 1.0,
        "returned to {back}, left {}",
        before.pos
    );
    // The empty one expires after its idle time.
    assert!(
        run(&mut s, LIMIT, |_| instances
            .list()
            .is_ok_and(|l| l.is_empty())),
        "the idle instance stayed"
    );
    assert_eq!(folders(&dir), 0);

    // The chat command of offline servers; quitting inside keeps the way back.
    s.send_chat("/instance crypt");
    assert!(
        run(&mut s, LIMIT, |s| s.dimension() == crypt && s.is_playing()),
        "the command did not enter"
    );
    s.close().expect("close");
    let deadline = Instant::now() + Duration::from_secs(10);
    let saved = loop {
        let saved = server::players::load(&dir, &id);
        if saved.is_some() || Instant::now() > deadline {
            break saved.expect("player file");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(saved.dimension, None, "an instance is never saved as home");

    // Create and remove many times: folders, threads and memory stay level.
    let cycle = |n: usize| {
        for _ in 0..n {
            let i = instances.create("crypt", &[]).expect("create");
            std::thread::sleep(Duration::from_millis(100));
            instances.remove(i).expect("remove");
        }
        while instances.list().is_ok_and(|l| !l.is_empty()) {
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(500));
        usage()
    };
    // The one left by quitting expires first.
    let warm = cycle(10);
    let after = cycle(40);
    println!(
        "instances: after 10 cycles {} MiB and {} threads, after 50 cycles {} MiB and {} threads",
        warm.0, warm.1, after.0, after.1
    );
    assert_eq!(folders(&dir), 0);
    assert!(after.1 <= warm.1 + 2, "threads leak: {warm:?} -> {after:?}");
    assert!(after.0 <= warm.0 + 64, "memory leak: {warm:?} -> {after:?}");

    // The same with a player inside each one, so columns load and stream.
    let mut s = Session::connect(server.local_addr(), "Delver", session_config(build(&root)))
        .expect("rejoin");
    assert!(
        run(&mut s, LIMIT, Session::is_playing),
        "never played again"
    );
    let mut played = |n: usize| {
        for _ in 0..n {
            let i = instances.create("crypt", &[]).expect("create");
            instances.enter(&id, i).expect("enter");
            assert!(
                run(&mut s, LIMIT, |s| s.dimension() == crypt && s.is_playing()),
                "never played inside"
            );
            instances.remove(i).expect("remove");
            assert!(
                run(&mut s, LIMIT, |s| s.dimension() == overworld
                    && s.is_playing()),
                "never came back"
            );
        }
        usage()
    };
    // Memory levels off as glibc's per-thread arenas fill (with
    // MALLOC_ARENA_MAX=1 it is flat from the start), so compare two batches
    // after a warm-up. Threads vary by a few (the runtime's blocking pool);
    // a leaked instance would add two each.
    let warm = played(10);
    let after = played(10);
    println!(
        "played instances: after 10 runs {} MiB and {} threads, after 20 runs {} MiB and {} threads",
        warm.0, warm.1, after.0, after.1
    );
    assert_eq!(folders(&dir), 0);
    assert!(after.1 <= warm.1 + 8, "threads leak: {warm:?} -> {after:?}");
    assert!(after.0 <= warm.0 + 48, "memory leak: {warm:?} -> {after:?}");
    s.close().expect("close");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&root);
}
