//! The previous major of `engine:api` (0.1): its frozen contract is in
//! `wit/v0.1`, and a component built against it is linked to the same host
//! state as a current one. Its interfaces are a subset of 0.2 with identical
//! types, so every import forwards.

use crate::bindings::engine::api as current;
use crate::state::HostState;
use crate::{ApiError, BlockChange, BlockPos};

#[allow(missing_docs)]
pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit/v0.1",
        world: "mod-world",
        imports: { default: trappable },
        with: {
            "engine:api/types": crate::bindings::engine::api::types,
        },
    });
}

pub(crate) mod message_bindings {
    wasmtime::component::bindgen!({
        path: "../../wit/v0.1",
        world: "message-world",
    });
}

use bindings::engine::api::{components, host_log, world_access};

impl world_access::Host for HostState {
    fn get_blocks(
        &mut self,
        positions: Vec<BlockPos>,
    ) -> wasmtime::Result<Result<Vec<u16>, ApiError>> {
        current::world_access::Host::get_blocks(self, positions)
    }

    fn set_blocks(&mut self, changes: Vec<BlockChange>) -> wasmtime::Result<Result<(), ApiError>> {
        current::world_access::Host::set_blocks(self, changes)
    }

    fn state_id(&mut self, name: String) -> wasmtime::Result<Result<u16, ApiError>> {
        current::world_access::Host::state_id(self, name)
    }

    fn region_contains(&mut self, pos: BlockPos) -> wasmtime::Result<bool> {
        current::world_access::Host::region_contains(self, pos)
    }

    fn send_to(
        &mut self,
        pos: BlockPos,
        channel: String,
        payload: Vec<u8>,
    ) -> wasmtime::Result<()> {
        current::world_access::Host::send_to(self, pos, channel, payload)
    }
}

impl components::Host for HostState {
    fn register(
        &mut self,
        name: String,
        replicate: bool,
    ) -> wasmtime::Result<Result<u32, ApiError>> {
        current::components::Host::register(self, name, replicate)
    }

    fn get(
        &mut self,
        component: u32,
        entities: Vec<u64>,
    ) -> wasmtime::Result<Vec<Option<Vec<u8>>>> {
        current::components::Host::get(self, component, entities)
    }

    fn set(
        &mut self,
        component: u32,
        values: Vec<(u64, Vec<u8>)>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        current::components::Host::set(self, component, values)
    }

    fn query(&mut self, component: u32) -> wasmtime::Result<Vec<u64>> {
        current::components::Host::query(self, component)
    }
}

impl host_log::Host for HostState {
    fn log(&mut self, level: host_log::Level, message: String) -> wasmtime::Result<()> {
        let level = match level {
            host_log::Level::Trace => current::host_log::Level::Trace,
            host_log::Level::Debug => current::host_log::Level::Debug,
            host_log::Level::Info => current::host_log::Level::Info,
            host_log::Level::Warn => current::host_log::Level::Warn,
            host_log::Level::Error => current::host_log::Level::Error,
        };
        current::host_log::Host::log(self, level, message)
    }
}
