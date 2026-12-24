//! Private temporary dimensions per party (capability `instances`, T4-09,
//! `docs/architecture/instances.md`).
//!
//! A dimension definition with an `[instance]` table is a template: no world
//! of it runs at start. Creating an instance copies the template's columns
//! into `<world>/instances/<n>/` and starts a [`World`] over the copy;
//! removing it sends everyone back where they came from, stops the world and
//! deletes the folder. The node ([`crate::node::Node`]) owns the instance
//! worlds; [`InstanceControl`] is how the rest of the server (and mods,
//! stage 3) asks for them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossbeam_channel::{Sender, bounded};

use crate::game::{ToWorld, World};

/// The command offline servers accept in chat (development and tests):
/// `/instance <template>` creates one for the player and enters it,
/// `/instance leave` returns.
pub const INSTANCE_COMMAND: &str = "/instance";

/// The folder of the live instances inside a world. Emptied at start:
/// instances do not outlive the server.
pub const INSTANCES_DIR: &str = "instances";

/// How long a caller waits for the world thread.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Builds the world of one instance in the given folder (which does not
/// exist yet).
pub type InstanceFactory = Box<dyn Fn(&Path) -> Result<World, String> + Send>;

/// One template instances are made from.
pub struct InstanceTemplate {
    /// Most live instances of this template.
    pub limit: usize,
    /// Ticks an instance may stay without players before it is removed.
    pub idle_ticks: u64,
    /// Where a player arrives (`None`: at its x and z, high above ground).
    pub spawn: Option<[f64; 3]>,
    /// Builds an instance world.
    pub factory: InstanceFactory,
}

/// The templates and limits of a server.
#[derive(Default)]
pub struct InstanceHost {
    /// Templates by dimension id.
    pub templates: BTreeMap<String, InstanceTemplate>,
    /// Most live instances of all templates together.
    pub max: usize,
    /// `<world>/instances`.
    pub dir: PathBuf,
}

/// A live instance, as reported to callers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceInfo {
    /// Its id, unique while the server runs.
    pub id: u64,
    /// The template's dimension id.
    pub template: String,
    /// Player ids inside.
    pub players: Vec<String>,
}

/// A request to the node. Every one is answered on `reply`.
pub enum InstanceCommand {
    /// Makes an instance of `template` that `party` may enter (empty: anyone).
    Create {
        /// The template's dimension id.
        template: String,
        /// Allowed player ids.
        party: Vec<String>,
        /// The new instance's id.
        reply: Sender<Result<u64, String>>,
    },
    /// Moves a player into an instance, remembering where it was.
    Enter {
        /// The player.
        player: String,
        /// The instance.
        instance: u64,
        /// Outcome.
        reply: Sender<Result<(), String>>,
    },
    /// Returns a player from the instance it is in.
    Leave {
        /// The player.
        player: String,
        /// Outcome.
        reply: Sender<Result<(), String>>,
    },
    /// Returns everyone in the instance and drops it.
    Remove {
        /// The instance.
        instance: u64,
        /// Outcome.
        reply: Sender<Result<(), String>>,
    },
    /// The live instances.
    List {
        /// Outcome.
        reply: Sender<Vec<InstanceInfo>>,
    },
}

/// The instance API of a running server. Do not call it from the world
/// thread: each call waits for that thread's next tick.
#[derive(Clone)]
pub struct InstanceControl {
    tx: crossbeam_channel::Sender<ToWorld>,
}

impl InstanceControl {
    pub(crate) fn new(tx: crossbeam_channel::Sender<ToWorld>) -> Self {
        Self { tx }
    }

    fn ask<T>(&self, command: impl FnOnce(Sender<T>) -> InstanceCommand) -> Result<T, String> {
        let (reply, rx) = bounded(1);
        self.tx
            .send(ToWorld::Instance(command(reply)))
            .map_err(|_| "the server is stopping".to_owned())?;
        rx.recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| "the world thread did not answer".to_owned())
    }

    /// Creates an instance of `template` for `party` (player ids; empty:
    /// anyone may enter) and returns its id.
    pub fn create(&self, template: &str, party: &[String]) -> Result<u64, String> {
        let (template, party) = (template.to_owned(), party.to_vec());
        self.ask(|reply| InstanceCommand::Create {
            template,
            party,
            reply,
        })?
    }

    /// Moves a spawned player into an instance.
    pub fn enter(&self, player: &str, instance: u64) -> Result<(), String> {
        let player = player.to_owned();
        self.ask(|reply| InstanceCommand::Enter {
            player,
            instance,
            reply,
        })?
    }

    /// Returns a player to where it was before entering.
    pub fn leave(&self, player: &str) -> Result<(), String> {
        let player = player.to_owned();
        self.ask(|reply| InstanceCommand::Leave { player, reply })?
    }

    /// Returns everyone inside and drops the instance.
    pub fn remove(&self, instance: u64) -> Result<(), String> {
        self.ask(|reply| InstanceCommand::Remove { instance, reply })?
    }

    /// The live instances, oldest first.
    pub fn list(&self) -> Result<Vec<InstanceInfo>, String> {
        self.ask(|reply| InstanceCommand::List { reply })
    }
}

/// Copies a template's column store (plain files and folders only; links are
/// skipped, so a template cannot point outside itself).
pub fn copy_template(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_template(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
