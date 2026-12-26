//! The typed API: a mod declares its components, systems and event handlers in
//! `#[mod_init]`; systems read components through [`Query`] and write the
//! world in batches.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::TypeId;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use crate::data::Data;
use crate::engine::api::types::{BlockChange, BlockPos, Event, EventKind, Phase};
use crate::engine::api::{block_components, commands, components, grids, host_log, world_access};
use crate::exports::engine::api::guest::{ModDecl, SystemDecl};

impl BlockPos {
    /// The position moved by the given steps.
    #[must_use]
    pub fn offset(self, x: i32, y: i32, z: i32) -> Self {
        Self {
            x: self.x.saturating_add(x),
            y: self.y.saturating_add(y),
            z: self.z.saturating_add(z),
        }
    }

    /// One block up.
    #[must_use]
    pub fn up(self) -> Self {
        self.offset(0, 1, 0)
    }

    /// One block down.
    #[must_use]
    pub fn down(self) -> Self {
        self.offset(0, -1, 0)
    }
}

impl PartialEq for BlockPos {
    fn eq(&self, other: &Self) -> bool {
        (self.x, self.y, self.z) == (other.x, other.y, other.z)
    }
}

impl Eq for BlockPos {}

impl PartialOrd for BlockPos {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BlockPos {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        (self.x, self.y, self.z).cmp(&(other.x, other.y, other.z))
    }
}

/// A mod's component type; derive it.
pub trait Component: Data + 'static {
    /// Whether the host sends it to clients.
    const REPLICATE: bool;
}

/// The stable network id of an entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entity(pub u64);

/// A block was broken.
#[derive(Clone, Copy, Debug)]
pub struct BlockBroken {
    /// Who broke it.
    pub entity: Entity,
    /// Where.
    pub pos: BlockPos,
    /// What was there.
    pub state: u16,
}

/// A block was placed.
#[derive(Clone, Copy, Debug)]
pub struct BlockPlaced {
    /// Who placed it.
    pub entity: Entity,
    /// Where.
    pub pos: BlockPos,
    /// What was placed.
    pub state: u16,
}

/// An entity was damaged (not sent yet: the engine has no damage).
#[derive(Clone, Copy, Debug)]
pub struct EntityDamaged {
    /// The entity.
    pub entity: Entity,
    /// How much.
    pub amount: f32,
}

/// A player joined the region's world.
#[derive(Clone, Copy, Debug)]
pub struct PlayerJoined(pub Entity);

/// A player left it.
#[derive(Clone, Copy, Debug)]
pub struct PlayerLeft(pub Entity);

/// A message from `send_to`.
#[derive(Clone, Copy, Debug)]
pub struct Message<'a> {
    /// The channel, `<mod id>:<name>`.
    pub channel: &'a str,
    /// The payload.
    pub payload: &'a [u8],
}

impl Message<'_> {
    /// The payload as a value.
    #[must_use]
    pub fn decode<D: Data>(&self) -> Option<D> {
        D::from_bytes(self.payload)
    }
}

/// An event a mod can subscribe to with [`ModApp::on`].
pub trait Subscription: Sized {
    /// Its kind in the contract.
    const KIND: EventKind;

    /// Reads it from a raw event of the same kind.
    fn from_event(event: &Event) -> Option<Self>;
}

macro_rules! subscription {
    ($type:ident, $kind:ident, $pattern:pat => $value:expr) => {
        impl Subscription for $type {
            const KIND: EventKind = EventKind::$kind;

            fn from_event(event: &Event) -> Option<Self> {
                match *event {
                    $pattern => Some($value),
                    _ => None,
                }
            }
        }
    };
}

subscription!(BlockBroken, BlockBroken, Event::BlockBroken((e, pos, state)) => BlockBroken { entity: Entity(e), pos, state });
subscription!(BlockPlaced, BlockPlaced, Event::BlockPlaced((e, pos, state)) => BlockPlaced { entity: Entity(e), pos, state });
subscription!(EntityDamaged, EntityDamaged, Event::EntityDamaged((e, amount)) => EntityDamaged { entity: Entity(e), amount });
subscription!(PlayerJoined, PlayerJoined, Event::PlayerJoined(e) => PlayerJoined(Entity(e)));
subscription!(PlayerLeft, PlayerLeft, Event::PlayerLeft(e) => PlayerLeft(Entity(e)));

/// A chat command a player ran.
#[derive(Clone, Copy, Debug)]
pub struct Command<'a> {
    /// The player.
    pub player: Entity,
    /// What follows the command's name.
    pub args: &'a str,
}

/// The region a hook acts on. Block writes are collected and sent to the host
/// in one call when the hook ends (or before a read).
pub struct Region {
    /// Component types and the ids the host gave them.
    ids: Vec<(TypeId, u32)>,
    changes: Vec<BlockChange>,
}

impl Region {
    fn id<C: Component>(&self) -> u32 {
        // An unregistered type gets an id the host rejects, so the mistake
        // shows as a failed hook.
        self.ids
            .iter()
            .find(|(t, _)| *t == TypeId::of::<C>())
            .map_or(u32::MAX, |(_, id)| *id)
    }

    /// Whether the position is in this region.
    #[must_use]
    pub fn contains(&self, pos: BlockPos) -> bool {
        world_access::region_contains(pos)
    }

    /// The block state at `pos`, or `None` outside the region.
    pub fn block(&mut self, pos: BlockPos) -> Option<u16> {
        self.blocks(&[pos])?.first().copied()
    }

    /// The block states at `positions`, in one call; `None` if any is outside.
    pub fn blocks(&mut self, positions: &[BlockPos]) -> Option<Vec<u16>> {
        self.flush();
        world_access::get_blocks(positions).ok()
    }

    /// The id of a block state by name (`mod:block`).
    #[must_use]
    pub fn state_id(&self, name: &str) -> Option<u16> {
        world_access::state_id(name).ok()
    }

    /// Changes a block when the hook succeeds.
    pub fn set_block(&mut self, pos: BlockPos, state: u16) {
        self.changes.push(BlockChange { pos, state });
    }

    /// Sends the collected block changes to the host.
    fn flush(&mut self) {
        if !self.changes.is_empty() {
            // A refused write also fails the hook on the host.
            let _ = world_access::set_blocks(&self.changes);
            self.changes.clear();
        }
    }

    /// Sends `value` to whichever region owns `pos`; it arrives next tick as a
    /// [`Message`] on `channel`.
    pub fn send_to<D: Data>(&mut self, pos: BlockPos, channel: &str, value: &D) {
        world_access::send_to(pos, channel, &value.to_bytes());
    }

    /// The component on the block at `pos`.
    #[must_use]
    pub fn get<C: Component>(&self, pos: BlockPos) -> Option<C> {
        let values = block_components::get(self.id::<C>(), &[pos]).ok()?;
        C::from_bytes(values.first()?.as_deref()?)
    }

    /// The number of blocks of this region with `C` and the sum of `amount`
    /// over them.
    #[must_use]
    pub fn sum<C: Component>(&self, amount: impl Fn(&C) -> u64) -> (usize, u64) {
        block_components::query(self.id::<C>())
            .iter()
            .filter_map(|(_, bytes)| C::from_bytes(bytes))
            .fold((0, 0), |(count, total), value| {
                (count + 1, total.saturating_add(amount(&value)))
            })
    }

    /// Attaches the component to the block at `pos`.
    pub fn set<C: Component>(&mut self, pos: BlockPos, value: &C) {
        let _ = block_components::set(self.id::<C>(), &[(pos, Some(value.to_bytes()))]);
    }

    /// Removes the component from the block at `pos`.
    pub fn remove<C: Component>(&mut self, pos: BlockPos) {
        let _ = block_components::set(self.id::<C>(), &[(pos, None)]);
    }

    /// A chat line to a player (needs the `commands` permission).
    pub fn reply(&mut self, player: Entity, text: &str) {
        let _ = commands::reply(player.0, text);
    }

    /// Writes a line to the server's log.
    pub fn log(&self, level: host_log::Level, message: &str) {
        host_log::log(level, message);
    }
}

/// What a [`Query`] matches: `(&BlockPos, &C)`, `(&BlockPos, &mut C)`,
/// `(&Entity, &C)` or `(&Entity, &mut C)`.
pub trait QueryData {
    /// What a value is attached to.
    type Key: Copy + Ord;
    /// The component.
    type Comp: Component;

    #[doc(hidden)]
    fn load(id: u32) -> Vec<(Self::Key, Vec<u8>)>;
    #[doc(hidden)]
    fn store(id: u32, values: Vec<(Self::Key, Vec<u8>)>);
}

/// A [`QueryData`] with `&mut C`.
pub trait Writable: QueryData {}

fn load_blocks(id: u32) -> Vec<(BlockPos, Vec<u8>)> {
    block_components::query(id)
}

fn store_blocks(id: u32, values: Vec<(BlockPos, Vec<u8>)>) {
    let values: Vec<_> = values.into_iter().map(|(p, v)| (p, Some(v))).collect();
    let _ = block_components::set(id, &values);
}

fn load_entities(id: u32) -> Vec<(Entity, Vec<u8>)> {
    let entities = components::query(id);
    components::get(id, &entities)
        .into_iter()
        .zip(entities)
        .filter_map(|(value, e)| Some((Entity(e), value?)))
        .collect()
}

fn store_entities(id: u32, values: Vec<(Entity, Vec<u8>)>) {
    let values: Vec<_> = values.into_iter().map(|(e, v)| (e.0, v)).collect();
    let _ = components::set(id, &values);
}

macro_rules! query_data {
    ($key:ty, $load:ident, $store:ident) => {
        impl<C: Component> QueryData for (&$key, &C) {
            type Key = $key;
            type Comp = C;

            fn load(id: u32) -> Vec<($key, Vec<u8>)> {
                $load(id)
            }

            fn store(id: u32, values: Vec<($key, Vec<u8>)>) {
                $store(id, values);
            }
        }

        impl<C: Component> QueryData for (&$key, &mut C) {
            type Key = $key;
            type Comp = C;

            fn load(id: u32) -> Vec<($key, Vec<u8>)> {
                $load(id)
            }

            fn store(id: u32, values: Vec<($key, Vec<u8>)>) {
                $store(id, values);
            }
        }

        impl<C: Component> Writable for (&$key, &mut C) {}
    };
}

query_data!(BlockPos, load_blocks, store_blocks);
query_data!(Entity, load_entities, store_entities);

struct Row<K, C> {
    key: K,
    value: C,
    changed: bool,
}

/// Every value of one component in this region, loaded in one call before the
/// system and written back in one call when the query is dropped (changed
/// values only).
pub struct Query<D: QueryData> {
    rows: Vec<Row<D::Key, D::Comp>>,
    id: u32,
    data: PhantomData<fn() -> D::Key>,
}

/// Writes the changed values back, in one call.
impl<D: QueryData> Drop for Query<D> {
    fn drop(&mut self) {
        let values: Vec<_> = self
            .rows
            .drain(..)
            .filter(|r| r.changed)
            .map(|r| (r.key, r.value.to_bytes()))
            .collect();
        if !values.is_empty() {
            D::store(self.id, values);
        }
    }
}

/// A value of a query; writing through it marks it for saving.
pub struct Mut<'a, C> {
    value: &'a mut C,
    changed: &'a mut bool,
}

impl<C> Deref for Mut<'_, C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.value
    }
}

impl<C> DerefMut for Mut<'_, C> {
    fn deref_mut(&mut self) -> &mut C {
        *self.changed = true;
        self.value
    }
}

impl<D: QueryData> Query<D> {
    fn load(id: u32) -> Self {
        let rows = D::load(id)
            .into_iter()
            .filter_map(|(key, bytes)| {
                Some(Row {
                    key,
                    value: D::Comp::from_bytes(&bytes)?,
                    changed: false,
                })
            })
            .collect();
        Self {
            rows,
            id,
            data: PhantomData,
        }
    }

    /// The number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there is none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The values in key order.
    pub fn iter(&self) -> impl Iterator<Item = (D::Key, &D::Comp)> {
        self.rows.iter().map(|r| (r.key, &r.value))
    }

    /// The value of `key`.
    #[must_use]
    pub fn get(&self, key: D::Key) -> Option<&D::Comp> {
        let at = self.rows.binary_search_by_key(&key, |r| r.key).ok()?;
        self.rows.get(at).map(|r| &r.value)
    }
}

impl<D: Writable> Query<D> {
    /// The values in key order, writable.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (D::Key, Mut<'_, D::Comp>)> {
        self.rows.iter_mut().map(|r| {
            (
                r.key,
                Mut {
                    value: &mut r.value,
                    changed: &mut r.changed,
                },
            )
        })
    }

    /// The value of `key`, writable.
    pub fn get_mut(&mut self, key: D::Key) -> Option<Mut<'_, D::Comp>> {
        let at = self.rows.binary_search_by_key(&key, |r| r.key).ok()?;
        self.rows.get_mut(at).map(|r| Mut {
            value: &mut r.value,
            changed: &mut r.changed,
        })
    }
}

type SystemFn = Box<dyn FnMut(&mut Region) + Send>;

/// A function that can be a system: `fn(&mut Region)` or
/// `fn(&mut Region, Query<..>)`.
pub trait IntoSystem<Marker> {
    #[doc(hidden)]
    fn into_system(self) -> (SystemFn, Vec<TypeId>, Vec<TypeId>);
}

impl<F: FnMut(&mut Region) + Send + 'static> IntoSystem<()> for F {
    fn into_system(mut self) -> (SystemFn, Vec<TypeId>, Vec<TypeId>) {
        (Box::new(move |region| self(region)), Vec::new(), Vec::new())
    }
}

macro_rules! into_system {
    ($marker:ident, $key:ty, ($($mutable:tt)*)) => {
        #[doc(hidden)]
        pub struct $marker<C>(PhantomData<C>);

        impl<C, F> IntoSystem<$marker<C>> for F
        where
            C: Component,
            F: FnMut(&mut Region, Query<(&$key, &$($mutable)* C)>) + Send + 'static,
        {
            fn into_system(mut self) -> (SystemFn, Vec<TypeId>, Vec<TypeId>) {
                let writes = !stringify!($($mutable)*).is_empty();
                let reads = [TypeId::of::<C>()].to_vec();
                let writes = if writes { reads.clone() } else { Vec::new() };
                let system = move |region: &mut Region| {
                    let query = Query::load(region.id::<C>());
                    self(region, query);
                };
                (Box::new(system), reads, writes)
            }
        }
    };
}

into_system!(BlockRead, BlockPos, ());
into_system!(BlockWrite, BlockPos, (mut));
into_system!(EntityRead, Entity, ());
into_system!(EntityWrite, Entity, (mut));

struct System {
    name: &'static str,
    phase: Phase,
    every: u32,
    run: SystemFn,
    reads: Vec<TypeId>,
    writes: Vec<TypeId>,
}

type EventHandler = Box<dyn FnMut(&mut Region, &Event) + Send>;
type MessageHandler = Box<dyn FnMut(&mut Region, Message<'_>) + Send>;
type CommandHandler = Box<dyn FnMut(&mut Region, Command<'_>) + Send>;
type GridHandler = Box<dyn FnMut(&mut Region, &grids::GridEvent) + Send>;

struct CommandEntry {
    name: &'static str,
    help: &'static str,
    /// Calls the host import; only linked when a mod has commands, so a mod
    /// without them needs no permission.
    register: fn(&str, &str),
    run: CommandHandler,
}

fn register_command(name: &str, help: &str) {
    // A refusal fails `init` on the host.
    let _ = commands::register(name, help);
}

/// What a mod declares in `#[mod_init]`.
#[derive(Default)]
pub struct ModApp {
    components: Vec<(TypeId, &'static str, bool)>,
    systems: Vec<System>,
    events: Vec<(EventKind, EventHandler)>,
    messages: Vec<MessageHandler>,
    commands: Vec<CommandEntry>,
    grid_events: Vec<GridHandler>,
}

impl ModApp {
    /// Declares the component type `C` under `name` (`<mod id>:<name>`).
    pub fn component<C: Component>(&mut self, name: &'static str) -> &mut Self {
        self.components
            .push((TypeId::of::<C>(), name, C::REPLICATE));
        self
    }

    /// Adds a system. Within a phase systems run in the order declared.
    pub fn system<M>(
        &mut self,
        name: &'static str,
        phase: Phase,
        system: impl IntoSystem<M>,
    ) -> &mut Self {
        let (run, reads, writes) = system.into_system();
        self.systems.push(System {
            name,
            phase,
            every: 1,
            run,
            reads,
            writes,
        });
        self
    }

    /// Runs the system added last every `n` ticks.
    pub fn every_n_ticks(&mut self, n: u32) -> &mut Self {
        if let Some(system) = self.systems.last_mut() {
            system.every = n;
        }
        self
    }

    /// Subscribes to an event: `app.on::<BlockPlaced>(on_placed)`.
    pub fn on<E: Subscription>(
        &mut self,
        mut handler: impl FnMut(&mut Region, &E) + Send + 'static,
    ) -> &mut Self {
        self.events.push((
            E::KIND,
            Box::new(move |region, event| {
                if let Some(event) = E::from_event(event) {
                    handler(region, &event);
                }
            }),
        ));
        self
    }

    /// Subscribes to the messages sent to this region.
    pub fn on_message(
        &mut self,
        handler: impl FnMut(&mut Region, Message<'_>) + Send + 'static,
    ) -> &mut Self {
        self.messages.push(Box::new(handler));
        self
    }

    /// Adds the chat command `/name` (needs `[permissions] commands = true`).
    pub fn command(
        &mut self,
        name: &'static str,
        help: &'static str,
        handler: impl FnMut(&mut Region, Command<'_>) + Send + 'static,
    ) -> &mut Self {
        self.commands.push(CommandEntry {
            name,
            help,
            register: register_command,
            run: Box::new(handler),
        });
        self
    }

    /// Receives grid events; the mod must use `#[mod_init(grids)]`.
    pub fn on_grid_events(
        &mut self,
        handler: impl FnMut(&mut Region, &grids::GridEvent) + Send + 'static,
    ) -> &mut Self {
        self.grid_events.push(Box::new(handler));
        self
    }
}

/// The app of this instance. A wasm instance has one thread, so the lock is
/// never contended.
static APP: spin::Mutex<Option<(ModApp, Region)>> = spin::Mutex::new(None);

fn with_app(f: impl FnOnce(&mut ModApp, &mut Region)) {
    if let Some((app, region)) = APP.lock().as_mut() {
        f(app, region);
        region.flush();
    }
}

/// `guest.init`: runs the mod's setup and registers what it declared.
#[doc(hidden)]
pub fn run_init(setup: fn(&mut ModApp)) -> ModDecl {
    let mut app = ModApp::default();
    setup(&mut app);
    let ids: Vec<(TypeId, u32)> = app
        .components
        .iter()
        .filter_map(
            |&(type_id, name, replicate)| match components::register(name, replicate) {
                Ok(id) => Some((type_id, id)),
                Err(e) => {
                    host_log::log(host_log::Level::Error, &format!("{name}: {e:?}"));
                    None
                }
            },
        )
        .collect();
    for command in &app.commands {
        (command.register)(command.name, command.help);
    }
    let names = |types: &[TypeId]| -> Vec<String> {
        types
            .iter()
            .filter_map(|t| app.components.iter().find(|c| c.0 == *t))
            .map(|c| c.1.into())
            .collect()
    };
    let systems = app
        .systems
        .iter()
        .map(|s| SystemDecl {
            name: s.name.into(),
            phase: s.phase,
            reads: names(&s.reads),
            writes: names(&s.writes),
            every_n_ticks: s.every,
        })
        .collect();
    let mut subscribes: Vec<EventKind> = Vec::new();
    for kind in app
        .events
        .iter()
        .map(|(k, _)| *k)
        .chain((!app.messages.is_empty()).then_some(EventKind::Message))
    {
        if !subscribes.contains(&kind) {
            subscribes.push(kind);
        }
    }
    let region = Region {
        ids,
        changes: Vec::new(),
    };
    *APP.lock() = Some((app, region));
    ModDecl {
        systems,
        subscribes,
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

/// `guest.on-events`.
#[doc(hidden)]
pub fn dispatch(events: &[Event]) {
    with_app(|app, region| {
        for event in events {
            if let Event::Message((channel, payload)) = event {
                for handler in &mut app.messages {
                    handler(region, Message { channel, payload });
                }
                continue;
            }
            let kind = kind(event);
            for (_, handler) in app.events.iter_mut().filter(|(k, _)| *k == kind) {
                handler(region, event);
            }
        }
    });
}

/// `guest-messages.on-messages`.
#[doc(hidden)]
pub fn dispatch_messages(channels: &[String], headers: &[u32], payload: &[u8]) {
    with_app(|app, region| {
        for (channel, payload) in crate::messages::iter(channels, headers, payload) {
            for handler in &mut app.messages {
                handler(region, Message { channel, payload });
            }
        }
    });
}

/// `guest.run-system`.
#[doc(hidden)]
pub fn run_system(index: u32) {
    with_app(|app, region| {
        if let Some(system) = app.systems.get_mut(index as usize) {
            (system.run)(region);
        }
    });
}

/// `guest-commands.on-command`.
#[doc(hidden)]
pub fn run_command(player: u64, name: &str, args: &str) {
    with_app(|app, region| {
        if let Some(command) = app.commands.iter_mut().find(|c| c.name == name) {
            let command_line = Command {
                player: Entity(player),
                args,
            };
            (command.run)(region, command_line);
        }
    });
}

/// `guest-grids.on-grid-events`.
#[doc(hidden)]
pub fn dispatch_grid_events(events: &[grids::GridEvent]) {
    with_app(|app, region| {
        for event in events {
            for handler in &mut app.grid_events {
                handler(region, event);
            }
        }
    });
}
