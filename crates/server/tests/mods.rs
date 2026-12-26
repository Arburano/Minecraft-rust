//! T3-03: mods in region ticks, headless.
//!
//! The test mod (`mods/examples/hello`, feature `probe`) counts ticks, events
//! and messages in component state, keeps one stone block and sends a message
//! to a far column when it places it; `probe-loop` adds a system that never
//! returns.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use glam::DVec3;
use modhost::HostConfig;
use server::game::{Edit, ToConn, ToWorld, World, WorldSetup};
use server::mods::ModRuntime;
use server::storage::Storage;
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::coords::BlockPos;
use world::storage::WorldStore;
use world::{ColumnPos, ModSet, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

const MARK: BlockPos = BlockPos { x: 3, y: 200, z: 3 };
const SPAWN: ColumnPos = ColumnPos { x: 0, z: 0 };
const FAR: ColumnPos = ColumnPos { x: 100, z: 0 };

/// The test mod's component, built with `features`.
fn component(features: &'static str) -> PathBuf {
    static PLAIN: OnceLock<PathBuf> = OnceLock::new();
    static LOOPING: OnceLock<PathBuf> = OnceLock::new();
    let cell = if features == "probe" {
        &PLAIN
    } else {
        &LOOPING
    };
    cell.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target"));
        let target = root.join(target).join(format!("guest-{features}"));
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = Command::new(cargo)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
            .args(["build", "--locked", "-p", "hello-mod", "--release"])
            .args(["--target", "wasm32-wasip2", "--features", features])
            .status()
            .expect("cargo");
        assert!(status.success(), "guest build failed");
        target.join("wasm32-wasip2/release/hello_mod.wasm")
    })
    .clone()
}

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("server-mods-{tag}-{}", std::process::id()));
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

/// The classic build plus test mods `(id, component features, tick_ms)`;
/// returns the folder of the mods too.
fn build(tag: &str, probes: &[(&str, &'static str, f64)]) -> (ModSet, PathBuf) {
    let root = temp(&format!("{tag}-mods"));
    copy_dir(&world::modset::source_tree().0, &root);
    let mut ids = vec!["core", "movement", "overworld"];
    for &(id, features, tick_ms) in probes {
        let dir = root.join(id);
        std::fs::create_dir_all(dir.join("build")).expect("mkdir");
        std::fs::write(
            dir.join("mod.toml"),
            format!(
                "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\napi = \"^0.1\"\n\n\
                 [dependencies]\ncore = \"^0.1\"\n\n[wasm]\nserver = \"build/server.wasm\"\n\n\
                 [budget]\ntick_ms = {tick_ms:?}\n"
            ),
        )
        .expect("write");
        std::fs::copy(component(features), dir.join("build/server.wasm")).expect("copy");
        ids.push(id);
    }
    let set = ModSet::resolve(tag, &ids, &root).expect("build");
    (set, root)
}

fn runtime(mods: &ModSet) -> Option<Arc<ModRuntime>> {
    ModRuntime::with_config(
        mods,
        HostConfig {
            workers: 2,
            init_limit: Duration::from_secs(5),
            tick_limit: Duration::from_millis(200),
            ..HostConfig::default()
        },
    )
    .expect("mods")
    .map(Arc::new)
}

/// A world in `dir` running `mods`.
fn world(dir: &Path, mods: &ModSet, runtime: Option<&Arc<ModRuntime>>) -> World {
    let registry = Arc::new(
        mods.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    );
    let generator = mods.read("worldgen/overworld.toml").expect("gen");
    let context = Arc::new(GenContext::new(
        7,
        WorldgenConfig::from_toml(&generator, &registry).expect("gen"),
        WorldBounds::default(),
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
        .expect("physics");
    let store = WorldStore::open(dir, &registry, WorldBounds::default()).expect("store");
    let storage = Storage::start(store, Arc::clone(&registry), 0).expect("storage");
    let mut w = World::new(
        WorldSetup {
            registry,
            context,
            physics,
            dir: dir.to_path_buf(),
            view_distance: 6,
            sim_distance: 3,
            threads: 2,
            region_threads: 2,
            entity_limits: Default::default(),
            subsystems: Default::default(),
            dimension: (0, world::dimension::OVERWORLD.to_owned()),
        },
        storage,
    )
    .expect("world");
    if let Some(r) = runtime {
        w.set_mods(Arc::clone(r));
    }
    w.set_test_commands(true);
    w
}

struct Driver {
    tx: crossbeam_channel::Sender<ToWorld>,
    rx: crossbeam_channel::Receiver<ToWorld>,
}

impl Driver {
    fn new() -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { tx, rx }
    }

    fn tick(&self, w: &mut World) {
        assert!(w.tick(&self.rx));
        std::thread::sleep(Duration::from_millis(1));
    }

    /// Ticks until `done`, at most for 60 s.
    fn until(&self, w: &mut World, what: &str, mut done: impl FnMut(&mut World) -> bool) {
        let start = Instant::now();
        while !done(w) {
            assert!(start.elapsed() < Duration::from_secs(60), "waiting: {what}");
            self.tick(w);
        }
    }

    fn join(&self, id: &str) -> UnboundedReceiver<ToConn> {
        let (out, rx) = unbounded_channel();
        let _ = self.tx.send(ToWorld::Join {
            id: id.into(),
            name: id.into(),
            out,
        });
        rx
    }
}

fn number(bytes: Option<Vec<u8>>) -> u64 {
    bytes.map_or(0, |b| u64::from_le_bytes(b.try_into().expect("u64")))
}

fn counter(w: &World, name: &str) -> u64 {
    number(w.mod_value("probe", name, 0))
}

fn stone(w: &World) -> bool {
    let air = world::BlockStateId::AIR;
    w.block_at(MARK).is_some_and(|b| b != air)
}

#[test]
fn a_mod_changes_blocks_and_keeps_counters_over_save_and_load() {
    let (mods, _) = build("save", &[("probe", "probe", 50.0)]);
    let dir = temp("save");
    let rt = runtime(&mods);
    let driver = Driver::new();

    let mut w = world(&dir, &mods, rt.as_ref());
    driver.until(&mut w, "the mark", |w| stone(w));
    let _player = driver.join("ann");
    driver.until(&mut w, "the join", |w| counter(w, "probe:joins") == 1);
    assert_eq!(w.mod_value("probe", "probe:visits", 1), Some(vec![1]));
    driver.until(&mut w, "ticks", |w| counter(w, "probe:ticks") >= 20);
    w.autosave_now();
    let ticks = counter(&w, "probe:ticks");
    // Every fifth tick, from the post-tick phase.
    let fifth = counter(&w, "probe:fifth");
    assert!(
        (ticks / 5 - 1..=ticks / 5 + 2).contains(&fifth),
        "{fifth} of {ticks}"
    );
    let profile = w.mod_profile();
    assert!(
        profile
            .iter()
            .any(|l| l.contains("calls in") && l.contains("us/tick")),
        "{profile:?}"
    );
    drop(w);

    // Without the mod (removed from the build): its values are kept.
    let (plain, _) = build("save-plain", &[]);
    let mut w = world(&dir, &plain, None);
    assert_eq!(counter(&w, "probe:ticks"), ticks);
    driver.until(&mut w, "the mark's column", |w| stone(w));
    for _ in 0..10 {
        driver.tick(&mut w);
    }
    assert_eq!(counter(&w, "probe:ticks"), ticks);
    w.autosave_now();
    drop(w);

    // With it again: counting goes on, and a returning player's own value
    // follows it to its new network id.
    let mut w = world(&dir, &mods, rt.as_ref());
    assert_eq!(counter(&w, "probe:ticks"), ticks);
    let _other = driver.join("bob");
    let _player = driver.join("ann");
    driver.until(&mut w, "both joins", |w| counter(w, "probe:joins") >= 3);
    assert!(counter(&w, "probe:ticks") > ticks);
    assert_eq!(
        w.mod_value("probe", "probe:visits", 1),
        Some(vec![1]),
        "bob"
    );
    assert_eq!(
        w.mod_value("probe", "probe:visits", 2),
        Some(vec![2]),
        "ann"
    );
}

#[test]
fn a_looping_mod_is_disabled_and_the_server_goes_on() {
    let (mods, _) = build(
        "loop",
        &[("looper", "probe-loop", 1.0), ("probe", "probe", 50.0)],
    );
    let dir = temp("loop");
    let rt = runtime(&mods);
    let driver = Driver::new();
    let mut w = world(&dir, &mods, rt.as_ref());
    let mut player = driver.join("ann");
    driver.until(&mut w, "the loop disabled", |w| {
        w.mod_profile()
            .iter()
            .any(|l| l.starts_with("looper") && l.contains("DISABLED"))
    });
    let before = counter(&w, "probe:ticks");
    for _ in 0..30 {
        driver.tick(&mut w);
    }
    assert!(counter(&w, "probe:ticks") >= before + 30);
    assert_eq!(w.player_count(), 1);
    while let Ok(message) = player.try_recv() {
        assert!(!matches!(message, ToConn::Kick(..)), "kicked");
    }
    let profile = w.mod_profile();
    assert!(
        profile
            .iter()
            .any(|l| l.starts_with("looper") && l.contains("3 failed hooks")),
        "{profile:?}"
    );
}

#[test]
fn messages_arrive_next_tick_across_splits_and_merges() {
    let (mods, _) = build("send", &[("probe", "probe", 50.0)]);
    let dir = temp("send");
    let rt = runtime(&mods);
    let driver = Driver::new();
    let mut w = world(&dir, &mods, rt.as_ref());
    let at = |x: f64| DVec3::new(x, 220.0, 3.5);
    let (a_out, a_rx) = unbounded_channel();
    let (b_out, b_rx) = unbounded_channel();
    let (c_out, c_rx) = unbounded_channel();
    // The receiving ends stay open for the players to be connected.
    let _open = (a_rx, b_rx, c_rx);
    // A digs at spawn; B holds the far column; C is farther still.
    w.insert_player_for_test("a", DVec3::new(5.5, 201.0, 3.5), a_out);
    w.insert_player_for_test("b", at(1603.5), b_out);
    w.insert_player_for_test("c", at(2403.5), c_out);
    let messages = |w: &World| number(w.mod_value_in(FAR, "probe", "probe:messages", 0));
    driver.until(&mut w, "the first message", |w| messages(w) == 1);
    assert_eq!(w.regions().len(), 3, "{:?}", w.regions());
    assert_eq!(
        number(w.mod_value_in(SPAWN, "probe", "probe:messages", 0)),
        0
    );
    assert!(stone(&w));

    // The mod puts the mark back and sends again; before the message is
    // delivered, C's region merges with the one that receives it.
    let dig = || {
        let _ = driver.tx.send(ToWorld::Edit {
            id: "a".into(),
            seq: 1,
            pos: MARK,
            edit: Edit::Dig,
            allowed: true,
            dimension: 0,
        });
    };
    dig();
    // The dig applies after this tick's simulate systems; the next tick's
    // place the mark again and send.
    driver.tick(&mut w);
    driver.tick(&mut w);
    assert!(stone(&w));
    w.teleport_for_test("c", at(1620.0));
    driver.until(&mut w, "after the merge", |w| messages(w) == 2);
    assert_eq!(w.regions().len(), 2, "{:?}", w.regions());

    // The same across a split.
    dig();
    driver.tick(&mut w);
    driver.tick(&mut w);
    w.teleport_for_test("c", at(2403.5));
    driver.until(&mut w, "after the split", |w| messages(w) == 3);
    assert_eq!(w.regions().len(), 3, "{:?}", w.regions());
    // The digs were events for the region they happened in.
    assert!(number(w.mod_value_in(SPAWN, "probe", "probe:events", 0)) >= 2);
}

#[test]
fn a_reload_swaps_the_code_and_keeps_the_state() {
    let (mods, root) = build("hot", &[("probe", "probe", 1.0)]);
    let dir = temp("hot");
    let rt = runtime(&mods);
    let driver = Driver::new();
    let mut w = world(&dir, &mods, rt.as_ref());
    let file = root.join("probe/build/server.wasm");
    driver.until(&mut w, "ticks", |w| counter(w, "probe:ticks") >= 5);
    let before = counter(&w, "probe:ticks");
    let looping = |w: &World| {
        w.mod_profile()
            .iter()
            .any(|l| l.starts_with("probe [") && l.contains("DISABLED"))
    };
    assert!(!looping(&w));

    // New code: it has a system that never returns, so it gets disabled.
    std::fs::copy(component("probe-loop"), &file).expect("copy");
    rt.as_ref().expect("mods").request_reload(None);
    driver.until(&mut w, "the new code", |w| looping(w));
    let after = counter(&w, "probe:ticks");
    assert!(after >= before, "{after} < {before}");

    // And back: enabled again, counting from where it was.
    std::fs::copy(component("probe"), &file).expect("copy");
    rt.as_ref()
        .expect("mods")
        .request_reload(Some("probe".into()));
    driver.until(&mut w, "the old code again", |w| {
        !looping(w) && counter(w, "probe:ticks") > after + 5
    });
}

#[test]
fn a_started_server_runs_mods_and_answers_for_their_profile() {
    let (mods, _) = build("server", &[("probe", "probe", 50.0)]);
    let dir = temp("server");
    let cache = temp("server-cache");
    let mut config = server::ServerConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        auth::AdmissionPolicy {
            allow_offline: true,
        },
        dir.clone(),
        mods,
    );
    config.lan_announce = false;
    config.mod_cache_dir = Some(cache.clone());
    config.voxel_lod_ahead = 0;
    let server = server::Server::start(config).expect("start");
    let start = Instant::now();
    loop {
        let lines = server.mod_profile().expect("answer");
        if lines.iter().any(|l| l.contains("us/tick")) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{lines:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    server.reload_mods(None);
    server.shutdown();
    assert!(dir.join("moddata/overworld.bin").exists());
    assert!(std::fs::read_dir(cache).expect("cache").next().is_some());
}
