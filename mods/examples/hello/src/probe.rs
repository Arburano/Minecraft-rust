//! The server test mod (feature `probe`, T3-03): counts ticks, events and
//! messages in component state, changes blocks of its region and sends
//! messages to another column. With `probe-loop`, a system that never returns.

use alloc::{string::String, vec, vec::Vec};

use mod_sdk::engine::api::{components, types::*, world_access};
use mod_sdk::exports::engine::api::guest::{Guest, ModDecl, SystemDecl};

/// Component names; the counters are on entity 0, the region's own value.
const COUNTERS: [&str; 5] = [
    "probe:ticks",
    "probe:fifth",
    "probe:events",
    "probe:messages",
    "probe:joins",
];
const TICKS: usize = 0;
const FIFTH: usize = 1;
const EVENTS: usize = 2;
const MESSAGES: usize = 3;
const JOINS: usize = 4;

/// Where the mod keeps one stone block, and where it sends its messages.
const MARK: BlockPos = BlockPos { x: 3, y: 200, z: 3 };
const FAR: BlockPos = BlockPos {
    x: 1603,
    y: 200,
    z: 3,
};

fn id(counter: usize) -> u32 {
    // The same name always gives the same id.
    components::register(COUNTERS[counter], false).unwrap_or(u32::MAX)
}

fn add(counter: usize, n: u64) -> u64 {
    let component = id(counter);
    let old = components::get(component, &[0])
        .into_iter()
        .next()
        .flatten()
        .and_then(|bytes| bytes.try_into().ok())
        .map_or(0, u64::from_le_bytes);
    let new = old + n;
    let _ = components::set(component, &[(0, new.to_le_bytes().to_vec())]);
    new
}

/// Counts the joins of one player on its own entity.
fn visit(who: u64) {
    let component = components::register("probe:visits", false).unwrap_or(u32::MAX);
    let seen = components::get(component, &[who])
        .into_iter()
        .next()
        .flatten()
        .map_or(0, |b| b.first().copied().unwrap_or(0));
    let _ = components::set(component, &[(who, vec![seen + 1])]);
}

pub struct Probe;

impl Guest for Probe {
    fn init() -> ModDecl {
        for counter in 0..COUNTERS.len() {
            id(counter);
        }
        let _ = components::register("probe:visits", false);
        let system = |name: &str, phase, every| SystemDecl {
            name: name.into(),
            phase,
            reads: Vec::new(),
            writes: Vec::new(),
            every_n_ticks: every,
        };
        let mut systems = vec![
            system("tick", Phase::Simulate, 1),
            system("fifth", Phase::PostTick, 5),
        ];
        if cfg!(feature = "probe-loop") {
            systems.push(system("loop", Phase::PreTick, 1));
        }
        ModDecl {
            systems,
            subscribes: vec![
                EventKind::BlockBroken,
                EventKind::BlockPlaced,
                EventKind::PlayerJoined,
                EventKind::PlayerLeft,
                EventKind::Message,
            ],
        }
    }

    fn on_events(events: Vec<Event>) {
        for event in &events {
            match event {
                Event::Message(_) => add(MESSAGES, 1),
                Event::PlayerJoined(who) => {
                    visit(*who);
                    add(JOINS, 1)
                }
                _ => add(EVENTS, 1),
            };
        }
    }

    fn run_system(index: u32) {
        match index {
            0 => {
                add(TICKS, 1);
                if world_access::region_contains(MARK)
                    && let Ok(stone) = world_access::state_id("core:stone")
                    && world_access::get_blocks(&[MARK]).is_ok_and(|b| b[0] != stone)
                {
                    let _ = world_access::set_blocks(&[BlockChange {
                        pos: MARK,
                        state: stone,
                    }]);
                    world_access::send_to(FAR, &String::from("probe:marked"), &[1]);
                }
            }
            1 => {
                add(FIFTH, 1);
            }
            _ => loop {
                core::hint::spin_loop();
            },
        }
    }
}
