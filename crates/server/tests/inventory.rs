//! T1-58: game modes and the server-owned inventory on the real world.
//!
//! In survival, digging gives the block's drop and placing uses an item of
//! the slot; an empty slot places nothing and the inventory screen cannot
//! conjure items. Switching to creative allows any item and gives no drops.
//! Mode and items are saved with the player.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec3;
use protocol::{InventoryAction, ServerEvent, WireStack};
use server::game::{Edit, GameModeRules, ToConn, ToWorld, World, WorldSetup};
use server::storage::Storage;
use sim::inventory::{GameMode, ItemStack};
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::coords::BlockPos;
use world::storage::WorldStore;
use world::{Registry, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("server-inventory-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn world(dir: &std::path::Path) -> (World, Arc<Registry>) {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let registry = Arc::new(
        mods.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    );
    let gen_src = mods.read("worldgen/overworld.toml").expect("gen");
    let ctx = Arc::new(GenContext::new(
        7,
        WorldgenConfig::from_toml(&gen_src, &registry).expect("gen"),
        WorldBounds::default(),
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
        .expect("physics");
    let store = WorldStore::open(dir, &registry, WorldBounds::default()).expect("store");
    let storage = Storage::start(store, Arc::clone(&registry), 0).expect("storage");
    let mut w = World::new(
        WorldSetup {
            registry: Arc::clone(&registry),
            context: ctx,
            physics,
            dir: dir.to_path_buf(),
            view_distance: 4,
            sim_distance: 3,
            threads: 2,
            region_threads: 1,
            entity_limits: Default::default(),
            subsystems: Default::default(),
            dimension: (0, world::dimension::OVERWORLD.to_owned()),
        },
        storage,
    )
    .expect("world");
    w.set_game_modes(GameModeRules {
        default: GameMode::Survival,
        allow_switch: true,
    });
    (w, registry)
}

struct Game {
    w: World,
    tx: crossbeam_channel::Sender<ToWorld>,
    inbox: crossbeam_channel::Receiver<ToWorld>,
    rx: UnboundedReceiver<ToConn>,
    acks: Vec<(u32, bool)>,
    /// The last `ServerEvent::Inventory` (ack, slots) and game mode seen.
    inventory: Option<(u32, Vec<WireStack>)>,
    mode: Option<u8>,
    seq: u32,
}

const ID: &str = "steve";

impl Game {
    fn new(w: World) -> Self {
        let (tx, inbox) = crossbeam_channel::unbounded();
        let (out, rx) = unbounded_channel();
        tx.send(ToWorld::Join {
            id: ID.into(),
            name: ID.into(),
            out,
        })
        .expect("join");
        let mut g = Self {
            w,
            tx,
            inbox,
            rx,
            acks: Vec::new(),
            inventory: None,
            mode: None,
            seq: 0,
        };
        let start = Instant::now();
        while g.inventory.is_none() {
            assert!(start.elapsed() < Duration::from_secs(60), "spawn");
            g.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..40 {
            g.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        g
    }

    fn tick(&mut self) {
        self.w.tick(&self.inbox);
        while let Ok(m) = self.rx.try_recv() {
            match m {
                ToConn::Event(ServerEvent::BlockAck { seq, accepted }) => {
                    self.acks.push((seq, accepted));
                }
                ToConn::Event(ServerEvent::Inventory { ack, slots }) => {
                    self.inventory = Some((ack, slots));
                }
                ToConn::Event(ServerEvent::GameMode { mode }) => self.mode = Some(mode),
                _ => {}
            }
        }
    }

    /// Sends an edit; whether the server accepted it (inventory changes
    /// have no ack: `true`).
    fn edit(&mut self, pos: BlockPos, edit: Edit) -> bool {
        self.seq += 1;
        let seq = self.seq;
        self.tx
            .send(ToWorld::Edit {
                id: ID.into(),
                seq,
                dimension: 0,
                pos,
                edit,
                allowed: true,
            })
            .expect("edit");
        self.tick();
        assert_eq!(
            self.inventory.as_ref().map(|i| i.0),
            Some(seq),
            "every edit is acknowledged with the inventory"
        );
        matches!(edit, Edit::Inventory(_))
            || self
                .acks
                .iter()
                .rev()
                .find(|a| a.0 == seq)
                .is_some_and(|a| a.1)
    }

    fn items(&self) -> (GameMode, sim::inventory::Inventory) {
        self.w.player_items(ID).expect("player")
    }

    fn feet(&self) -> DVec3 {
        self.w.player_pos(ID).expect("player")
    }
}

fn below(p: DVec3) -> BlockPos {
    BlockPos {
        x: p.x.floor() as i32,
        y: p.y.floor() as i32 - 1,
        z: p.z.floor() as i32,
    }
}

#[test]
fn survival_digs_drops_and_uses_items_and_creative_is_free() {
    let dir = temp("rules");
    let (w, registry) = world(&dir);
    let mut g = Game::new(w);
    assert_eq!(g.mode, Some(GameMode::Survival.to_wire()));
    let (mode, inv) = g.items();
    assert_eq!(mode, GameMode::Survival);
    assert!(inv.is_empty());

    // Digging the block under the feet gives its drop (grass gives dirt).
    let cell = below(g.feet());
    let dug = g.w.block_at(cell).expect("loaded");
    let drop = registry.drop_of(dug).expect("the ground drops something");
    assert!(g.edit(cell, Edit::Dig));
    let (_, inv) = g.items();
    assert_eq!(
        inv.get(0),
        Some(ItemStack {
            item: drop,
            count: 1
        })
    );
    let wire = g.inventory.as_ref().expect("sent").1[0];
    assert_eq!((wire.state, wire.count), (drop.0, 1));

    // An empty slot places nothing; the slot holding the item places it.
    let stone = registry.state_id("core:stone").expect("stone");
    assert!(!g.edit(cell, Edit::Place(stone.0, 1)));
    assert!(
        !g.edit(cell, Edit::Place(stone.0, 0)),
        "slot 0 holds another item"
    );
    assert!(g.edit(cell, Edit::Place(drop.0, 0)));
    assert!(g.items().1.is_empty(), "the item was used");
    assert_eq!(g.w.block_at(cell), Some(drop));

    // Survival may not conjure items, nor switch the slot of nothing.
    let set = Edit::Inventory(InventoryAction::Set {
        slot: 4,
        stack: WireStack {
            state: stone.0,
            count: 64,
        },
    });
    g.edit(cell, set);
    assert!(g.items().1.is_empty());

    // Creative: the screen sets any item, placing uses none, digging
    // gives nothing.
    g.tx.send(ToWorld::SetGameMode {
        id: ID.into(),
        mode: GameMode::Creative,
    })
    .expect("mode");
    g.tick();
    assert_eq!(g.mode, Some(GameMode::Creative.to_wire()));
    g.edit(cell, set);
    assert_eq!(
        g.items().1.get(4),
        Some(ItemStack {
            item: stone,
            count: 64
        })
    );
    let water = registry.state_id("core:water").expect("water");
    g.edit(
        cell,
        Edit::Inventory(InventoryAction::Set {
            slot: 5,
            stack: WireStack {
                state: water.0,
                count: 1,
            },
        }),
    );
    assert_eq!(g.items().1.get(5), None, "water is not an item");
    assert!(g.edit(cell, Edit::Dig));
    assert!(g.edit(cell, Edit::Place(stone.0, 4)));
    assert!(g.edit(cell, Edit::Dig));
    let (_, inv) = g.items();
    assert_eq!(inv.count_of(stone), 64, "creative used none");
    assert_eq!(inv.count_of(drop), 0, "creative digging drops nothing");

    // Moves: half the stack to the main inventory.
    g.edit(
        cell,
        Edit::Inventory(InventoryAction::Move {
            from: 4,
            to: 20,
            count: 32,
        }),
    );
    let (_, inv) = g.items();
    assert_eq!(inv.get(4).map(|s| s.count), Some(32));
    assert_eq!(inv.get(20).map(|s| s.count), Some(32));

    // Saved with the player.
    g.w.autosave_now();
    let saved = server::players::load(&dir, ID).expect("saved");
    assert_eq!(saved.game_mode.as_deref(), Some("creative"));
    assert_eq!(saved.inventory.len(), 2);
    assert!(
        saved
            .inventory
            .iter()
            .all(|s| s.item == "core:stone" && s.count == 32)
    );
    std::mem::drop(g);
    let _ = std::fs::remove_dir_all(&dir);
}
