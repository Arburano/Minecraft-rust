//! The mod SDK: what a mod author writes against (`docs/modding/writing-mods.md`).
//!
//! A mod is a `no_std` `cdylib` for `wasm32-wasip2` that depends on this crate
//! under the name `engine_mod_sdk` and marks its setup function with
//! [`mod_init`](prelude::mod_init). [`app`] has the typed API (components,
//! systems, events); [`engine`] the raw bindings of the `engine:api` 0.2
//! contract, for what the typed API does not wrap (zones, grids).

#![no_std]

extern crate alloc;
extern crate self as engine_mod_sdk;

pub mod app;
pub mod data;

#[allow(missing_docs)]
mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "mod-world",
        pub_export_macro: true,
    });
}

pub use bindings::*;

/// The imports and derives a mod normally needs.
pub mod prelude {
    pub use crate::app::{
        BlockBroken, BlockPlaced, Command, Component as _, Entity, EntityDamaged, Message, ModApp,
        Mut, PlayerJoined, PlayerLeft, Query, Region,
    };
    pub use crate::engine::api::types::{BlockPos, Phase};
    pub use mod_sdk_macros::{Component, mod_init};
}

/// The optional `guest-commands` export: chat commands a player ran.
pub mod command_exports {
    mod generated {
        #![allow(missing_docs)]
        wit_bindgen::generate!({
            path: "../../wit",
            world: "command-world",
            pub_export_macro: true,
            export_macro_name: "export_commands",
        });
    }

    pub use generated::exports::engine::api::guest_commands::Guest;
    pub use generated::*;
}

/// The optional `guest-grids` export: grid events. Exporting it needs the
/// `moving_grids` capability.
pub mod grid_exports {
    mod generated {
        #![allow(missing_docs)]
        wit_bindgen::generate!({
            path: "../../wit",
            world: "grid-world",
            pub_export_macro: true,
            export_macro_name: "export_grid_events",
            with: {
                "engine:api/types@0.2.0": crate::engine::api::types,
                "engine:api/grids@0.2.0": crate::engine::api::grids,
            },
        });
    }

    pub use generated::exports::engine::api::guest_grids::Guest;
    pub use generated::*;
}

/// What the macros' generated code uses; not an API.
#[doc(hidden)]
pub mod __rt {
    pub use alloc::string::String;
    pub use alloc::vec::Vec;
    #[cfg(target_arch = "wasm32")]
    pub use dlmalloc::GlobalDlmalloc;
}

/// Turns a `fn(&mut ModApp)` into the component's exports, with the global
/// allocator and panic handler of a `no_std` guest. `#[mod_init]` calls it.
///
/// `cabi_realloc` is not included: it needs `unsafe`, which ADR-0012 allows in
/// one module only (`mods/examples/hello/src/allocator.rs`); the mod includes
/// that module. ADR-0026 (proposed) would move it here.
#[macro_export]
macro_rules! __export_mod {
    ($init:ident) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[global_allocator]
            static ALLOCATOR: $crate::__rt::GlobalDlmalloc = $crate::__rt::GlobalDlmalloc;

            #[panic_handler]
            fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
                core::arch::wasm32::unreachable()
            }

            struct Glue;

            impl $crate::exports::engine::api::guest::Guest for Glue {
                fn init() -> $crate::exports::engine::api::guest::ModDecl {
                    $crate::app::run_init($init)
                }

                fn on_events(events: $crate::__rt::Vec<$crate::engine::api::types::Event>) {
                    $crate::app::dispatch(&events);
                }

                fn run_system(index: u32) {
                    $crate::app::run_system(index);
                }
            }

            impl $crate::messages::Guest for Glue {
                fn on_messages(
                    channels: $crate::__rt::Vec<$crate::__rt::String>,
                    headers: $crate::__rt::Vec<u32>,
                    payload: $crate::__rt::Vec<u8>,
                ) {
                    $crate::app::dispatch_messages(&channels, &headers, &payload);
                }
            }

            impl $crate::command_exports::Guest for Glue {
                fn on_command(player: u64, name: $crate::__rt::String, args: $crate::__rt::String) {
                    $crate::app::run_command(player, &name, &args);
                }
            }

    $crate::export!(Glue with_types_in $crate);
    $crate::messages::export_messages!(Glue with_types_in $crate::messages);
    $crate::command_exports::export_commands!(Glue with_types_in $crate::command_exports);
        };
    };
    ($init:ident, grids) => {
        $crate::__export_mod!($init);
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            struct Grids;

            impl $crate::grid_exports::Guest for Grids {
                fn on_grid_events(
                    events: $crate::__rt::Vec<$crate::engine::api::grids::GridEvent>,
                ) {
                    $crate::app::dispatch_grid_events(&events);
                }
            }

    $crate::grid_exports::export_grid_events!(Grids with_types_in $crate::grid_exports);
        };
    };
}

/// The optional `guest-messages` export (engine:api 0.1.1): `message` events
/// delivered in bulk. A mod implements [`messages::Guest`] next to the main
/// `Guest` trait and calls `export_messages!` next to `export!`.
pub mod messages {
    mod generated {
        #![allow(missing_docs)]
        wit_bindgen::generate!({
            path: "../../wit",
            world: "message-world",
            pub_export_macro: true,
            export_macro_name: "export_messages",
        });
    }

    pub use generated::exports::engine::api::guest_messages::Guest;
    pub use generated::*;

    /// Splits the arguments of `on-messages` into `(channel, payload)` pairs,
    /// in order. Stops at the first malformed header.
    pub fn iter<'a, C: AsRef<str>>(
        channels: &'a [C],
        headers: &'a [u32],
        payload: &'a [u8],
    ) -> impl Iterator<Item = (&'a str, &'a [u8])> {
        let mut start = 0;
        headers.chunks_exact(2).map_while(move |header| {
            let channel = channels.get(header[0] as usize)?;
            let end = header[1] as usize;
            let bytes = payload.get(start..end)?;
            start = end;
            Some((channel.as_ref(), bytes))
        })
    }
}
