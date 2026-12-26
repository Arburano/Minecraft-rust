//! What a hook asks the server to do besides writing blocks and component
//! values (engine:api 0.2), and what the server lends it to read.
//!
//! Effects are staged with the rest of the hook's writes and handed over only
//! when the hook returns in time.

use std::any::Any;

use world::zones::ZoneDef;

/// A request of a committed hook.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// `commands.reply`: a chat line to the player with this entity id.
    Reply {
        /// The player.
        player: u64,
        /// The line.
        text: String,
    },
    /// `zones.define`, checked and in the mod's namespace.
    DefineZone(ZoneDef),
    /// `zones.remove`.
    RemoveZone(String),
    /// `grids.apply-forces`, one force.
    Force {
        /// The grid.
        grid: u64,
        /// Grid coordinates.
        at: [f32; 3],
        /// Newtons, world axes.
        force: [f32; 3],
    },
    /// `grids.apply-torques`, one torque in world axes.
    Torque {
        /// The grid.
        grid: u64,
        /// The torque.
        torque: [f32; 3],
    },
    /// `grids.set-blocks`: local positions and states.
    SetGridBlocks {
        /// The grid.
        grid: u64,
        /// What to set.
        changes: Vec<([i32; 3], u16)>,
    },
    /// `grids.assemble`.
    Assemble {
        /// The seed block in the world.
        seed: [i32; 3],
        /// States that hold together; empty means every solid block.
        glue: Vec<u16>,
    },
    /// `grids.disassemble`.
    Disassemble(u64),
}

/// The state of a grid as a mod sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GridView {
    /// World position of the local origin.
    pub position: [f64; 3],
    /// Orientation, `x, y, z, w`.
    pub rotation: [f32; 4],
    /// Linear velocity.
    pub velocity: [f32; 3],
    /// Angular velocity.
    pub angular_velocity: [f32; 3],
    /// Non-air blocks.
    pub blocks: u32,
    /// Not simulated at the moment.
    pub asleep: bool,
}

/// The grids of the region that is ticking, lent to the host for the hooks.
pub trait GridAccess: Send {
    /// The grid ids, ascending.
    fn ids(&self) -> Vec<u64>;
    /// One grid, if this region has it.
    fn state(&self, grid: u64) -> Option<GridView>;
    /// The block state at a local position; `None` if there is no such grid.
    fn block(&self, grid: u64, local: [i32; 3]) -> Option<u16>;
    /// For the owner of the grids to get them back.
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// A chat command a mod declared in `init`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandDecl {
    /// Without the slash.
    pub name: String,
    /// One line of help.
    pub help: String,
}

/// Whether `name` can be a command: `[a-z0-9_]`, 1 to 32 characters.
#[must_use]
pub fn valid_command_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
