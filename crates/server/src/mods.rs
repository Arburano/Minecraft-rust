//! The server's mods (T3-03, `docs/modding/wasm-api.md` "In the server").
//!
//! One [`ModRuntime`] serves every world of the server. It keeps one set of
//! instances per region thread in a bounded channel: a region takes a set for
//! its tick and puts it back, so the path of a tick has no lock. Worlds tick
//! one after another, so the sets of the overworld's threads are enough.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use engine_core::Tick;
use modhost::{
    Error, Event, GridEvent, HookOutcome, HostConfig, LoadedMods, ModData, ModHost, ModSpec,
    Record, WorkerMods,
};
use world::{ColumnPos, ModSet};

/// Ticks between two "over budget" lines of one mod.
const WARNING_GAP: u64 = 200;
/// First bytes of a mod data file: the format and its version.
const DATA_MAGIC: &[u8] = b"MODDATA2";
/// The format before block values (read only).
const DATA_MAGIC_V1: &[u8] = b"MODDATA1";

/// What travels from one region tick to the next.
pub enum Mail {
    /// A typed event.
    Event(Event),
    /// A `send-to` message: channel and payload.
    Message(String, Vec<u8>),
    /// A chat command of a mod (`engine:api/commands`).
    Command {
        /// The player's entity id.
        player: u64,
        /// Without the slash.
        name: String,
        /// The rest of the line.
        args: String,
    },
    /// Something that happened to a grid (`engine:api/grids`).
    Grid(GridEvent),
}

/// Command names the server keeps for itself; a mod cannot take them.
pub const RESERVED_COMMANDS: [&str; 5] = ["dimension", "grids", "instance", "mods", "profile"];

/// The loaded mods of a server and their instances.
pub struct ModRuntime {
    ids: Vec<String>,
    specs: Vec<ModSpec>,
    workers: (Sender<Box<WorkerMods>>, Receiver<Box<WorkerMods>>),
    count: usize,
    /// Node ticks, so that failure windows do not depend on a world's age.
    tick: AtomicU64,
    /// Per mod: the tick of its last over-budget line.
    warned: Vec<AtomicU64>,
    requests: (Sender<Option<String>>, Receiver<Option<String>>),
    reloaded: (Sender<LoadedMods>, Receiver<LoadedMods>),
    reloading: AtomicBool,
}

impl ModRuntime {
    /// Loads the server mods of a build, with instances for `workers` threads.
    /// `None` if no mod has server code. `cache_dir` receives compiled native
    /// code: a folder only the server writes, never inside a world or a mod.
    pub fn load(
        mods: &ModSet,
        workers: usize,
        cache_dir: Option<PathBuf>,
    ) -> Result<Option<Self>, Error> {
        Self::with_config(
            mods,
            HostConfig {
                cache_dir,
                workers: workers.max(1),
                ..HostConfig::default()
            },
        )
    }

    /// [`ModRuntime::load`] with other limits.
    pub fn with_config(mods: &ModSet, mut config: HostConfig) -> Result<Option<Self>, Error> {
        let specs = ModSpec::server_mods(mods);
        if specs.is_empty() {
            return Ok(None);
        }
        // One set of instances per region thread; the pool holds no more than
        // the build needs.
        let count = config.workers.clamp(1, 128);
        config.max_mods = config.max_mods.min(specs.len());
        let loaded = ModHost::with_config(config)?.load_mods(&specs)?;
        let runtime = Self {
            ids: specs.iter().map(|s| s.id.clone()).collect(),
            warned: specs.iter().map(|_| AtomicU64::new(0)).collect(),
            specs,
            workers: bounded(count),
            count,
            tick: AtomicU64::new(0),
            requests: unbounded(),
            reloaded: unbounded(),
            reloading: AtomicBool::new(false),
        };
        for _ in 0..count {
            let mut worker = Box::new(loaded.worker());
            for (index, outcome) in worker.instantiate_all() {
                runtime.report(index, &outcome);
            }
            runtime.give_back(worker);
        }
        Ok(Some(runtime))
    }

    /// Mod ids, in load order.
    #[must_use]
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// Whether a loaded, enabled mod declared the chat command `name`.
    pub(crate) fn has_command(&self, name: &str) -> bool {
        if RESERVED_COMMANDS.contains(&name) {
            return false;
        }
        let Some(worker) = self.take() else {
            return false;
        };
        let mods = worker.mods();
        let found = (0..mods.len())
            .any(|i| !mods.is_disabled(i) && mods.commands(i).iter().any(|c| c.name == name));
        self.give_back(worker);
        found
    }

    /// A set of instances for one region tick; give it back after.
    pub(crate) fn take(&self) -> Option<Box<WorkerMods>> {
        let mut worker = self.workers.1.try_recv().ok()?;
        worker.begin_region_tick(Tick(self.tick.load(Ordering::Relaxed)));
        Some(worker)
    }

    pub(crate) fn give_back(&self, worker: Box<WorkerMods>) {
        // Never full: there are as many places as sets.
        let _ = self.workers.0.try_send(worker);
    }

    /// Prints what a hook's outcome asks the operator to know.
    pub(crate) fn report(&self, index: usize, outcome: &HookOutcome) {
        let id = self.ids.get(index).map_or("?", String::as_str);
        match outcome {
            HookOutcome::Ran {
                over_budget: Some(spent),
                ..
            } => {
                let now = self.tick.load(Ordering::Relaxed) + 1;
                if let Some(last) = self.warned.get(index) {
                    let before = last.load(Ordering::Relaxed);
                    if before == 0 || now.saturating_sub(before) >= WARNING_GAP {
                        last.store(now, Ordering::Relaxed);
                        eprintln!("server: mod {id} is over its tick budget: {spent:?}");
                    }
                }
            }
            HookOutcome::Failed { error, disabled } => {
                eprintln!("server: mod {id} failed: {error}");
                if let Some(message) = disabled {
                    eprintln!("server: {message}");
                }
            }
            _ => {}
        }
    }

    /// Asks for the component files to be compiled again: of one mod, or of
    /// all. It happens off the tick; the new code runs from a later tick.
    pub fn request_reload(&self, id: Option<String>) {
        let _ = self.requests.0.send(id);
    }

    /// Once per tick, between region ticks: counts the tick, starts a
    /// requested reload and installs a finished one.
    pub(crate) fn poll(self: &Arc<Self>) {
        self.tick.fetch_add(1, Ordering::Relaxed);
        if let Ok(loaded) = self.reloaded.1.try_recv() {
            for _ in 0..self.count {
                let Ok(mut worker) = self.workers.1.try_recv() else {
                    break;
                };
                worker.replace(loaded.clone());
                for (index, outcome) in worker.instantiate_all() {
                    self.report(index, &outcome);
                }
                self.give_back(worker);
            }
            self.reloading.store(false, Ordering::Release);
            println!("server: mods reloaded");
        }
        if self.requests.1.is_empty() || self.reloading.load(Ordering::Acquire) {
            return;
        }
        let Some(worker) = self.take() else { return };
        let current = worker.mods().clone();
        self.give_back(worker);
        let Ok(request) = self.requests.1.try_recv() else {
            return;
        };
        self.reloading.store(true, Ordering::Release);
        let runtime = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("mod-reload".into())
            .spawn(move || {
                let mut next = current;
                let mut changed = false;
                for spec in runtime
                    .specs
                    .iter()
                    .filter(|s| request.as_ref().is_none_or(|id| *id == s.id))
                {
                    // A mod that does not compile keeps its old code.
                    match next.reload(spec) {
                        Ok(loaded) => {
                            next = loaded;
                            changed = true;
                        }
                        Err(e) => eprintln!("server: reload: {e}"),
                    }
                }
                if changed {
                    let _ = runtime.reloaded.0.send(next);
                } else {
                    if let Some(id) = request {
                        eprintln!("server: reload: nothing reloaded for {id:?}");
                    }
                    runtime.reloading.store(false, Ordering::Release);
                }
            });
        if let Err(e) = spawned {
            eprintln!("server: reload: {e}");
            self.reloading.store(false, Ordering::Release);
        }
    }

    /// Whether the mod at `index` is disabled, and its failed hooks and
    /// region ticks over the soft budget so far.
    pub(crate) fn health(&self, index: usize) -> (bool, u64, u64) {
        let Some(worker) = self.take() else {
            return (false, 0, 0);
        };
        let mods = worker.mods();
        let health = (
            mods.is_disabled(index),
            mods.failures(index),
            mods.soft_overruns(index),
        );
        self.give_back(worker);
        health
    }
}

/// A record as written to disk.
#[derive(bitcode::Encode, bitcode::Decode)]
struct Saved {
    mod_id: String,
    component: String,
    entity: u64,
    block: Option<(i32, i32, i32)>,
    x: i32,
    z: i32,
    stamp: u64,
    bytes: Vec<u8>,
}

/// [`Saved`] of format 1.
#[derive(bitcode::Encode, bitcode::Decode)]
struct SavedV1 {
    mod_id: String,
    component: String,
    entity: u64,
    x: i32,
    z: i32,
    stamp: u64,
    bytes: Vec<u8>,
}

/// Reads a mod data file; a missing file is empty. A file that cannot be read
/// is moved aside (never overwritten) and reported.
pub(crate) fn load_records(path: &Path) -> Vec<Record> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("server: reading {}: {e}", path.display());
            return Vec::new();
        }
    };
    let decoded = if let Some(body) = data.strip_prefix(DATA_MAGIC) {
        bitcode::decode::<Vec<Saved>>(body).ok()
    } else {
        data.strip_prefix(DATA_MAGIC_V1)
            .and_then(|body| bitcode::decode::<Vec<SavedV1>>(body).ok())
            .map(|old| {
                old.into_iter()
                    .map(|s| Saved {
                        mod_id: s.mod_id,
                        component: s.component,
                        entity: s.entity,
                        block: None,
                        x: s.x,
                        z: s.z,
                        stamp: s.stamp,
                        bytes: s.bytes,
                    })
                    .collect()
            })
    };
    let Some(saved) = decoded else {
        let aside = path.with_extension("unreadable");
        eprintln!(
            "server: {} is not readable mod data; kept as {}",
            path.display(),
            aside.display()
        );
        if let Err(e) = std::fs::rename(path, &aside) {
            eprintln!("server: renaming {}: {e}", path.display());
        }
        return Vec::new();
    };
    saved
        .into_iter()
        .map(|s| Record {
            mod_id: s.mod_id,
            component: s.component,
            entity: s.entity,
            block: s.block.map(|(x, y, z)| [x, y, z]),
            anchor: ColumnPos { x: s.x, z: s.z },
            stamp: s.stamp,
            bytes: s.bytes,
        })
        .collect()
}

/// Writes a mod data file (temporary file, then rename). No records: the file
/// is removed.
pub(crate) fn save_records(path: &Path, records: Vec<Record>) -> std::io::Result<()> {
    if records.is_empty() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let saved: Vec<Saved> = records
        .into_iter()
        .map(|r| Saved {
            mod_id: r.mod_id,
            component: r.component,
            entity: r.entity,
            block: r.block.map(|[x, y, z]| (x, y, z)),
            x: r.anchor.x,
            z: r.anchor.z,
            stamp: r.stamp,
            bytes: r.bytes,
        })
        .collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut data = DATA_MAGIC.to_vec();
    data.extend(bitcode::encode(&saved));
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}

/// Values of one player, `<world>/players/<id>.mods`.
pub(crate) fn player_file(world: &Path, id: &str) -> PathBuf {
    world.join("players").join(format!("{id}.mods"))
}

/// Values of a dimension that are not a player's, `<world>/moddata/<dim>.bin`.
pub(crate) fn dimension_file(world: &Path, dimension: &str) -> PathBuf {
    world.join("moddata").join(format!("{dimension}.bin"))
}

/// Component values as an ECS resource of a region.
#[derive(bevy_ecs::resource::Resource, Default)]
pub(crate) struct ModStore(pub(crate) ModData);

/// The default folder for compiled mods: the user's cache folder, outside any
/// world (a downloaded world must not bring native code). `None` if the system
/// names none; mods are then compiled at every start.
#[must_use]
pub fn default_cache_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
    };
    base.map(|b| b.join("voxel-engine").join("server-mods"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_the_file_and_an_unreadable_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("server-moddata-{}", std::process::id()));
        let path = dimension_file(&dir, "overworld");
        let record = Record {
            mod_id: "gone".into(),
            component: "gone:c".into(),
            entity: 7,
            block: None,
            anchor: ColumnPos { x: -3, z: 9 },
            stamp: 11,
            bytes: vec![1, 2, 3],
        };
        let block = Record {
            entity: 0,
            block: Some([-40, 70, 150]),
            ..record.clone()
        };
        save_records(&path, vec![record.clone(), block.clone()]).expect("save");
        assert_eq!(load_records(&path), [record.clone(), block]);
        // A file written before block values.
        let mut old = DATA_MAGIC_V1.to_vec();
        old.extend(bitcode::encode(&vec![SavedV1 {
            mod_id: record.mod_id.clone(),
            component: record.component.clone(),
            entity: record.entity,
            x: record.anchor.x,
            z: record.anchor.z,
            stamp: record.stamp,
            bytes: record.bytes.clone(),
        }]));
        std::fs::write(&path, old).expect("write");
        assert_eq!(load_records(&path), [record]);
        std::fs::write(&path, b"garbage").expect("write");
        assert!(load_records(&path).is_empty());
        assert!(path.with_extension("unreadable").exists());
        save_records(&path, Vec::new()).expect("nothing to remove");
        let _ = std::fs::remove_dir_all(dir);
    }
}
