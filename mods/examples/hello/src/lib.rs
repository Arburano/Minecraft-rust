//! Example component exercising batched events and transactional block writes.

#![cfg_attr(target_arch = "wasm32", no_std)]

#[cfg(target_arch = "wasm32")]
mod allocator;

#[cfg(all(target_arch = "wasm32", feature = "probe"))]
extern crate alloc;

#[cfg(all(target_arch = "wasm32", feature = "probe"))]
mod probe;

#[cfg(all(target_arch = "wasm32", feature = "world-probe"))]
mod world_probe;

#[cfg(target_arch = "wasm32")]
mod guest {
    extern crate alloc;
    #[cfg(feature = "batched-messages")]
    use alloc::string::String;
    use alloc::{vec, vec::Vec};

    #[global_allocator]
    static ALLOCATOR: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
        core::arch::wasm32::unreachable()
    }
    use mod_sdk::engine::api::{components, host_log, types::*, world_access};
    use mod_sdk::exports::engine::api::guest::{Guest, ModDecl, SystemDecl};

    #[cfg_attr(any(feature = "probe", feature = "world-probe"), allow(dead_code))]
    struct Hello;

    #[cfg(feature = "batched-messages")]
    impl mod_sdk::messages::Guest for Hello {
        fn on_messages(channels: Vec<String>, headers: Vec<u32>, payload: Vec<u8>) {
            let count = mod_sdk::messages::iter(&channels, &headers, &payload)
                .fold(0u64, |sum, (channel, bytes)| {
                    sum + channel.len() as u64 + bytes.len() as u64
                });
            let _ = components::set(0, &[(0, count.to_le_bytes().to_vec())]);
        }
    }

    #[cfg_attr(any(feature = "probe", feature = "world-probe"), allow(dead_code))]
    fn changes(state: u16) -> Vec<BlockChange> {
        (0..4_000)
            .map(|i| BlockChange {
                pos: BlockPos {
                    x: i % 16,
                    y: i / 256,
                    z: (i / 16) % 16,
                },
                state,
            })
            .collect()
    }

    impl Guest for Hello {
        fn init() -> ModDecl {
            let _ = components::register("hello:events", false);
            ModDecl {
                systems: [
                    "empty",
                    "set-blocks",
                    "interrupted",
                    "trap",
                    "invalid",
                    "replace-blocks",
                    "hog-memory",
                ]
                .into_iter()
                .map(|name| SystemDecl {
                    name: name.into(),
                    phase: Phase::Simulate,
                    reads: Vec::new(),
                    writes: Vec::new(),
                    every_n_ticks: 1,
                })
                .collect(),
                subscribes: vec![EventKind::Message],
            }
        }

        fn on_events(events: Vec<Event>) {
            let count = events.iter().fold(0u64, |sum, event| {
                sum + match event {
                    Event::Message((channel, payload)) => {
                        channel.len() as u64 + payload.len() as u64
                    }
                    _ => 1,
                }
            });
            let _ = components::set(0, &[(0, count.to_le_bytes().to_vec())]);
        }

        fn run_system(index: u32) {
            match index {
                0 => {}
                1 => {
                    let _ = world_access::set_blocks(&changes(1));
                }
                2 => {
                    let _ = world_access::set_blocks(&changes(1));
                    loop {
                        core::hint::spin_loop();
                    }
                }
                3 => {
                    let _ = world_access::set_blocks(&changes(1));
                    panic!("intentional example trap");
                }
                4 => {
                    let _ = world_access::set_blocks(&changes(1));
                    let invalid = BlockChange {
                        pos: BlockPos { x: 16, y: 0, z: 0 },
                        state: 1,
                    };
                    if world_access::set_blocks(&[invalid]).is_err() {
                        host_log::log(host_log::Level::Debug, "out-of-region batch rejected");
                    }
                }
                5 => {
                    let _ = world_access::set_blocks(&changes(2));
                }
                6 => {
                    // 40 MiB: more than the default memory limit of a mod. The
                    // block change is staged first, to be discarded.
                    let _ = world_access::set_blocks(&changes(1));
                    let hog = vec![1u8; 40 * 1024 * 1024];
                    core::hint::black_box(&hog);
                }
                _ => {}
            }
        }
    }

    #[cfg(not(any(feature = "probe", feature = "world-probe")))]
    mod_sdk::export!(Hello with_types_in mod_sdk);
    #[cfg(all(
        feature = "batched-messages",
        not(any(feature = "probe", feature = "world-probe"))
    ))]
    mod_sdk::messages::export_messages!(Hello with_types_in mod_sdk::messages);
    #[cfg(feature = "probe")]
    use crate::probe::Probe;
    #[cfg(feature = "probe")]
    mod_sdk::export!(Probe with_types_in mod_sdk);
    #[cfg(feature = "world-probe")]
    use crate::world_probe::WorldProbe;
    #[cfg(feature = "world-probe")]
    mod_sdk::export!(WorldProbe with_types_in mod_sdk);
    #[cfg(feature = "world-probe")]
    mod_sdk::command_exports::export_commands!(
        WorldProbe with_types_in mod_sdk::command_exports
    );
    #[cfg(feature = "world-probe")]
    mod_sdk::grid_exports::export_grid_events!(WorldProbe with_types_in mod_sdk::grid_exports);
}
