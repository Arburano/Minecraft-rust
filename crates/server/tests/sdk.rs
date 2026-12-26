//! T3-04, headless: the `copper_pipes` example of `docs/modding/writing-mods.md`
//! runs on the server, and a test mod drives zones, grids and chat commands
//! through engine:api 0.2.

#![cfg(feature = "moving_grids")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec3;
use modhost::HostConfig;
use protocol::ServerEvent;
use server::capabilities::{SubsystemContext, SubsystemRegistry};
use server::game::{Edit, ToConn, ToWorld, World, WorldSetup};
use server::grids::GridSetup;
use server::mods::ModRuntime;
use server::storage::Storage;
use sim::grids::GridLimits;
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::coords::BlockPos;
use world::dimension::DimensionPhysics;
use world::storage::WorldStore;
use world::{BlockStateId, ModSet, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Builds a guest component for `wasm32-wasip2`.
fn component(package: &str, features: &str, file: &str) -> PathBuf {
    let root = source();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let target = root.join(target).join(format!("guest-{package}"));
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
        .args(["build", "--locked", "-p", package, "--release"])
        .args(["--target", "wasm32-wasip2"]);
    if !features.is_empty() {
        command.args(["--features", features]);
    }
    assert!(command.status().expect("cargo").success(), "guest build");
    target.join("wasm32-wasip2/release").join(file)
}

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("server-sdk-{tag}-{}", std::process::id()));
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
            if entry.file_name() != "src" {
                copy_dir(&path, &target);
            }
        } else {
            std::fs::copy(&path, &target).expect("copy");
        }
    }
}

/// The classic build plus the mod folder `id`, which `install` fills.
fn build(id: &str, install: impl FnOnce(&Path)) -> ModSet {
    let root = temp(&format!("{id}-mods"));
    copy_dir(&source().join("mods"), &root);
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("build")).expect("mkdir");
    install(&dir);
    ModSet::resolve(id, &["core", "movement", "overworld", id], &root).expect("build")
}

/// The example as it is in the repository, with a wider time budget: the test
/// machine may be busy.
fn copper_pipes() -> ModSet {
    build("copper_pipes", |dir| {
        let example = source().join("mods/examples/copper_pipes");
        copy_dir(&example, dir);
        let manifest = std::fs::read_to_string(dir.join("mod.toml")).expect("manifest");
        let relaxed = manifest.replace("tick_ms = 0.5", "tick_ms = 50.0");
        assert_ne!(relaxed, manifest);
        std::fs::write(dir.join("mod.toml"), relaxed).expect("write");
        let wasm = component("copper-pipes-mod", "", "copper_pipes_mod.wasm");
        std::fs::copy(wasm, dir.join("build/server.wasm")).expect("copy");
    })
}

fn world_probe() -> ModSet {
    build("world_probe", |dir| {
        std::fs::write(
            dir.join("mod.toml"),
            "[mod]\nid = \"world_probe\"\nversion = \"0.1.0\"\napi = \"^0.2\"\n\n\
             [dependencies]\ncore = \"^0.1\"\n\n[requires]\ncapabilities = [\"zones\", \"moving_grids\"]\n\n\
             [permissions]\ncommands = true\n\n[budget]\ntick_ms = 50.0\n\n\
             [wasm]\nserver = \"build/server.wasm\"\n",
        )
        .expect("write");
        let wasm = component("hello-mod", "world-probe", "hello_mod.wasm");
        std::fs::copy(wasm, dir.join("build/server.wasm")).expect("copy");
    })
}

struct Game {
    w: World,
    tx: crossbeam_channel::Sender<ToWorld>,
    inbox: crossbeam_channel::Receiver<ToWorld>,
    out: UnboundedReceiver<ToConn>,
    chat: Vec<String>,
    states: Arc<world::Registry>,
    seq: u32,
}

impl Game {
    fn new(dir: &Path, mods: &ModSet) -> Self {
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
        let physics =
            PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
                .expect("physics");
        let subsystems = SubsystemRegistry::builtin()
            .start(&SubsystemContext {
                mods,
                world_dir: dir,
            })
            .expect("subsystems");
        let store = WorldStore::open(dir, &registry, WorldBounds::default()).expect("store");
        let storage = Storage::start(store, Arc::clone(&registry), 0).expect("storage");
        let mut w = World::new(
            WorldSetup {
                registry: Arc::clone(&registry),
                context,
                physics,
                dir: dir.to_path_buf(),
                view_distance: 6,
                sim_distance: 3,
                threads: 2,
                region_threads: 2,
                entity_limits: Default::default(),
                subsystems,
                dimension: (0, world::dimension::OVERWORLD.to_owned()),
            },
            storage,
        )
        .expect("world");
        if mods.capabilities().contains(world::Capability::MovingGrids) {
            w.enable_grids(GridSetup {
                limits: GridLimits::default(),
                physics: DimensionPhysics::default(),
            })
            .expect("grids");
        }
        let runtime = ModRuntime::with_config(
            mods,
            HostConfig {
                workers: 2,
                init_limit: Duration::from_secs(10),
                tick_limit: Duration::from_millis(200),
                ..HostConfig::default()
            },
        )
        .expect("mods")
        .expect("a mod with code");
        w.set_mods(Arc::new(runtime));
        let (tx, inbox) = crossbeam_channel::unbounded();
        let (out_tx, out) = unbounded_channel();
        w.insert_player_for_test("ann", DVec3::new(5.5, 201.0, 3.5), out_tx);
        let mut game = Self {
            w,
            tx,
            inbox,
            out,
            chat: Vec::new(),
            states: registry,
            seq: 0,
        };
        game.until("terrain", |g| g.w.block_at(at(7, 203, 3)).is_some());
        game
    }

    fn tick(&mut self) {
        assert!(self.w.tick(&self.inbox));
        while let Ok(message) = self.out.try_recv() {
            match message {
                ToConn::Event(ServerEvent::Chat { text, .. }) => self.chat.push(text),
                ToConn::Kick(..) => panic!("kicked"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    fn ticks(&mut self, n: usize) {
        (0..n).for_each(|_| self.tick());
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "waiting: {what}; chat {:?}; {:?}",
                self.chat,
                self.w.mod_profile()
            );
            self.tick();
        }
    }

    fn state(&self, name: &str) -> BlockStateId {
        self.states.state_id(name).expect(name)
    }

    fn edit(&mut self, pos: BlockPos, edit: Edit) {
        self.seq += 1;
        let _ = self.tx.send(ToWorld::Edit {
            id: "ann".into(),
            seq: self.seq,
            pos,
            edit,
            allowed: true,
            dimension: 0,
        });
    }

    fn place(&mut self, pos: BlockPos, name: &str) {
        let state = self.state(name);
        self.edit(pos, Edit::Place(state.0, 0));
        self.until("the placed block", |g| g.w.block_at(pos) == Some(state));
    }

    fn say(&mut self, line: &str) {
        let _ = self.tx.send(ToWorld::Chat {
            id: "ann".into(),
            text: line.into(),
        });
    }

    /// Runs a command and returns its reply.
    fn ask(&mut self, line: &str) -> String {
        let before = self.chat.len();
        self.say(line);
        self.until(line, |g| g.chat.len() > before);
        self.chat[before].clone()
    }
}

fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn flow(game: &Game, pos: BlockPos) -> Option<u16> {
    game.w
        .mod_block_value("copper_pipes", "copper_pipes:flow", pos)
        .map(|b| u16::from_le_bytes(b.try_into().expect("u16")))
}

#[test]
fn copper_pipes_pass_water_down_and_keep_it_over_a_restart() {
    let mods = copper_pipes();
    let dir = temp("pipes");
    let mut game = Game::new(&dir, &mods);
    let (top, bottom) = (at(7, 203, 3), at(7, 202, 3));
    game.place(bottom, "copper_pipes:pipe");
    game.until("the bottom pipe filled", |g| flow(g, bottom) == Some(64));
    game.place(top, "copper_pipes:pipe");
    // Half of the top pipe goes down every other tick, until 1 is left.
    game.until("the water at the bottom", |g| {
        flow(g, top) == Some(1) && flow(g, bottom) == Some(127)
    });
    assert_eq!(game.ask("/pipes"), "2 pipes hold 128");
    game.w.autosave_now();
    drop(game);

    let mut game = Game::new(&dir, &mods);
    game.until("the saved pipes", |g| g.w.block_at(bottom).is_some());
    assert_eq!(flow(&game, bottom), Some(127));
    game.ticks(5);
    assert_eq!(game.ask("/pipes"), "2 pipes hold 128");
    game.edit(top, Edit::Dig);
    game.until("the broken pipe forgotten", |g| flow(g, top).is_none());
    assert_eq!(game.ask("/pipes"), "1 pipes hold 127");
    let profile = game.w.mod_profile();
    assert!(
        profile.iter().any(|l| l.contains("0 failed hooks")),
        "{profile:?}"
    );
}

fn events(game: &Game) -> Vec<u8> {
    game.w
        .mod_value("world_probe", "world_probe:events", 0)
        .unwrap_or_default()
}

#[test]
fn a_mod_drives_zones_and_grids_through_the_api() {
    let mods = world_probe();
    let dir = temp("world");
    let mut game = Game::new(&dir, &mods);
    let seed = at(7, 203, 3);

    // Zones: defined, enforced on the player, read back, removed.
    game.say("/zone 0 0 0");
    game.ticks(3);
    assert_eq!(
        game.ask("/rules 7 203 3"),
        "zone=world_probe:area build=false"
    );
    let stone = game.state("core:stone");
    game.edit(seed, Edit::Place(stone.0, 0));
    game.ticks(5);
    assert_eq!(game.w.block_at(seed), Some(BlockStateId::AIR));
    game.say("/unzone");
    game.ticks(3);
    assert_eq!(game.ask("/rules 7 203 3"), "zone= build=true");

    // Grids: assembled, lifted and turned, edited, taken apart.
    game.place(seed, "core:stone");
    game.say("/lift 7 203 3");
    game.until("the grid", |g| {
        g.w.grid_ids().len() == 1 && events(g).contains(&b'a')
    });
    assert_eq!(game.w.block_at(seed), Some(BlockStateId::AIR));
    let id = game.w.grid_ids()[0];
    game.say("/push");
    game.until("lifted and turned", |g| {
        g.w.grid_info(id).is_some_and(|i| {
            i.pose.position.y > 204.0 && i.pose.rotation.angle_between(glam::Quat::IDENTITY) > 0.05
        })
    });
    game.say("/widen");
    game.until("two blocks", |g| {
        g.w.grid_info(id).is_some_and(|i| i.blocks == 2)
    });
    game.say("/land");
    game.until("taken apart", |g| {
        g.w.grid_ids().is_empty() && events(g).contains(&b'd')
    });
    let profile = game.w.mod_profile();
    assert!(
        profile.iter().any(|l| l.contains("0 failed hooks")),
        "{profile:?}"
    );
}
