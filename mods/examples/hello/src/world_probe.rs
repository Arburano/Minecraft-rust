//! The test mod of the interfaces engine:api 0.2 gates (T3-04,
//! `crates/server/tests/world_api.rs`): chat commands drive zones and grids,
//! and grid events are recorded in a component.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mod_sdk::command_exports::Guest as Commands;
use mod_sdk::engine::api::types::{BlockChange, BlockPos, Event, Phase};
use mod_sdk::engine::api::{commands, components, grids, world_access, zones};
use mod_sdk::exports::engine::api::guest::{Guest, ModDecl, SystemDecl};
use mod_sdk::grid_exports::Guest as GridEvents;

pub struct WorldProbe;

/// The id of a component (registering again gives the same one).
fn component(name: &str) -> u32 {
    components::register(name, false).unwrap_or(u32::MAX)
}

fn pushing() -> bool {
    let value = components::get(component("world_probe:push"), &[0]);
    value.first().is_some_and(Option::is_some)
}

/// `x y z` as a position.
fn position(args: &str) -> BlockPos {
    let mut n = args.split_whitespace().map(|w| w.parse().unwrap_or(0));
    BlockPos {
        x: n.next().unwrap_or(0),
        y: n.next().unwrap_or(0),
        z: n.next().unwrap_or(0),
    }
}

impl Guest for WorldProbe {
    fn init() -> ModDecl {
        component("world_probe:push");
        component("world_probe:events");
        for name in ["lift", "push", "widen", "land", "zone", "unzone", "rules"] {
            let _ = commands::register(name, "test");
        }
        ModDecl {
            systems: [SystemDecl {
                name: "push".into(),
                phase: Phase::PreTick,
                reads: Vec::new(),
                writes: Vec::new(),
                every_n_ticks: 1,
            }]
            .into(),
            subscribes: Vec::new(),
        }
    }

    fn on_events(_events: Vec<Event>) {}

    fn run_system(_index: u32) {
        if !pushing() {
            return;
        }
        let ids = grids::list_grids();
        let mut forces = Vec::new();
        let mut torques = Vec::new();
        for (id, state) in ids.iter().zip(grids::state(&ids)) {
            let Some(state) = state else { continue };
            forces.push(grids::Force {
                grid: *id,
                at: grids::Vec3 {
                    x: 0.5,
                    y: 0.5,
                    z: 0.5,
                },
                force: grids::Vec3 {
                    x: 0.0,
                    y: 60_000.0 * state.blocks as f32,
                    z: 0.0,
                },
            });
            torques.push((
                *id,
                grids::Vec3 {
                    x: 0.0,
                    y: 4_000.0,
                    z: 0.0,
                },
            ));
        }
        let _ = grids::apply_forces(&forces);
        let _ = grids::apply_torques(&torques);
    }
}

impl Commands for WorldProbe {
    fn on_command(player: u64, name: String, args: String) {
        let reply = |text: &str| {
            let _ = commands::reply(player, text);
        };
        match name.as_str() {
            "lift" => {
                let _ = grids::assemble(position(&args), &[]);
            }
            "push" => {
                let _ = components::set(component("world_probe:push"), &[(0, [1].into())]);
            }
            "widen" => {
                let Ok(stone) = world_access::state_id("core:stone") else {
                    return;
                };
                for id in grids::list_grids() {
                    let pos = BlockPos { x: 1, y: 0, z: 0 };
                    let _ = grids::set_blocks(id, &[BlockChange { pos, state: stone }]);
                }
            }
            "land" => {
                for id in grids::list_grids() {
                    let _ = grids::disassemble(id);
                }
            }
            "zone" => {
                let p = position(&args);
                let _ = zones::define(&zones::ZoneDef {
                    id: "world_probe:area".into(),
                    name: "Area".into(),
                    priority: 5,
                    difficulty: 0,
                    areas: [zones::Area {
                        x: (p.x, p.x + 15),
                        z: (p.z, p.z + 15),
                        y: None,
                    }]
                    .into(),
                    members: Vec::new(),
                    build: Some(false),
                    entry: None,
                    pvp: None,
                    spawns: None,
                });
            }
            "unzone" => {
                let _ = zones::remove("world_probe:area");
            }
            "rules" => {
                for rules in zones::at(&[position(&args)]) {
                    let zone = rules.zone.unwrap_or_default();
                    reply(&format!("zone={zone} build={}", rules.build));
                }
            }
            _ => {}
        }
    }
}

impl GridEvents for WorldProbe {
    fn on_grid_events(events: Vec<grids::GridEvent>) {
        let id = component("world_probe:events");
        let mut seen = components::get(id, &[0])
            .pop()
            .flatten()
            .unwrap_or_default();
        seen.extend(events.iter().map(|event| match event {
            grids::GridEvent::Assembled(_) => b'a',
            grids::GridEvent::AssemblyFailed(_) => b'A',
            grids::GridEvent::Disassembled(_) => b'd',
            grids::GridEvent::Refused(_) => b'r',
            grids::GridEvent::Split(_) => b's',
            grids::GridEvent::Impact(_) => b'i',
            grids::GridEvent::Sleep(_) => b'z',
            grids::GridEvent::Wake(_) => b'w',
        }));
        let _ = components::set(id, &[(0, seen)]);
    }
}
