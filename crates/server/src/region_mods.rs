//! The mod hooks of one region tick (T3-03): events and messages, then the
//! declared systems of each phase, on this region's columns only (ADR-0008).
//!
//! The columns and component values are lent to the host for the hooks and
//! taken back without a copy. A hook's writes apply together, when it returns
//! in time.

use std::collections::HashSet;
use std::time::Duration;

use modhost::{Event, EventKind, Hook, HookOutcome, MessageBatch, Phase, WorkerMods};
use protocol::BlockChange;
use world::{ColumnPos, WorldMap};

use crate::mods::{Mail, ModRuntime, ModStore};
use crate::region::{Region, Shared};

/// What one mod did in one region, since the region was created.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModStat {
    /// Hook calls.
    pub calls: u64,
    /// Ticks in which it was called.
    pub ticks: u64,
    /// Time in its hooks.
    pub total: Duration,
    /// The most time in one tick.
    pub max_tick: Duration,
    /// Time in the current tick.
    now: Duration,
}

/// A region's buffers for mods; nothing is allocated until a mod is there.
#[derive(Default)]
pub struct RegionMods {
    /// The host's view of this region, created at its first hook.
    context: Option<Box<modhost::Region>>,
    /// Events delivered at the start of the next tick.
    pub(crate) events: Vec<Event>,
    /// Messages delivered at the start of the next tick.
    pub(crate) messages: MessageBatch,
    /// Events of one mod's subscriptions, rebuilt per mod.
    filtered: Vec<Event>,
    /// Per mod, in load order.
    pub(crate) stats: Vec<ModStat>,
    changes: Vec<(world::coords::BlockPos, world::BlockStateId)>,
}

/// The instances a region holds for its tick.
pub(crate) struct ModTick<'a> {
    runtime: &'a ModRuntime,
    worker: Box<WorkerMods>,
}

impl ModTick<'_> {
    pub(crate) fn finish(self) {
        self.runtime.give_back(self.worker);
    }
}

fn kind(event: &Event) -> EventKind {
    match event {
        Event::BlockBroken(_) => EventKind::BlockBroken,
        Event::BlockPlaced(_) => EventKind::BlockPlaced,
        Event::EntityDamaged(_) => EventKind::EntityDamaged,
        Event::PlayerJoined(_) => EventKind::PlayerJoined,
        Event::PlayerLeft(_) => EventKind::PlayerLeft,
        Event::Message(_) => EventKind::Message,
    }
}

impl Region {
    /// Takes instances for this tick. `None` without mods, or while the region
    /// has no live column (its events wait).
    pub(crate) fn begin_mods<'a>(&mut self, sh: &Shared<'a>) -> Option<ModTick<'a>> {
        let runtime = sh.mods?;
        if self.map.is_empty() {
            return None;
        }
        let worker = runtime.take()?;
        let home = self.mod_home(sh);
        let context = self.mods.context.get_or_insert_with(|| {
            Box::new(modhost::Region::for_world(WorldMap::new(
                std::sync::Arc::clone(self.map.registry()),
                self.map.bounds(),
            )))
        });
        context.set_context(sh.tick, home);
        self.mods
            .stats
            .resize(runtime.ids().len(), ModStat::default());
        for stat in &mut self.mods.stats {
            stat.now = Duration::ZERO;
        }
        Some(ModTick { runtime, worker })
    }

    /// Where a value of a non-entity written now belongs: the spawn column,
    /// else the column of the first player, else any live column.
    fn mod_home(&self, sh: &Shared<'_>) -> ColumnPos {
        let spawn = ColumnPos {
            x: (sh.spawn[0] / 16.0).floor() as i32,
            z: (sh.spawn[1] / 16.0).floor() as i32,
        };
        if self.map.column(spawn).is_some() {
            return spawn;
        }
        self.player_ids()
            .find_map(|id| self.player(id))
            .map(crate::region::Player::column)
            .filter(|&c| self.map.column(c).is_some())
            .or_else(|| self.map.column_positions().min_by_key(|c| (c.x, c.z)))
            .unwrap_or(spawn)
    }

    /// The hooks of one phase. Before the pre-tick systems, the events and
    /// messages collected since the last tick are delivered.
    pub(crate) fn mod_phase(
        &mut self,
        tick: &mut ModTick<'_>,
        phase: Phase,
        sh: &Shared<'_>,
        edited: &mut HashSet<ColumnPos>,
    ) {
        engine_core::zone!("server::mod_phase");
        let ModTick { runtime, worker } = tick;
        let mods = &mut self.mods;
        let Some(context) = mods.context.as_deref_mut() else {
            return;
        };
        context.swap_map(&mut self.map);
        let mut store = self.ecs.get_resource_or_insert_with(ModStore::default);
        std::mem::swap(context.data_mut(), &mut store.0);
        {
            // Raised priority for the hooks only (T3-01).
            let _scope = worker.mods().host().hook_scope();
            let call = |worker: &mut WorkerMods,
                        stats: &mut [ModStat],
                        context: &mut modhost::Region,
                        index: usize,
                        hook: Hook<'_>| {
                let outcome = worker.call(index, context, hook);
                if let (HookOutcome::Ran { elapsed, .. }, Some(stat)) =
                    (&outcome, stats.get_mut(index))
                {
                    stat.calls += 1;
                    stat.ticks += u64::from(stat.now == Duration::ZERO);
                    stat.now += *elapsed;
                    stat.total += *elapsed;
                    stat.max_tick = stat.max_tick.max(stat.now);
                }
                runtime.report(index, &outcome);
            };
            let count = worker.mods().len();
            if phase == Phase::PreTick && !(mods.events.is_empty() && mods.messages.is_empty()) {
                for index in 0..count {
                    let Some(declared) = worker.declaration(index) else {
                        continue;
                    };
                    mods.filtered.clear();
                    mods.filtered.extend(
                        mods.events
                            .iter()
                            .filter(|e| declared.subscribes.contains(&kind(e)))
                            .cloned(),
                    );
                    let messages = declared.subscribes.contains(&EventKind::Message);
                    if !mods.filtered.is_empty() {
                        let hook = Hook::Events(&mods.filtered);
                        call(worker, &mut mods.stats, context, index, hook);
                    }
                    if messages && !mods.messages.is_empty() {
                        let hook = Hook::Messages(&mods.messages);
                        call(worker, &mut mods.stats, context, index, hook);
                    }
                }
                mods.events.clear();
                mods.messages.clear();
            }
            for index in 0..count {
                let systems = worker.declaration(index).map_or(0, |d| d.systems.len());
                for system in 0..systems {
                    let due = worker
                        .declaration(index)
                        .and_then(|d| d.systems.get(system))
                        .is_some_and(|s| {
                            s.phase == phase && sh.tick % u64::from(s.every_n_ticks.max(1)) == 0
                        });
                    if due {
                        let hook = Hook::System(system as u32);
                        call(worker, &mut mods.stats, context, index, hook);
                    }
                }
            }
        }
        std::mem::swap(context.data_mut(), &mut store.0);
        context.swap_map(&mut self.map);
        context.drain_changes(&mut mods.changes);
        for (pos, state) in mods.changes.drain(..) {
            let column = ColumnPos::of_block(pos);
            edited.insert(column);
            self.out.changes.push((
                column,
                BlockChange {
                    pos: pos.into(),
                    state: state.0,
                },
            ));
        }
        for (pos, channel, payload) in context.take_messages() {
            let column = ColumnPos::of_block(world::coords::BlockPos::new(pos.x, pos.y, pos.z));
            self.out
                .mail
                .push((column, Mail::Message(channel, payload)));
        }
    }

    /// Queues mail that arrived for this region.
    pub(crate) fn receive_mail(&mut self, mail: Mail) {
        match mail {
            Mail::Event(event) => self.mods.events.push(event),
            Mail::Message(channel, payload) => {
                // A batch holds 4 GiB; what does not fit is dropped.
                let _ = self.mods.messages.push(&channel, &payload);
            }
        }
    }
}
