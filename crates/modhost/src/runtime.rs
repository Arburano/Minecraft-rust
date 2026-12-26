//! The mods a server runs (T3-02): loaded once, instantiated once per worker
//! thread, budgeted per region tick and disabled when they keep failing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use engine_core::Tick;
use world::ModSet;
use world::manifest::{ModBudget, ModCode, ModComponent, Permissions};

use crate::{
    CommandDecl, Error, Event, Grant, GridEvent, MessageBatch, ModDecl, ModHost, ModWorker,
    PreparedMod, Region, Settings,
};

/// One mod to load.
#[derive(Clone, Debug)]
pub struct ModSpec {
    /// The mod id.
    pub id: String,
    /// The component file.
    pub component: PathBuf,
    /// What its imports may use.
    pub grant: Grant,
    /// Time and memory budget.
    pub budget: ModBudget,
    /// Declared `[[component]]` entries.
    pub components: Vec<ModComponent>,
}

impl ModSpec {
    /// The mods of a build with server code, in load order.
    #[must_use]
    pub fn server_mods(set: &ModSet) -> Vec<Self> {
        Self::mods(set, |code| code.server.as_deref(), |p| p)
    }

    /// The mods of a build with client code, in load order. Client code never
    /// gets the network (`docs/modding/mod-manifest.md`).
    #[must_use]
    pub fn client_mods(set: &ModSet) -> Vec<Self> {
        Self::mods(
            set,
            |code| code.client.as_deref(),
            |p| Permissions {
                network: false,
                ..p
            },
        )
    }

    fn mods(
        set: &ModSet,
        file: impl Fn(&ModCode) -> Option<&str>,
        permissions: impl Fn(Permissions) -> Permissions,
    ) -> Vec<Self> {
        let build = set.capabilities();
        set.mods()
            .iter()
            .filter_map(|m| {
                Some(Self {
                    id: m.id.clone(),
                    component: m.dir.join(file(&m.code)?),
                    grant: Grant {
                        permissions: permissions(m.code.permissions),
                        required: m.capabilities,
                        build,
                    },
                    budget: m.code.budget,
                    components: m.code.components.clone(),
                })
            })
            .collect()
    }
}

/// State of a mod shared by all workers.
#[derive(Default)]
struct Health {
    disabled: AtomicBool,
    failures: AtomicU64,
    soft_overruns: AtomicU64,
    /// Ticks of the recent failures. Locked only when a hook has failed,
    /// never on the path of a successful one.
    recent: Mutex<Vec<u64>>,
}

struct LoadedMod {
    id: String,
    prepared: PreparedMod,
    soft: Duration,
    hard: Duration,
    health: Health,
    /// The chat commands of the first successful `init`.
    commands: OnceLock<Vec<CommandDecl>>,
}

/// The loaded mods of a server, shared by its worker threads.
#[derive(Clone)]
pub struct LoadedMods {
    mods: Arc<[Arc<LoadedMod>]>,
    host: ModHost,
}

impl ModHost {
    /// Compiles (or reads from the cache) and links every mod. A mod that
    /// cannot be loaded or asks for an import it was not granted fails the
    /// whole set: a server must not run a build with a mod missing.
    pub fn load_mods(&self, specs: &[ModSpec]) -> Result<LoadedMods, Error> {
        let limits = self.config();
        if specs.len() > limits.max_mods {
            return Err(Error::TooManyMods {
                count: specs.len(),
                limit: limits.max_mods,
            });
        }
        let mods = specs
            .iter()
            .map(|spec| self.load_mod(spec).map(Arc::new))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(LoadedMods {
            mods: mods.into(),
            host: self.clone(),
        })
    }

    fn load_mod(&self, spec: &ModSpec) -> Result<LoadedMod, Error> {
        let limits = self.config();
        let load = || {
            if spec.budget.memory_mb > limits.max_memory_mb {
                return Err(Error::MemoryBudget {
                    asked_mb: spec.budget.memory_mb,
                    limit_mb: limits.max_memory_mb,
                });
            }
            self.prepare(
                &spec.component,
                &spec.grant,
                Settings {
                    mod_id: spec.id.as_str().into(),
                    memory_mb: spec.budget.memory_mb,
                    has_command_export: false,
                    components: spec
                        .components
                        .iter()
                        .map(|c| (c.name.clone(), c.replicate))
                        .collect(),
                },
            )
        };
        let prepared = load().map_err(|cause| Error::Load {
            id: spec.id.clone(),
            cause: Box::new(cause),
        })?;
        Ok(LoadedMod {
            id: spec.id.clone(),
            prepared,
            soft: spec.budget.tick,
            hard: spec.budget.tick.saturating_mul(4).min(limits.tick_limit),
            health: Health::default(),
            commands: OnceLock::new(),
        })
    }
}

impl LoadedMods {
    /// The same set with the mod `spec.id` compiled again from its file: it
    /// starts enabled, with a clean failure count, and `init` runs again in
    /// the next instance. Its state is in the regions, so nothing is lost.
    /// Compiling takes as long as at startup: do it off the tick thread.
    pub fn reload(&self, spec: &ModSpec) -> Result<Self, Error> {
        let index = self
            .mods
            .iter()
            .position(|m| m.id == spec.id)
            .ok_or_else(|| Error::Load {
                id: spec.id.clone(),
                cause: Box::new(Error::NotLoaded),
            })?;
        let fresh = Arc::new(self.host.load_mod(spec)?);
        let mut mods = self.mods.to_vec();
        mods[index] = fresh;
        Ok(Self {
            mods: mods.into(),
            host: self.host.clone(),
        })
    }

    /// The host these mods were loaded by.
    #[must_use]
    pub fn host(&self) -> &ModHost {
        &self.host
    }

    /// The number of mods with code.
    #[must_use]
    pub fn len(&self) -> usize {
        self.mods.len()
    }

    /// Whether no mod has code.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mods.is_empty()
    }

    /// The id of the mod at `index` (its place in load order, which is also
    /// the namespace of its component state in a [`Region`]).
    #[must_use]
    pub fn id(&self, index: usize) -> Option<&str> {
        self.mods.get(index).map(|m| m.id.as_str())
    }

    /// The chat commands of the mod at `index`, known once an instance of it
    /// ran `init`.
    #[must_use]
    pub fn commands(&self, index: usize) -> &[CommandDecl] {
        self.mods
            .get(index)
            .and_then(|m| m.commands.get())
            .map_or(&[], Vec::as_slice)
    }

    /// Whether the mod was disabled for failing.
    #[must_use]
    pub fn is_disabled(&self, index: usize) -> bool {
        self.mods
            .get(index)
            .is_some_and(|m| m.health.disabled.load(Ordering::Acquire))
    }

    /// Hooks of this mod that have failed so far.
    #[must_use]
    pub fn failures(&self, index: usize) -> u64 {
        self.mods
            .get(index)
            .map_or(0, |m| m.health.failures.load(Ordering::Relaxed))
    }

    /// Region ticks in which this mod went over its soft budget.
    #[must_use]
    pub fn soft_overruns(&self, index: usize) -> u64 {
        self.mods
            .get(index)
            .map_or(0, |m| m.health.soft_overruns.load(Ordering::Relaxed))
    }

    /// The instances of one worker thread. They are created on first use (or
    /// by [`WorkerMods::instantiate_all`]) and are never shared.
    /// The instance pool is sized for [`crate::HostConfig::workers`] of these.
    #[must_use]
    pub fn worker(&self) -> WorkerMods {
        WorkerMods {
            mods: self.clone(),
            slots: self.mods.iter().map(|_| Slot::default()).collect(),
            tick: Tick(0),
        }
    }
}

#[derive(Default)]
struct Slot {
    instance: Option<ModWorker>,
    /// Kept when a trapped instance is dropped, so the caller still knows
    /// what to call.
    declaration: Option<ModDecl>,
    spent: Duration,
}

/// A hook to call.
#[derive(Clone, Copy, Debug)]
pub enum Hook<'a> {
    /// `on-events`.
    Events(&'a [Event]),
    /// `on-messages`, or `on-events` for a mod without the export.
    Messages(&'a MessageBatch),
    /// `run-system` with the system's index.
    System(u32),
    /// `guest-commands.on-command`.
    Command {
        /// The player's entity id.
        player: u64,
        /// The command without the slash.
        name: &'a str,
        /// The rest of the line.
        args: &'a str,
    },
    /// `guest-grids.on-grid-events`.
    GridEvents(&'a [GridEvent]),
}

/// What happened to a hook.
#[derive(Debug)]
pub enum HookOutcome {
    /// The hook ran and its changes were applied.
    Ran {
        /// Wall-clock time of the call.
        elapsed: Duration,
        /// Set by the call that took the mod over its soft budget in this
        /// region tick: the time spent so far (a warning).
        over_budget: Option<Duration>,
    },
    /// The hook failed; nothing of it was applied.
    Failed {
        /// Why.
        error: Error,
        /// Set by the failure that disabled the mod: the message to show.
        disabled: Option<String>,
    },
    /// The mod is disabled; nothing was called.
    Disabled,
    /// There is no mod with this index.
    NoSuchMod,
}

/// One worker thread's mod instances.
pub struct WorkerMods {
    mods: LoadedMods,
    slots: Vec<Slot>,
    tick: Tick,
}

impl WorkerMods {
    /// Starts the tick of one region: budgets are per tick per region.
    pub fn begin_region_tick(&mut self, tick: Tick) {
        self.tick = tick;
        for slot in &mut self.slots {
            slot.spent = Duration::ZERO;
        }
    }

    /// Creates the instances now instead of inside the first tick. Returns the
    /// failures as `(mod index, outcome)`.
    pub fn instantiate_all(&mut self) -> Vec<(usize, HookOutcome)> {
        (0..self.slots.len())
            .filter_map(|index| {
                if self.mods.is_disabled(index) {
                    return None;
                }
                let failed = self.ensure_instance(index)?;
                Some((index, failed))
            })
            .collect()
    }

    /// The systems and subscriptions the mod declared, once instantiated.
    #[must_use]
    pub fn declaration(&self, index: usize) -> Option<&ModDecl> {
        self.slots.get(index)?.declaration.as_ref()
    }

    /// The loaded mods these instances belong to.
    #[must_use]
    pub fn mods(&self) -> &LoadedMods {
        &self.mods
    }

    /// Switches to a reloaded set ([`LoadedMods::reload`]): instances of the
    /// mods that changed are dropped and created again on next use.
    pub fn replace(&mut self, mods: LoadedMods) {
        self.slots.resize_with(mods.len(), Slot::default);
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let same = self
                .mods
                .mods
                .get(index)
                .zip(mods.mods.get(index))
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b));
            if !same {
                *slot = Slot::default();
            }
        }
        self.mods = mods;
    }

    /// Calls a hook of mod `index` against `region`, under what is left of the
    /// mod's hard budget for this region tick.
    pub fn call(&mut self, index: usize, region: &mut Region, hook: Hook<'_>) -> HookOutcome {
        if index >= self.slots.len() {
            return HookOutcome::NoSuchMod;
        }
        if self.mods.is_disabled(index) {
            self.slots[index].instance = None;
            return HookOutcome::Disabled;
        }
        if let Some(failed) = self.ensure_instance(index) {
            return failed;
        }
        let (soft, hard) = (self.mods.mods[index].soft, self.mods.mods[index].hard);
        let slot = &mut self.slots[index];
        let Some(worker) = slot.instance.as_mut() else {
            return HookOutcome::NoSuchMod;
        };
        let remaining = hard.saturating_sub(slot.spent);
        worker.swap_region(region);
        let start = Instant::now();
        let result = match hook {
            Hook::Events(events) => worker.on_events(events, remaining),
            Hook::Messages(batch) => worker.on_messages(batch, remaining),
            Hook::System(system) => worker.run_system(system, remaining),
            Hook::Command { player, name, args } => {
                worker.on_command(player, name, args, remaining)
            }
            Hook::GridEvents(events) => worker.on_grid_events(events, remaining),
        };
        let elapsed = start.elapsed();
        worker.swap_region(region);
        let unusable = worker.is_trapped();
        let was_within = slot.spent <= soft;
        slot.spent = slot.spent.saturating_add(elapsed);
        let spent = slot.spent;
        // A trapped instance is replaced on the next call; the state is in the
        // host, so nothing is lost.
        if unusable {
            slot.instance = None;
        }
        match result {
            Ok(()) => {
                let over_budget = (was_within && spent > soft).then_some(spent);
                if over_budget.is_some() {
                    self.mods.mods[index]
                        .health
                        .soft_overruns
                        .fetch_add(1, Ordering::Relaxed);
                }
                HookOutcome::Ran {
                    elapsed,
                    over_budget,
                }
            }
            Err(error) => self.failed(index, error),
        }
    }

    /// Instantiates and initialises mod `index` if this worker has no usable
    /// instance. `Some` is the failure.
    fn ensure_instance(&mut self, index: usize) -> Option<HookOutcome> {
        if self.slots[index].instance.is_some() {
            return None;
        }
        let limit = self.mods.host.config().init_limit;
        let created = self.mods.mods[index]
            .prepared
            .instantiate(Region::scratch(), limit)
            .and_then(|mut worker| {
                let declaration = worker.init(limit)?;
                Ok((worker, declaration))
            });
        match created {
            Ok((worker, declaration)) => {
                let _ = self.mods.mods[index]
                    .commands
                    .set(worker.commands().to_vec());
                self.slots[index].instance = Some(worker);
                self.slots[index].declaration = Some(declaration);
                None
            }
            Err(error) => Some(self.failed(index, error)),
        }
    }

    fn failed(&self, index: usize, error: Error) -> HookOutcome {
        let config = self.mods.host.config();
        let target = &self.mods.mods[index];
        target.health.failures.fetch_add(1, Ordering::Relaxed);
        let now = self.tick.0;
        let mut recent = target
            .health
            .recent
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        recent.retain(|&t| now.saturating_sub(t) < config.failure_window);
        recent.push(now);
        // OPEN-QUESTION: 30 (how many failures disable a mod).
        let disabled = (recent.len() >= config.max_failures as usize
            && !target.health.disabled.swap(true, Ordering::AcqRel))
        .then(|| {
            format!(
                "mod {} disabled after {} failures within {} ticks; last: {error}",
                target.id,
                recent.len(),
                config.failure_window
            )
        });
        HookOutcome::Failed { error, disabled }
    }
}
