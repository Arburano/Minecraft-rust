//! Epoch-budgeted component calls with region-local transactional changes.
//!
//! A server loads the mods of its build with [`ModHost::load_mods`] and gives
//! each worker thread its own instances ([`LoadedMods::worker`]); budgets,
//! permissions and the disabling of failing mods are applied there.
//! [`ModHost::load`] is the lower level: one component with no permissions.

mod api02;
mod data;
mod effects;
mod limits;
mod messages;
mod policy;
mod previous;
mod priority;
mod runtime;
mod state;

use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wasmtime::component::{Component, InstancePre, Linker};
use wasmtime::{
    Cache, CacheConfig, Config, Engine, InstanceAllocationStrategy, PoolingAllocationConfig, Store,
    UpdateDeadline,
};

/// Host-side bindings to engine:api 0.2, the current version.
#[allow(missing_docs)]
pub mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "mod-world",
        imports: { default: trappable },
    });
}

/// Host-side bindings to the optional `guest-commands` export.
mod command_bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "command-world",
    });
}

/// Host-side bindings to the optional `guest-grids` export.
mod grid_bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "grid-world",
        with: {
            "engine:api/types": crate::bindings::engine::api::types,
            "engine:api/grids": crate::bindings::engine::api::grids,
        },
    });
}

/// Host-side bindings to the optional `guest-messages` export.
mod message_bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "message-world",
    });
}

pub use bindings::engine::api::grids::GridEvent;
pub use bindings::engine::api::types::{ApiError, BlockChange, BlockPos, Event, EventKind, Phase};
pub use bindings::exports::engine::api::guest::{ModDecl, SystemDecl};
use command_bindings::exports::engine::api::guest_commands;
pub use data::{ModData, Record};
pub use effects::{CommandDecl, Effect, GridAccess, GridView, valid_command_name};
use grid_bindings::exports::engine::api::guest_grids;
use message_bindings::exports::engine::api::guest_messages;
pub use messages::{MessageBatch, MessageBatchFull};
pub use policy::Grant;
use priority::CallPriority;
pub use priority::HookScope;
pub use runtime::{Hook, HookOutcome, LoadedMods, ModSpec, WorkerMods};
use state::HostState;
pub use state::Region;

/// Failures are returned to the tick executor, never converted to panics.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A component could not be compiled, linked, instantiated or called.
    #[error("component failure: {0}")]
    Runtime(#[from] wasmtime::Error),
    /// The watchdog could not be started.
    #[error("epoch watchdog could not start: {0}")]
    Watchdog(#[from] std::io::Error),
    /// The entire write batch was discarded after a deadline overrun.
    #[error("mod exceeded its deadline by {overrun:?}")]
    Deadline {
        /// Wall-clock time between the deadline and the returned interruption.
        overrun: Duration,
        /// Number of validated block writes discarded from the interrupted hook.
        discarded_blocks: usize,
    },
    /// A rejected host write invalidated the transaction.
    #[error("transaction rejected: {0:?}")]
    Transaction(ApiError),
    /// A trapping instance must be discarded rather than called again.
    #[error("component instance was previously trapped; create another worker")]
    Trapped,
    /// A caller supplied a deadline outside the platform clock range.
    #[error("budget is outside the platform clock range")]
    InvalidBudget,
    /// The component imports something the mod was not granted.
    #[error("cannot link: {}", .0.join("; "))]
    Link(Vec<String>),
    /// The guest failed after being refused more linear memory.
    #[error("mod hit its memory limit of {memory_mb} MiB: {cause}")]
    MemoryLimit {
        /// The mod's limit.
        memory_mb: u32,
        /// The failure that followed.
        cause: wasmtime::Error,
    },
    /// `[budget] memory_mb` is above what the server allows.
    #[error("asks for {asked_mb} MiB of memory, the server limit is {limit_mb} MiB")]
    MemoryBudget {
        /// `memory_mb` of the manifest.
        asked_mb: u32,
        /// The server's limit.
        limit_mb: u32,
    },
    /// More mods with code than the instance pool was sized for.
    #[error("{count} mods with code, this host allows {limit}")]
    TooManyMods {
        /// Mods with code in the build.
        count: usize,
        /// [`HostConfig::max_mods`].
        limit: usize,
    },
    /// A reload named a mod that was not loaded.
    #[error("not a loaded mod")]
    NotLoaded,
    /// A mod of a set could not be loaded.
    #[error("mod {id}: {cause}")]
    Load {
        /// The mod.
        id: String,
        /// Why.
        cause: Box<Error>,
    },
    /// The compile cache directory could not be used.
    #[error("compile cache at {}: {cause}", .dir.display())]
    Cache {
        /// The directory.
        dir: PathBuf,
        /// Why.
        cause: wasmtime::Error,
    },
}

/// Server-side limits of a [`ModHost`].
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// Where compiled components are kept between runs; `None` compiles every
    /// time. The files are native code the host executes: the folder must be
    /// writable by the server only, never a mod's data folder. Entries are
    /// keyed by a hash of the component, the compiler settings and the
    /// Wasmtime version.
    pub cache_dir: Option<PathBuf>,
    /// Worker threads that hold instances (sizes the instance pool, at most 128).
    pub workers: usize,
    /// Most mods with code (sizes the instance pool).
    pub max_mods: usize,
    /// Largest `[budget] memory_mb` accepted.
    pub max_memory_mb: u32,
    /// Ceiling of a mod's hard budget per region tick (4 × `tick_ms` below it).
    pub tick_limit: Duration,
    /// Time for instantiating a mod and running its `init`.
    pub init_limit: Duration,
    /// Failures within [`HostConfig::failure_window`] that disable a mod.
    pub max_failures: u32,
    /// The window of `max_failures`, in ticks.
    pub failure_window: u64,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            cache_dir: None,
            workers: thread::available_parallelism().map_or(4, usize::from),
            max_mods: 32,
            max_memory_mb: 256,
            tick_limit: Duration::from_millis(50),
            init_limit: Duration::from_millis(500),
            // OPEN-QUESTION: 30
            max_failures: 3,
            failure_window: 1200,
        }
    }
}

/// What instances of one prepared mod are created with.
#[derive(Clone)]
pub(crate) struct Settings {
    pub(crate) has_command_export: bool,
    pub(crate) mod_id: Arc<str>,
    pub(crate) memory_mb: u32,
    pub(crate) components: Vec<(String, bool)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            has_command_export: false,
            mod_id: Arc::from(""),
            memory_mb: world::manifest::DEFAULT_MEMORY_MB,
            components: Vec::new(),
        }
    }
}

struct EpochWatchdog {
    stop: Arc<AtomicBool>,
    in_flight: Arc<AtomicUsize>,
    unparker: thread::Thread,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    ticks: Arc<AtomicU64>,
}

impl EpochWatchdog {
    fn start(engine: Engine) -> Result<Self, Error> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let in_flight = Arc::new(AtomicUsize::new(0));
        let idle = Arc::clone(&in_flight);
        #[cfg(test)]
        let ticks = Arc::new(AtomicU64::new(0));
        #[cfg(test)]
        let tick_counter = Arc::clone(&ticks);
        let thread = thread::Builder::new()
            .name("mod-epoch".into())
            .spawn(move || {
                // Best-effort: a raised priority shortens wake latency when all
                // cores are busy; on failure (e.g. unprivileged Linux) the
                // watchdog keeps its normal priority.
                let _ = thread_priority::ThreadPriority::Max.set_for_current();
                while !stopped.load(Ordering::Acquire) {
                    // Tick only while a guest call is in flight; an idle server
                    // parks instead of waking 5,000 times per second. unpark
                    // tokens are not lost: a call starting between the load and
                    // park makes park return immediately.
                    if idle.load(Ordering::Acquire) == 0 {
                        thread::park();
                        continue;
                    }
                    // Windows sleep uses a high-resolution timer; park_timeout rounds to milliseconds.
                    thread::sleep(Duration::from_micros(200));
                    engine.increment_epoch();
                    #[cfg(test)]
                    tick_counter.fetch_add(1, Ordering::Relaxed);
                }
            })?;
        let unparker = thread.thread().clone();
        Ok(Self {
            stop,
            in_flight,
            unparker,
            thread: Some(thread),
            #[cfg(test)]
            ticks,
        })
    }

    fn enter(&self) -> InFlight {
        self.in_flight.fetch_add(1, Ordering::Release);
        self.unparker.unpark();
        InFlight(Arc::clone(&self.in_flight))
    }

    #[cfg(test)]
    fn tick_count(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }
}

/// Decrements the watchdog's in-flight counter on every exit path.
struct InFlight(Arc<AtomicUsize>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

impl Drop for EpochWatchdog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.unparker.unpark();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One engine and epoch watchdog shared by all worker instances.
#[derive(Clone)]
pub struct ModHost {
    engine: Engine,
    watchdog: Arc<EpochWatchdog>,
    config: Arc<HostConfig>,
    cache: Option<Cache>,
}

impl ModHost {
    /// Creates a host with the default limits and no compile cache.
    pub fn new() -> Result<Self, Error> {
        Self::with_config(HostConfig::default())
    }

    /// Creates a pooled engine with epoch interruption.
    pub fn with_config(limits: HostConfig) -> Result<Self, Error> {
        let instances = u32::try_from(limits.workers.clamp(1, 128) * limits.max_mods.clamp(1, 64))
            .unwrap_or(64);
        let mut pool = PoolingAllocationConfig::default();
        pool.total_component_instances(instances)
            .total_core_instances(instances.saturating_mul(4))
            .total_memories(instances)
            .total_tables(instances.saturating_mul(4))
            .max_memories_per_component(1)
            .max_memory_size(limits.max_memory_mb as usize * 1024 * 1024);
        let cache = limits
            .cache_dir
            .as_deref()
            .map(|dir| {
                open_cache(dir).map_err(|cause| Error::Cache {
                    dir: dir.to_path_buf(),
                    cause,
                })
            })
            .transpose()?;
        let mut config = Config::new();
        config
            .wasm_component_model(true)
            .epoch_interruption(true)
            .wasm_backtrace_max_frames(None)
            // T3-01: the contract is synchronous; the concurrency bookkeeping
            // that `component-model-async` turns on by default cost most of an
            // empty call.
            .concurrency_support(false)
            .cache(cache.clone())
            .allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
        let engine = Engine::new(&config)?;
        let watchdog = Arc::new(EpochWatchdog::start(engine.clone())?);
        Ok(Self {
            engine,
            watchdog,
            config: Arc::new(limits),
            cache,
        })
    }

    /// The limits this host was created with.
    #[must_use]
    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    /// `(hits, misses)` of the compile cache since the host was created.
    #[must_use]
    pub fn cache_stats(&self) -> Option<(usize, usize)> {
        self.cache
            .as_ref()
            .map(|c| (c.cache_hits(), c.cache_misses()))
    }

    /// Raises the calling thread's priority once for a run of hooks (a tick's
    /// scope) instead of once per call, until the returned guard is dropped.
    ///
    /// Every hook this thread calls while the guard lives runs at the raised
    /// priority, so the T0-13 overrun guarantee holds; hooks called outside a
    /// scope still raise it themselves. The thread also keeps the raised
    /// priority between hooks, so hold the guard only around hook calls.
    #[must_use]
    pub fn hook_scope(&self) -> HookScope {
        HookScope::enter()
    }

    /// Compiles a component once and resolves only the engine contract imports,
    /// with no permissions and the default memory limit.
    pub fn load(&self, path: impl AsRef<Path>) -> Result<PreparedMod, Error> {
        self.prepare(path.as_ref(), &Grant::default(), Settings::default())
    }

    fn prepare(
        &self,
        path: &Path,
        grant: &Grant,
        settings: Settings,
    ) -> Result<PreparedMod, Error> {
        let component = Component::from_file(&self.engine, path)?;
        let component_type = component.component_type();
        let refused = policy::refused(
            component_type.imports(&self.engine).map(|(name, _)| name),
            grant,
        );
        if !refused.is_empty() {
            return Err(Error::Link(refused));
        }
        // Both versions of the contract are linked: a component imports one.
        let mut linker = Linker::new(&self.engine);
        bindings::ModWorld::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |state| state,
        )?;
        previous::bindings::ModWorld::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |state| state,
        )?;
        let pre = linker.instantiate_pre(&component)?;
        let exports: Vec<String> = component_type
            .exports(&self.engine)
            .map(|(name, _)| name.to_owned())
            .collect();
        let export = |interface: &str| {
            exports
                .iter()
                .find_map(|n| n.strip_prefix(interface)?.strip_prefix('@'))
        };
        // A component without `engine:api/guest` fails here, not in a tick.
        let previous = export("engine:api/guest").is_some_and(|v| v.starts_with("0.1."));
        if previous {
            previous::bindings::exports::engine::api::guest::GuestIndices::new(&pre)?;
        } else {
            bindings::exports::engine::api::guest::GuestIndices::new(&pre)?;
        }
        // The other exports are optional: absent is fine, present with another
        // type is not.
        let has_messages = export("engine:api/guest-messages").is_some();
        let messages = match (has_messages, previous) {
            (false, _) => MessageIndices::None,
            (true, false) => MessageIndices::Current(guest_messages::GuestIndices::new(&pre)?),
            (true, true) => MessageIndices::Previous(
                previous::message_bindings::exports::engine::api::guest_messages::GuestIndices::new(
                    &pre,
                )?,
            ),
        };
        let commands = export("engine:api/guest-commands")
            .is_some()
            .then(|| guest_commands::GuestIndices::new(&pre))
            .transpose()?;
        let grids = export("engine:api/guest-grids")
            .is_some()
            .then(|| guest_grids::GuestIndices::new(&pre))
            .transpose()?;
        let mut settings = settings;
        settings.has_command_export = commands.is_some();
        Ok(PreparedMod {
            host: self.clone(),
            pre,
            previous,
            messages,
            commands,
            grids,
            settings: Arc::new(settings),
        })
    }
}

#[derive(Clone)]
enum MessageIndices {
    None,
    Current(guest_messages::GuestIndices),
    Previous(previous::message_bindings::exports::engine::api::guest_messages::GuestIndices),
}

enum MessageGuest {
    None,
    Current(guest_messages::Guest),
    Previous(previous::message_bindings::exports::engine::api::guest_messages::Guest),
}

/// The `guest` export of either version of the contract.
enum GuestWorld {
    Current(bindings::ModWorld),
    Previous(previous::bindings::ModWorld),
}

impl GuestWorld {
    fn init(&self, store: &mut Store<HostState>) -> wasmtime::Result<ModDecl> {
        match self {
            Self::Current(w) => w.engine_api_guest().call_init(store),
            Self::Previous(w) => w.engine_api_guest().call_init(store).map(|d| ModDecl {
                systems: d
                    .systems
                    .into_iter()
                    .map(|s| SystemDecl {
                        name: s.name,
                        phase: s.phase,
                        reads: s.reads,
                        writes: s.writes,
                        every_n_ticks: s.every_n_ticks,
                    })
                    .collect(),
                subscribes: d.subscribes,
            }),
        }
    }

    fn on_events(&self, store: &mut Store<HostState>, events: &[Event]) -> wasmtime::Result<()> {
        match self {
            Self::Current(w) => w.engine_api_guest().call_on_events(store, events),
            Self::Previous(w) => w.engine_api_guest().call_on_events(store, events),
        }
    }

    fn run_system(&self, store: &mut Store<HostState>, index: u32) -> wasmtime::Result<()> {
        match self {
            Self::Current(w) => w.engine_api_guest().call_run_system(store, index),
            Self::Previous(w) => w.engine_api_guest().call_run_system(store, index),
        }
    }
}

fn open_cache(dir: &Path) -> wasmtime::Result<Cache> {
    let mut config = CacheConfig::new();
    config.with_directory(std::path::absolute(dir)?);
    Cache::new(config)
}

/// A compiled and pre-linked component, reusable across worker threads.
#[derive(Clone)]
pub struct PreparedMod {
    host: ModHost,
    pre: InstancePre<HostState>,
    /// Built against the previous major.
    previous: bool,
    messages: MessageIndices,
    commands: Option<guest_commands::GuestIndices>,
    grids: Option<guest_grids::GuestIndices>,
    settings: Arc<Settings>,
}

impl PreparedMod {
    /// Instantiates a component on a worker and bounds its start function as well.
    pub fn instantiate(&self, region: Region, budget: Duration) -> Result<ModWorker, Error> {
        let _priority = CallPriority::raise();
        let _in_flight = self.host.watchdog.enter();
        let mut store = Store::new(&self.host.engine, HostState::new(region, &self.settings));
        store.limiter(|state| &mut state.limits);
        store.epoch_deadline_callback(|mut state| {
            let now = Instant::now();
            Ok(if now >= state.data().deadline {
                state.data_mut().interrupt_at = Some(now);
                UpdateDeadline::Interrupt
            } else {
                UpdateDeadline::Continue(1)
            })
        });
        store.data_mut().deadline = Instant::now()
            .checked_add(budget)
            .ok_or(Error::InvalidBudget)?;
        store.set_epoch_deadline(1);
        let instance = self.pre.instantiate(&mut store).map_err(|cause| {
            if store.data().limits.denied {
                Error::MemoryLimit {
                    memory_mb: self.settings.memory_mb,
                    cause,
                }
            } else {
                Error::Runtime(cause)
            }
        })?;
        let guest = if self.previous {
            GuestWorld::Previous(previous::bindings::ModWorld::new(&mut store, &instance)?)
        } else {
            GuestWorld::Current(bindings::ModWorld::new(&mut store, &instance)?)
        };
        let messages = match &self.messages {
            MessageIndices::None => MessageGuest::None,
            MessageIndices::Current(i) => MessageGuest::Current(i.load(&mut store, &instance)?),
            MessageIndices::Previous(i) => MessageGuest::Previous(i.load(&mut store, &instance)?),
        };
        let commands = self
            .commands
            .as_ref()
            .map(|i| i.load(&mut store, &instance))
            .transpose()?;
        let grids = self
            .grids
            .as_ref()
            .map(|i| i.load(&mut store, &instance))
            .transpose()?;
        if Instant::now() >= store.data().deadline {
            return Err(Error::Deadline {
                overrun: Instant::now().duration_since(store.data().deadline),
                discarded_blocks: store.data().pending_blocks(),
            });
        }
        Ok(ModWorker {
            store,
            guest,
            messages,
            commands,
            grids,
            trapped: false,
            _watchdog: Arc::clone(&self.host.watchdog),
        })
    }
}

/// A worker-owned Store; failed hooks never publish their staged writes.
pub struct ModWorker {
    store: Store<HostState>,
    guest: GuestWorld,
    messages: MessageGuest,
    commands: Option<guest_commands::Guest>,
    grids: Option<guest_grids::Guest>,
    trapped: bool,
    _watchdog: Arc<EpochWatchdog>,
}

/// Timing breakdown of a call that ended in a deadline overrun (T0-13
/// diagnostics). All instants use the same monotonic clock as the deadline.
#[derive(Clone, Copy, Debug)]
pub struct InterruptionTiming {
    /// The wall-clock deadline the call exceeded.
    pub deadline: Instant,
    /// When the epoch callback returned `UpdateDeadline::Interrupt`:
    /// deadline → interrupt is the watchdog wake latency (tick granularity
    /// plus OS scheduling).
    pub interrupt: Instant,
    /// When the guest call returned to the host: interrupt → returned is
    /// the trap/unwind cost.
    pub returned: Instant,
}

impl ModWorker {
    /// Declares the mod's systems and subscriptions (and, with the
    /// `commands` permission, its chat commands).
    pub fn init(&mut self, budget: Duration) -> Result<ModDecl, Error> {
        self.store.data_mut().in_init = true;
        let result = self.call(budget, |guest, store| guest.init(store));
        self.store.data_mut().in_init = false;
        result
    }

    /// The chat commands the mod registered in `init`.
    #[must_use]
    pub fn commands(&self) -> &[CommandDecl] {
        &self.store.data().commands
    }

    /// Delivers a single batch of typed events, including string payloads.
    pub fn on_events(&mut self, events: &[Event], budget: Duration) -> Result<(), Error> {
        self.call(budget, |guest, store| guest.on_events(store, events))
    }

    /// Delivers `message` events in bulk. A mod that exports `guest-messages`
    /// gets them without a host-side or host-to-guest allocation per message;
    /// an older mod gets the same messages as [`Event::Message`] values
    /// through `on-events`, which allocates.
    pub fn on_messages(&mut self, batch: &MessageBatch, budget: Duration) -> Result<(), Error> {
        let messages = std::mem::replace(&mut self.messages, MessageGuest::None);
        let result = match &messages {
            MessageGuest::None => {
                let events: Vec<Event> = batch
                    .iter()
                    .map(|(channel, payload)| Event::Message((channel.into(), payload.to_vec())))
                    .collect();
                self.on_events(&events, budget)
            }
            MessageGuest::Current(m) => self.call(budget, |_, store| {
                m.call_on_messages(store, batch.channels(), batch.headers(), batch.payload())
            }),
            MessageGuest::Previous(m) => self.call(budget, |_, store| {
                m.call_on_messages(store, batch.channels(), batch.headers(), batch.payload())
            }),
        };
        self.messages = messages;
        result
    }

    /// Delivers a chat command of the player `player` to a mod that exports
    /// `guest-commands`; does nothing for one that does not.
    pub fn on_command(
        &mut self,
        player: u64,
        name: &str,
        args: &str,
        budget: Duration,
    ) -> Result<(), Error> {
        let Some(commands) = self.commands.take() else {
            return Ok(());
        };
        let result = self.call(budget, |_, store| {
            commands.call_on_command(store, player, name, args)
        });
        self.commands = Some(commands);
        result
    }

    /// Delivers grid events to a mod that exports `guest-grids`; does nothing
    /// for one that does not.
    pub fn on_grid_events(&mut self, events: &[GridEvent], budget: Duration) -> Result<(), Error> {
        let Some(grids) = self.grids.take() else {
            return Ok(());
        };
        let result = self.call(budget, |_, store| grids.call_on_grid_events(store, events));
        self.grids = Some(grids);
        result
    }

    /// Runs one declared system under a wall-clock hard budget.
    pub fn run_system(&mut self, index: u32, budget: Duration) -> Result<(), Error> {
        self.call(budget, |guest, store| guest.run_system(store, index))
    }

    /// Returns committed region state; pending writes are never visible here.
    pub fn region(&self) -> &Region {
        &self.store.data().region
    }

    /// Timing breakdown of the most recent call, if it ended in a deadline
    /// overrun. `None` after a successful call, a non-deadline trap, or before
    /// the first call.
    pub fn last_interruption(&self) -> Option<InterruptionTiming> {
        let state = self.store.data();
        Some(InterruptionTiming {
            deadline: state.deadline,
            interrupt: state.interrupt_at?,
            returned: state.returned_at?,
        })
    }

    /// Releases the instance and returns committed state, including after a trap.
    pub fn into_region(self) -> Region {
        self.store.into_data().region
    }

    /// Exchanges the region hooks act on: one instance serves every region its
    /// worker ticks, because the state lives in the region, not the guest.
    pub fn swap_region(&mut self, region: &mut Region) {
        std::mem::swap(&mut self.store.data_mut().region, region);
    }

    /// Whether the instance trapped and must be replaced.
    #[must_use]
    pub fn is_trapped(&self) -> bool {
        self.trapped
    }

    fn call<T>(
        &mut self,
        budget: Duration,
        call: impl FnOnce(&GuestWorld, &mut Store<HostState>) -> wasmtime::Result<T>,
    ) -> Result<T, Error> {
        engine_core::zone!("modhost::call");
        if self.trapped {
            return Err(Error::Trapped);
        }
        let deadline = Instant::now()
            .checked_add(budget)
            .ok_or(Error::InvalidBudget)?;
        let _priority = CallPriority::raise();
        let _in_flight = self._watchdog.enter();
        self.store.data_mut().begin(deadline);
        self.store.set_epoch_deadline(1);
        let result = call(&self.guest, &mut self.store);
        let finished = Instant::now();
        if result.is_err() {
            self.trapped = true;
        }
        if finished >= deadline {
            self.store.data_mut().returned_at = Some(finished);
            let discarded_blocks = self.store.data().pending_blocks();
            self.store.data_mut().discard();
            return Err(Error::Deadline {
                overrun: finished.duration_since(deadline),
                discarded_blocks,
            });
        }
        match result {
            Ok(value) => {
                self.store.data_mut().commit()?;
                Ok(value)
            }
            Err(error) => {
                self.store.data_mut().discard();
                let limits = &self.store.data().limits;
                Err(if limits.denied {
                    Error::MemoryLimit {
                        memory_mb: (limits.memory_bytes / (1024 * 1024)) as u32,
                        cause: error,
                    }
                } else {
                    Error::Runtime(error)
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_parks_while_idle_and_ticks_while_in_flight() {
        let host = ModHost::new().expect("host");
        let idle_ticks = host.watchdog.tick_count();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            host.watchdog.tick_count(),
            idle_ticks,
            "an idle watchdog must park, not tick"
        );
        let guard = host.watchdog.enter();
        thread::sleep(Duration::from_millis(50));
        assert!(
            host.watchdog.tick_count() > idle_ticks,
            "an in-flight watchdog must tick"
        );
        drop(guard);
        let settled = host.watchdog.tick_count();
        thread::sleep(Duration::from_millis(50));
        // A tick already sleeping when the counter dropped may still land.
        assert!(host.watchdog.tick_count() <= settled + 1);
    }
}
