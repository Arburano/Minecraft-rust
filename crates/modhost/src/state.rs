use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use world::coords::BlockPos as WorldPos;
use world::zones::ZoneIndex;
use world::{BlockStateId, ColumnPos, SECTION_SIZE, Section, WorldMap};

use crate::bindings::engine::api::{components, host_log, types, world_access};
use crate::data::ModData;
use crate::effects::{CommandDecl, Effect, GridAccess};
use crate::limits::Limits;
use crate::{ApiError, BlockChange, BlockPos, Error, Settings};

pub(crate) const MAX_WRITES: usize = 16_384;
const MAX_COMPONENTS: usize = 64;
pub(crate) const MAX_COMPONENT_BYTES: usize = 1024 * 1024;

/// What hooks of one region act on: its blocks, its mod data and what the
/// hooks sent.
///
/// The blocks are either a single 16³ section with caller-supplied states (the
/// reference used by tests and benches) or a server region's live columns
/// ([`Region::for_world`], [`Region::swap_map`]).
pub struct Region {
    origin: BlockPos,
    section: Section,
    state_ids: BTreeMap<String, u16>,
    known_states: BTreeSet<u16>,
    map: Option<WorldMap>,
    data: ModData,
    messages: Vec<(BlockPos, String, Vec<u8>)>,
    changes: Vec<(WorldPos, BlockStateId)>,
    home: Option<ColumnPos>,
    stamp: u64,
    zones: Option<Arc<ZoneIndex>>,
    grids: Option<Box<dyn GridAccess>>,
    effects: Vec<Effect>,
}

impl Region {
    /// Creates an empty one-section region with caller-supplied registry
    /// entries; ID 0 is air.
    pub fn new(origin: BlockPos, states: impl IntoIterator<Item = (String, BlockStateId)>) -> Self {
        let state_ids: BTreeMap<_, _> = states.into_iter().map(|(name, id)| (name, id.0)).collect();
        let mut known_states: BTreeSet<_> = state_ids.values().copied().collect();
        known_states.insert(0);
        Self {
            origin,
            section: Section::new(),
            state_ids,
            known_states,
            map: None,
            data: ModData::default(),
            messages: Vec::new(),
            changes: Vec::new(),
            home: None,
            stamp: 0,
            zones: None,
            grids: None,
            effects: Vec::new(),
        }
    }

    /// A region over live columns. `placeholder` is what [`Region::swap_map`]
    /// leaves with the owner of the columns while hooks run.
    #[must_use]
    pub fn for_world(placeholder: WorldMap) -> Self {
        let mut region = Self::scratch();
        region.map = Some(placeholder);
        region
    }

    /// Exchanges the columns hooks act on: the owner lends them for the hooks
    /// and takes them back, without a copy. Does nothing for a section region.
    pub fn swap_map(&mut self, map: &mut WorldMap) {
        if let Some(mine) = &mut self.map {
            std::mem::swap(mine, map);
        }
    }

    /// Sets what new component values are stamped and anchored with: the
    /// current tick, and the column a value of a non-entity belongs to.
    pub fn set_context(&mut self, tick: u64, home: ColumnPos) {
        self.stamp = tick;
        self.home = Some(home);
    }

    /// The zones `zones.at` answers from; `None` without the capability.
    pub fn set_zones(&mut self, zones: Option<Arc<ZoneIndex>>) {
        self.zones = zones;
    }

    pub(crate) fn zones(&self) -> Option<&ZoneIndex> {
        self.zones.as_deref()
    }

    /// Lends the grids `grids` reads; the owner swaps them back out through
    /// [`GridAccess::as_any_mut`].
    pub fn set_grids(&mut self, grids: Option<Box<dyn GridAccess>>) {
        self.grids = grids;
    }

    /// The lent grid view.
    pub fn grids_mut(&mut self) -> Option<&mut Box<dyn GridAccess>> {
        self.grids.as_mut()
    }

    pub(crate) fn grids(&self) -> Option<&dyn GridAccess> {
        self.grids.as_deref()
    }

    /// Moves the effects committed since the last call to the end of `out`.
    pub fn drain_effects(&mut self, out: &mut Vec<Effect>) {
        out.append(&mut self.effects);
    }

    /// Reads a committed block or returns an out-of-region error.
    pub fn get_block(&self, pos: BlockPos) -> Result<BlockStateId, ApiError> {
        match &self.map {
            Some(map) => map
                .get_block(world_pos(pos))
                .ok_or(ApiError::OutOfRegion(pos)),
            None => self.index(pos).map(|index| self.section.get(index)),
        }
    }

    /// Returns the committed section for reference comparisons and tick work
    /// (a section region).
    pub fn section(&self) -> &Section {
        &self.section
    }

    /// The component values of this region.
    #[must_use]
    pub fn data(&self) -> &ModData {
        &self.data
    }

    /// The component values of this region, to move or load them.
    pub fn data_mut(&mut self) -> &mut ModData {
        &mut self.data
    }

    /// The empty region an instance holds between hooks.
    pub(crate) fn scratch() -> Self {
        Self::new(BlockPos { x: 0, y: 0, z: 0 }, [])
    }

    /// Takes committed cross-region messages for delivery on the following tick.
    pub fn take_messages(&mut self) -> Vec<(BlockPos, String, Vec<u8>)> {
        std::mem::take(&mut self.messages)
    }

    /// Moves the block changes committed since the last call (only those that
    /// changed a block of a world region) to the end of `out`.
    pub fn drain_changes(&mut self, out: &mut Vec<(WorldPos, BlockStateId)>) {
        out.append(&mut self.changes);
    }

    pub(crate) fn known_state(&self, state: u16) -> bool {
        match &self.map {
            Some(map) => map.registry().contains(BlockStateId(state)),
            None => self.known_states.contains(&state),
        }
    }

    fn state_id(&self, name: &str) -> Option<u16> {
        match &self.map {
            Some(map) => map.registry().state_id(name).map(|s| s.0),
            None => self.state_ids.get(name).copied(),
        }
    }

    fn write(&mut self, pos: BlockPos, state: BlockStateId) {
        match &mut self.map {
            Some(map) => {
                let at = world_pos(pos);
                // Validated when staged: the column is live and the state known.
                if map.set_block(at, state).is_ok_and(|old| old != state) {
                    self.changes.push((at, state));
                }
            }
            None => {
                if let Ok(index) = self.index(pos) {
                    self.section.set(index, state);
                }
            }
        }
    }

    fn index(&self, pos: BlockPos) -> Result<usize, ApiError> {
        let x = i64::from(pos.x) - i64::from(self.origin.x);
        let y = i64::from(pos.y) - i64::from(self.origin.y);
        let z = i64::from(pos.z) - i64::from(self.origin.z);
        let bounds = 0..i64::from(SECTION_SIZE);
        if !bounds.contains(&x) || !bounds.contains(&y) || !bounds.contains(&z) {
            return Err(ApiError::OutOfRegion(pos));
        }
        Ok((x + 16 * z + 256 * y) as usize)
    }

    fn home(&self) -> ColumnPos {
        self.home.unwrap_or(ColumnPos { x: 0, z: 0 })
    }
}

fn world_pos(p: BlockPos) -> WorldPos {
    WorldPos::new(p.x, p.y, p.z)
}

pub(crate) struct HostState {
    pub(crate) region: Region,
    pub(crate) deadline: Instant,
    pub(crate) interrupt_at: Option<Instant>,
    pub(crate) returned_at: Option<Instant>,
    pub(crate) limits: Limits,
    pub(crate) mod_id: Arc<str>,
    /// `init` is running (commands may be registered).
    pub(crate) in_init: bool,
    pub(crate) has_command_export: bool,
    pub(crate) commands: Vec<CommandDecl>,
    pub(crate) effects: Vec<Effect>,
    pub(crate) block_writes: Vec<(u32, [i32; 3], Option<Vec<u8>>)>,
    /// Registered components; the index is the component id. The declared
    /// ones come first.
    component_names: Vec<(String, bool)>,
    declared: usize,
    writes: Vec<(BlockPos, BlockStateId)>,
    component_writes: Vec<(u32, u64, Vec<u8>)>,
    registrations: Vec<(String, bool)>,
    messages: Vec<(BlockPos, String, Vec<u8>)>,
    pub(crate) staged_bytes: usize,
    failure: Option<ApiError>,
}

impl HostState {
    pub(crate) fn new(region: Region, settings: &Settings) -> Self {
        let mut component_names = Vec::with_capacity(MAX_COMPONENTS);
        component_names.extend(settings.components.iter().cloned());
        Self {
            limits: Limits {
                memory_bytes: settings.memory_mb as usize * 1024 * 1024,
                denied: false,
            },
            mod_id: Arc::clone(&settings.mod_id),
            declared: component_names.len(),
            component_names,
            in_init: false,
            has_command_export: settings.has_command_export,
            commands: Vec::new(),
            effects: Vec::new(),
            block_writes: Vec::new(),
            region,
            deadline: Instant::now(),
            interrupt_at: None,
            returned_at: None,
            writes: Vec::with_capacity(MAX_WRITES),
            component_writes: Vec::with_capacity(MAX_WRITES),
            registrations: Vec::with_capacity(MAX_COMPONENTS),
            messages: Vec::with_capacity(MAX_WRITES),
            staged_bytes: 0,
            failure: None,
        }
    }

    pub(crate) fn begin(&mut self, deadline: Instant) {
        self.discard();
        self.deadline = deadline;
        self.interrupt_at = None;
        self.returned_at = None;
        self.limits.denied = false;
    }

    pub(crate) fn pending_blocks(&self) -> usize {
        self.writes.len()
    }

    pub(crate) fn discard(&mut self) {
        self.writes.clear();
        self.component_writes.clear();
        self.registrations.clear();
        self.messages.clear();
        self.effects.clear();
        self.block_writes.clear();
        self.staged_bytes = 0;
        self.failure = None;
    }

    pub(crate) fn commit(&mut self) -> Result<(), Error> {
        if let Some(error) = self.failure.take() {
            self.discard();
            return Err(Error::Transaction(error));
        }
        for (pos, state) in self.writes.drain(..) {
            self.region.write(pos, state);
        }
        self.component_names.append(&mut self.registrations);
        let home = self.region.home();
        let stamp = self.region.stamp;
        for (component, entity, bytes) in self.component_writes.drain(..) {
            // `set` refused unknown ids.
            if let Some((name, _)) = self.component_names.get(component as usize) {
                self.region
                    .data
                    .set(&self.mod_id, name, entity, bytes, || home, stamp);
            }
        }
        for (component, pos, bytes) in self.block_writes.drain(..) {
            if let Some((name, _)) = self.component_names.get(component as usize) {
                self.region
                    .data
                    .set_block(&self.mod_id, name, pos, bytes, stamp);
            }
        }
        self.region.messages.append(&mut self.messages);
        self.region.effects.append(&mut self.effects);
        self.staged_bytes = 0;
        Ok(())
    }

    pub(crate) fn check_deadline(&self) -> wasmtime::Result<()> {
        if Instant::now() >= self.deadline {
            return Err(wasmtime::Error::msg(
                "mod hard deadline exceeded in host import",
            ));
        }
        Ok(())
    }

    /// Whether `id` is registered (or being registered by this hook).
    pub(crate) fn has_component(&self, id: u32) -> bool {
        (id as usize) < self.component_names.len() + self.registrations.len()
    }

    pub(crate) fn component_name(&self, id: u32) -> Option<&str> {
        self.component_names
            .iter()
            .chain(&self.registrations)
            .nth(id as usize)
            .map(|(name, _)| name.as_str())
    }

    /// Whether `id` is `<this mod>:<something>`.
    pub(crate) fn own_namespace(&self, id: &str) -> bool {
        id.strip_prefix(&*self.mod_id)
            .is_some_and(|rest| rest.starts_with(':'))
    }

    pub(crate) fn reject<T>(&mut self, error: ApiError) -> Result<T, ApiError> {
        self.failure = Some(error.clone());
        Err(error)
    }
}

fn same(a: BlockPos, b: BlockPos) -> bool {
    a.x == b.x && a.y == b.y && a.z == b.z
}

impl types::Host for HostState {}

impl world_access::Host for HostState {
    fn get_blocks(
        &mut self,
        positions: Vec<BlockPos>,
    ) -> wasmtime::Result<Result<Vec<u16>, ApiError>> {
        self.check_deadline()?;
        if positions.len() > MAX_WRITES {
            return Ok(Err(ApiError::BudgetExceeded));
        }
        let mut states = Vec::with_capacity(positions.len());
        for pos in positions {
            self.check_deadline()?;
            let committed = match self.region.get_block(pos) {
                Ok(state) => state,
                Err(error) => return Ok(Err(error)),
            };
            states.push(
                self.writes
                    .iter()
                    .rev()
                    .find(|(p, _)| same(*p, pos))
                    .map_or(committed.0, |(_, state)| state.0),
            );
        }
        Ok(Ok(states))
    }

    fn set_blocks(&mut self, changes: Vec<BlockChange>) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if changes.len() > MAX_WRITES - self.writes.len() {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        for change in &changes {
            if let Err(error) = self.region.get_block(change.pos) {
                return Ok(self.reject(error));
            }
            if !self.region.known_state(change.state) {
                return Ok(self.reject(ApiError::UnknownId(change.state.to_string())));
            }
        }
        self.writes.extend(
            changes
                .into_iter()
                .map(|change| (change.pos, BlockStateId(change.state))),
        );
        self.check_deadline()?;
        Ok(Ok(()))
    }

    fn state_id(&mut self, name: String) -> wasmtime::Result<Result<u16, ApiError>> {
        self.check_deadline()?;
        Ok(self.region.state_id(&name).ok_or(ApiError::UnknownId(name)))
    }

    fn region_contains(&mut self, pos: BlockPos) -> wasmtime::Result<bool> {
        self.check_deadline()?;
        Ok(self.region.get_block(pos).is_ok())
    }

    fn send_to(
        &mut self,
        pos: BlockPos,
        channel: String,
        payload: Vec<u8>,
    ) -> wasmtime::Result<()> {
        self.check_deadline()?;
        let bytes = channel.len().saturating_add(payload.len());
        if self.messages.len() >= MAX_WRITES || bytes > MAX_COMPONENT_BYTES - self.staged_bytes {
            self.failure = Some(ApiError::BudgetExceeded);
        } else {
            self.staged_bytes += bytes;
            self.messages.push((pos, channel, payload));
        }
        Ok(())
    }
}

impl components::Host for HostState {
    fn register(
        &mut self,
        name: String,
        replicate: bool,
    ) -> wasmtime::Result<Result<u32, ApiError>> {
        self.check_deadline()?;
        let names = self.component_names.iter().chain(&self.registrations);
        if let Some((index, (_, declared))) = names.enumerate().find(|(_, (n, _))| *n == name) {
            if index < self.declared && *declared != replicate {
                return Ok(self.reject(ApiError::Denied(format!(
                    "{name}: replicate differs from [[component]]"
                ))));
            }
            return Ok(Ok(index as u32));
        }
        if replicate {
            return Ok(self.reject(ApiError::Denied(format!(
                "{name}: a replicated component must be declared in [[component]]"
            ))));
        }
        let index = self.component_names.len() + self.registrations.len();
        if index >= MAX_COMPONENTS || name.len() > 256 {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        self.registrations.push((name, replicate));
        Ok(Ok(index as u32))
    }

    fn get(
        &mut self,
        component: u32,
        entities: Vec<u64>,
    ) -> wasmtime::Result<Vec<Option<Vec<u8>>>> {
        self.check_deadline()?;
        if entities.len() > MAX_WRITES {
            return Err(wasmtime::Error::msg(
                "component read batch exceeds the spike limit",
            ));
        }
        let mut values = Vec::with_capacity(entities.len());
        let mut total_bytes = 0;
        for entity in entities {
            self.check_deadline()?;
            let bytes = self
                .component_writes
                .iter()
                .rev()
                .find(|(c, e, _)| *c == component && *e == entity)
                .map(|(_, _, bytes)| bytes.as_slice())
                .or_else(|| {
                    let (name, _) = self.component_names.get(component as usize)?;
                    self.region.data.get(&self.mod_id, name, entity)
                });
            if let Some(bytes) = bytes {
                if bytes.len() > MAX_COMPONENT_BYTES - total_bytes {
                    return Err(wasmtime::Error::msg(
                        "component read payload exceeds the spike limit",
                    ));
                }
                total_bytes += bytes.len();
            }
            values.push(bytes.map(<[u8]>::to_vec));
        }
        Ok(values)
    }

    fn set(
        &mut self,
        component: u32,
        values: Vec<(u64, Vec<u8>)>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if component as usize >= self.component_names.len() + self.registrations.len() {
            return Ok(self.reject(ApiError::UnknownId(component.to_string())));
        }
        let bytes = values
            .iter()
            .fold(0usize, |sum, (_, value)| sum.saturating_add(value.len()));
        if values.len() > MAX_WRITES - self.component_writes.len()
            || bytes > MAX_COMPONENT_BYTES - self.staged_bytes
        {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        self.staged_bytes += bytes;
        self.component_writes.extend(
            values
                .into_iter()
                .map(|(entity, bytes)| (component, entity, bytes)),
        );
        Ok(Ok(()))
    }

    fn query(&mut self, component: u32) -> wasmtime::Result<Vec<u64>> {
        self.check_deadline()?;
        let mut entities = BTreeSet::new();
        let committed = self
            .component_names
            .get(component as usize)
            .into_iter()
            .flat_map(|(name, _)| self.region.data.entities(&self.mod_id, name));
        let staged = self
            .component_writes
            .iter()
            .filter(|(c, _, _)| *c == component)
            .map(|(_, e, _)| *e);
        for e in committed.chain(staged) {
            self.check_deadline()?;
            entities.insert(e);
            if entities.len() > MAX_WRITES {
                return Err(wasmtime::Error::msg(
                    "component query exceeds the spike limit",
                ));
            }
        }
        Ok(entities.into_iter().collect())
    }
}

impl host_log::Host for HostState {
    fn log(&mut self, _level: host_log::Level, _message: String) -> wasmtime::Result<()> {
        self.check_deadline()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> HostState {
        let mut state = HostState::new(
            Region::new(
                BlockPos { x: 0, y: 0, z: 0 },
                [("test:block".into(), BlockStateId(1))],
            ),
            &Settings::default(),
        );
        state.begin(Instant::now() + std::time::Duration::from_secs(10));
        state
    }

    #[test]
    fn coordinate_bounds_do_not_overflow() {
        let region = Region::new(
            BlockPos {
                x: i32::MIN,
                y: 0,
                z: 0,
            },
            [],
        );
        assert!(
            region
                .index(BlockPos {
                    x: i32::MAX,
                    y: 0,
                    z: 0
                })
                .is_err()
        );
        assert_eq!(
            region
                .index(BlockPos {
                    x: i32::MIN + 15,
                    y: 15,
                    z: 15
                })
                .expect("inside"),
            4095
        );
    }

    #[test]
    fn reads_see_staged_changes_but_region_does_not() -> wasmtime::Result<()> {
        use world_access::Host;
        let mut state = state();
        let pos = BlockPos { x: 0, y: 0, z: 0 };
        assert!(
            state
                .set_blocks(vec![BlockChange { pos, state: 1 }])?
                .is_ok()
        );
        assert_eq!(state.get_blocks(vec![pos])?.expect("valid read"), vec![1]);
        assert_eq!(
            state.region.get_block(pos).expect("inside"),
            BlockStateId::AIR
        );
        state.discard();
        assert_eq!(state.region.section.non_air(), 0);
        Ok(())
    }

    #[test]
    fn unknown_state_invalidates_whole_transaction() -> wasmtime::Result<()> {
        use world_access::Host;
        let mut state = state();
        let pos = BlockPos { x: 0, y: 0, z: 0 };
        assert!(
            state
                .set_blocks(vec![BlockChange { pos, state: 1 }])?
                .is_ok()
        );
        assert!(
            state
                .set_blocks(vec![BlockChange { pos, state: 2 }])?
                .is_err()
        );
        assert!(state.commit().is_err());
        assert_eq!(state.region.section.non_air(), 0);
        Ok(())
    }

    #[test]
    fn components_and_messages_commit_or_discard_together() -> wasmtime::Result<()> {
        let mut state = state();
        let component = components::Host::register(&mut state, "test:data".into(), false)?
            .expect("registration");
        assert!(
            components::Host::set(&mut state, component, vec![(3, vec![1, 2]), (1, vec![3])])?
                .is_ok()
        );
        assert_eq!(components::Host::query(&mut state, component)?, vec![1, 3]);
        assert_eq!(
            components::Host::get(&mut state, component, vec![3, 9])?,
            vec![Some(vec![1, 2]), None]
        );
        world_access::Host::send_to(
            &mut state,
            BlockPos { x: 16, y: 0, z: 0 },
            "test:message".into(),
            vec![7],
        )?;
        assert!(state.region.data().get("", "test:data", 3).is_none());
        state.commit().expect("valid transaction");
        assert_eq!(
            state.region.data().get("", "test:data", 3),
            Some([1, 2].as_slice())
        );
        assert_eq!(state.region.take_messages().len(), 1);
        assert!(state.region.take_messages().is_empty());
        assert!(components::Host::set(&mut state, component, vec![(3, vec![9])])?.is_ok());
        world_access::Host::send_to(
            &mut state,
            BlockPos { x: 16, y: 0, z: 0 },
            "test:discard".into(),
            vec![0],
        )?;
        state.discard();
        assert_eq!(
            state.region.data().get("", "test:data", 3),
            Some([1, 2].as_slice())
        );
        assert!(state.region.take_messages().is_empty());
        Ok(())
    }

    #[test]
    fn registry_and_region_checks_are_explicit() -> wasmtime::Result<()> {
        use world_access::Host;
        let mut state = state();
        assert_eq!(state.state_id("test:block".into())?.expect("registered"), 1);
        assert!(state.state_id("test:unknown".into())?.is_err());
        assert!(state.region_contains(BlockPos {
            x: 15,
            y: 15,
            z: 15
        })?);
        assert!(!state.region_contains(BlockPos { x: -1, y: 0, z: 0 })?);
        assert!(
            state
                .get_blocks(vec![BlockPos { x: 0, y: 16, z: 0 }])?
                .is_err()
        );
        state.deadline = Instant::now();
        assert!(state.get_blocks(Vec::new()).is_err());
        Ok(())
    }

    #[test]
    fn write_limit_discards_batch() -> wasmtime::Result<()> {
        use world_access::Host;
        let mut state = state();
        let changes = vec![
            BlockChange {
                pos: BlockPos { x: 0, y: 0, z: 0 },
                state: 1
            };
            MAX_WRITES + 1
        ];
        assert!(state.set_blocks(changes)?.is_err());
        assert!(state.commit().is_err());
        assert_eq!(state.region.section.non_air(), 0);
        Ok(())
    }

    #[test]
    fn declared_components_come_first_and_replication_needs_a_declaration() -> wasmtime::Result<()>
    {
        use components::Host;
        let settings = Settings {
            components: [("test:synced".to_owned(), true)].into(),
            ..Settings::default()
        };
        let mut state = HostState::new(Region::scratch(), &settings);
        state.begin(Instant::now() + std::time::Duration::from_secs(10));
        assert_eq!(state.register("test:local".into(), false)?.expect("new"), 1);
        assert_eq!(
            state
                .register("test:synced".into(), true)?
                .expect("declared"),
            0
        );
        state.commit().expect("valid");
        assert!(state.register("test:synced".into(), false)?.is_err());
        assert!(state.commit().is_err());
        assert!(state.register("test:other".into(), true)?.is_err());
        assert!(state.commit().is_err());
        Ok(())
    }
}
