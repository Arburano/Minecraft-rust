//! Host side of the interfaces engine:api 0.2 added: `block-components`,
//! `commands`, `zones` and `grids`. Whether a component may import them is
//! checked before linking (`policy`).

use world::BlockStateId;
use world::coords::BlockPos as WorldPos;
use world::zones::{Area, SpawnEntry, ZoneDef, ZoneRules};

use crate::bindings::engine::api::{block_components, commands, grids, zones};
use crate::effects::{CommandDecl, Effect, GridView, valid_command_name};
use crate::state::{HostState, MAX_COMPONENT_BYTES, MAX_WRITES};
use crate::{ApiError, BlockChange, BlockPos};

/// Most effects (replies, zone and grid requests) of one hook.
const MAX_EFFECTS: usize = 4096;
/// Most commands of one mod.
const MAX_COMMANDS: usize = 64;
/// Longest reply.
const MAX_REPLY: usize = 512;

fn array(p: BlockPos) -> [i32; 3] {
    [p.x, p.y, p.z]
}

impl HostState {
    /// Stages an effect carrying `bytes` of payload.
    fn effect(&mut self, effect: Effect, bytes: usize) -> Result<(), ApiError> {
        if self.effects.len() >= MAX_EFFECTS || bytes > MAX_COMPONENT_BYTES - self.staged_bytes {
            return self.reject(ApiError::BudgetExceeded);
        }
        self.staged_bytes += bytes;
        self.effects.push(effect);
        Ok(())
    }
}

impl block_components::Host for HostState {
    fn set(
        &mut self,
        component: u32,
        values: Vec<(BlockPos, Option<Vec<u8>>)>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if !self.has_component(component) {
            return Ok(self.reject(ApiError::UnknownId(component.to_string())));
        }
        let bytes = values.iter().fold(0usize, |sum, (_, v)| {
            sum.saturating_add(v.as_ref().map_or(0, Vec::len))
        });
        if values.len() > MAX_WRITES - self.block_writes.len()
            || bytes > MAX_COMPONENT_BYTES - self.staged_bytes
        {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        for (pos, _) in &values {
            if let Err(error) = self.region.get_block(*pos) {
                return Ok(self.reject(error));
            }
        }
        self.staged_bytes += bytes;
        self.block_writes.extend(
            values
                .into_iter()
                .map(|(pos, value)| (component, array(pos), value)),
        );
        Ok(Ok(()))
    }

    fn get(
        &mut self,
        component: u32,
        positions: Vec<BlockPos>,
    ) -> wasmtime::Result<Result<Vec<Option<Vec<u8>>>, ApiError>> {
        self.check_deadline()?;
        if positions.len() > MAX_WRITES {
            return Ok(Err(ApiError::BudgetExceeded));
        }
        let mut out = Vec::with_capacity(positions.len());
        let mut total = 0;
        for pos in positions {
            self.check_deadline()?;
            if let Err(error) = self.region.get_block(pos) {
                return Ok(Err(error));
            }
            let key = array(pos);
            let staged = self
                .block_writes
                .iter()
                .rev()
                .find(|(c, p, _)| *c == component && *p == key);
            let value = match staged {
                Some((_, _, value)) => value.clone(),
                None => self
                    .component_name(component)
                    .and_then(|name| self.region.data().block(&self.mod_id, name, key))
                    .map(<[u8]>::to_vec),
            };
            total += value.as_ref().map_or(0, Vec::len);
            if total > MAX_COMPONENT_BYTES {
                return Ok(Err(ApiError::BudgetExceeded));
            }
            out.push(value);
        }
        Ok(Ok(out))
    }

    fn query(&mut self, component: u32) -> wasmtime::Result<Vec<(BlockPos, Vec<u8>)>> {
        self.check_deadline()?;
        let mut all: std::collections::BTreeMap<[i32; 3], Vec<u8>> =
            match self.component_name(component) {
                Some(name) => self
                    .region
                    .data()
                    .blocks(&self.mod_id, name)
                    .map(|(p, v)| (p, v.to_vec()))
                    .collect(),
                None => Default::default(),
            };
        for (c, pos, value) in &self.block_writes {
            if *c == component {
                match value {
                    Some(v) => all.insert(*pos, v.clone()),
                    None => all.remove(pos),
                };
            }
        }
        // Values of blocks outside the live columns sleep with their column.
        all.retain(|p, _| {
            self.region
                .get_block(BlockPos {
                    x: p[0],
                    y: p[1],
                    z: p[2],
                })
                .is_ok()
        });
        if all.len() > MAX_WRITES || all.values().map(Vec::len).sum::<usize>() > MAX_COMPONENT_BYTES
        {
            return Err(wasmtime::Error::msg(
                "block component query exceeds the limit",
            ));
        }
        self.check_deadline()?;
        Ok(all
            .into_iter()
            .map(|(p, v)| {
                (
                    BlockPos {
                        x: p[0],
                        y: p[1],
                        z: p[2],
                    },
                    v,
                )
            })
            .collect())
    }
}

impl commands::Host for HostState {
    fn register(&mut self, name: String, help: String) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if !self.in_init {
            return Ok(self.reject(ApiError::Denied("commands are registered in init".into())));
        }
        if !self.has_command_export {
            return Ok(self.reject(ApiError::Denied(
                "the mod does not export guest-commands".into(),
            )));
        }
        if !valid_command_name(&name) || help.len() > MAX_REPLY {
            return Ok(self.reject(ApiError::Denied(format!("bad command {name:?}"))));
        }
        if self.commands.len() >= MAX_COMMANDS {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        if !self.commands.iter().any(|c| c.name == name) {
            self.commands.push(CommandDecl { name, help });
        }
        Ok(Ok(()))
    }

    fn reply(&mut self, player: u64, text: String) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if text.len() > MAX_REPLY {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        let bytes = text.len();
        Ok(self.effect(Effect::Reply { player, text }, bytes))
    }
}

impl zones::Host for HostState {
    fn at(&mut self, positions: Vec<BlockPos>) -> wasmtime::Result<Vec<zones::Rules>> {
        self.check_deadline()?;
        if positions.len() > MAX_WRITES {
            return Err(wasmtime::Error::msg("zone query exceeds the limit"));
        }
        let index = self.region.zones();
        Ok(positions
            .into_iter()
            .map(|p| {
                let resolved = index
                    .map(|i| i.resolve(WorldPos::new(p.x, p.y, p.z)))
                    .unwrap_or_default();
                zones::Rules {
                    zone: index
                        .zip(resolved.top)
                        .and_then(|(i, top)| i.zone(top))
                        .map(|z| z.id.clone()),
                    build: resolved.build.is_none_or(|(_, v)| v),
                    entry: resolved.entry.is_none_or(|(_, v)| v),
                    pvp: resolved.pvp.is_none_or(|(_, v)| v),
                }
            })
            .collect())
    }

    fn define(&mut self, zone: zones::ZoneDef) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if !self.own_namespace(&zone.id) {
            return Ok(self.reject(ApiError::Denied(format!(
                "{}: not in this mod's namespace",
                zone.id
            ))));
        }
        let bytes = zone.id.len()
            + zone.name.len()
            + zone.areas.len() * size_of::<Area>()
            + zone.members.iter().map(String::len).sum::<usize>();
        let range = |(a, b): (i32, i32)| [a, b];
        let def = ZoneDef {
            id: zone.id,
            name: zone.name,
            priority: zone.priority,
            difficulty: zone.difficulty,
            areas: zone
                .areas
                .into_iter()
                .map(|a| Area {
                    x: range(a.x),
                    z: range(a.z),
                    y: a.y.map(range),
                })
                .collect(),
            members: zone.members,
            rules: ZoneRules {
                build: zone.build,
                entry: zone.entry,
                pvp: zone.pvp,
            },
            spawns: zone.spawns.map(|s| {
                s.into_iter()
                    .map(|s| SpawnEntry {
                        entity: s.entity,
                        weight: s.weight,
                        group: [s.group.0, s.group.1],
                        light: Some([s.light.0, s.light.1]),
                    })
                    .collect()
            }),
            replaces: false,
        };
        if let Err(e) = def.validate() {
            return Ok(self.reject(ApiError::Denied(e.0)));
        }
        Ok(self.effect(Effect::DefineZone(def), bytes))
    }

    fn remove(&mut self, id: String) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if !self.own_namespace(&id) {
            return Ok(self.reject(ApiError::Denied(format!(
                "{id}: not in this mod's namespace"
            ))));
        }
        let bytes = id.len();
        Ok(self.effect(Effect::RemoveZone(id), bytes))
    }
}

fn vec3(v: grids::Vec3) -> Option<[f32; 3]> {
    let out = [v.x, v.y, v.z];
    out.iter().all(|c| c.is_finite()).then_some(out)
}

fn state(view: GridView) -> grids::GridState {
    let v = |v: [f32; 3]| grids::Vec3 {
        x: v[0],
        y: v[1],
        z: v[2],
    };
    grids::GridState {
        position: grids::Dvec3 {
            x: view.position[0],
            y: view.position[1],
            z: view.position[2],
        },
        rotation: grids::Quat {
            x: view.rotation[0],
            y: view.rotation[1],
            z: view.rotation[2],
            w: view.rotation[3],
        },
        velocity: v(view.velocity),
        angular_velocity: v(view.angular_velocity),
        blocks: view.blocks,
        asleep: view.asleep,
    }
}

impl grids::Host for HostState {
    fn list_grids(&mut self) -> wasmtime::Result<Vec<u64>> {
        self.check_deadline()?;
        Ok(self.region.grids().map_or_else(Vec::new, |g| g.ids()))
    }

    fn state(&mut self, ids: Vec<u64>) -> wasmtime::Result<Vec<Option<grids::GridState>>> {
        self.check_deadline()?;
        if ids.len() > MAX_WRITES {
            return Err(wasmtime::Error::msg("grid query exceeds the limit"));
        }
        let grids = self.region.grids();
        Ok(ids
            .into_iter()
            .map(|id| grids.and_then(|g| g.state(id)).map(state))
            .collect())
    }

    fn get_blocks(
        &mut self,
        grid: u64,
        positions: Vec<BlockPos>,
    ) -> wasmtime::Result<Result<Vec<u16>, ApiError>> {
        self.check_deadline()?;
        if positions.len() > MAX_WRITES {
            return Ok(Err(ApiError::BudgetExceeded));
        }
        let mut out = Vec::with_capacity(positions.len());
        for pos in positions {
            self.check_deadline()?;
            match self.region.grids().and_then(|g| g.block(grid, array(pos))) {
                Some(state) => out.push(state),
                None => return Ok(Err(ApiError::UnknownId(format!("grid {grid}")))),
            }
        }
        Ok(Ok(out))
    }

    fn apply_forces(
        &mut self,
        forces: Vec<grids::Force>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        for f in forces {
            let (Some(at), Some(force)) = (vec3(f.at), vec3(f.force)) else {
                return Ok(self.reject(ApiError::Denied("a force must be finite".into())));
            };
            let effect = Effect::Force {
                grid: f.grid,
                at,
                force,
            };
            if let Err(e) = self.effect(effect, 0) {
                return Ok(Err(e));
            }
        }
        Ok(Ok(()))
    }

    fn apply_torques(
        &mut self,
        torques: Vec<(u64, grids::Vec3)>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        for (grid, torque) in torques {
            let Some(torque) = vec3(torque) else {
                return Ok(self.reject(ApiError::Denied("a torque must be finite".into())));
            };
            if let Err(e) = self.effect(Effect::Torque { grid, torque }, 0) {
                return Ok(Err(e));
            }
        }
        Ok(Ok(()))
    }

    fn set_blocks(
        &mut self,
        grid: u64,
        changes: Vec<BlockChange>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if changes.len() > MAX_WRITES {
            return Ok(self.reject(ApiError::BudgetExceeded));
        }
        for c in &changes {
            if !self.region.known_state(c.state) {
                return Ok(self.reject(ApiError::UnknownId(c.state.to_string())));
            }
        }
        let bytes = changes.len() * size_of::<([i32; 3], BlockStateId)>();
        let changes = changes
            .into_iter()
            .map(|c| (array(c.pos), c.state))
            .collect();
        Ok(self.effect(Effect::SetGridBlocks { grid, changes }, bytes))
    }

    fn assemble(
        &mut self,
        seed: BlockPos,
        glue: Vec<u16>,
    ) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        if let Err(error) = self.region.get_block(seed) {
            return Ok(self.reject(error));
        }
        if glue.len() > MAX_WRITES || glue.iter().any(|&s| !self.region.known_state(s)) {
            return Ok(self.reject(ApiError::UnknownId("glue".into())));
        }
        let bytes = glue.len() * 2;
        let seed = array(seed);
        Ok(self.effect(Effect::Assemble { seed, glue }, bytes))
    }

    fn disassemble(&mut self, grid: u64) -> wasmtime::Result<Result<(), ApiError>> {
        self.check_deadline()?;
        Ok(self.effect(Effect::Disassemble(grid), 0))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::Settings;
    use crate::state::Region;

    fn state() -> HostState {
        let settings = Settings {
            mod_id: "m".into(),
            has_command_export: true,
            ..Settings::default()
        };
        let region = Region::new(
            BlockPos { x: 0, y: 0, z: 0 },
            [("m:block".into(), BlockStateId(1))],
        );
        let mut state = HostState::new(region, &settings);
        state.begin(Instant::now() + Duration::from_secs(10));
        state
    }

    fn at(x: i32) -> BlockPos {
        BlockPos { x, y: 1, z: 1 }
    }

    #[test]
    fn block_values_are_staged_read_back_and_committed() -> wasmtime::Result<()> {
        use block_components::Host;
        let mut s = state();
        let c = crate::bindings::engine::api::components::Host::register(
            &mut s,
            "m:flow".into(),
            false,
        )?
        .expect("register");
        s.set(c, vec![(at(2), Some(vec![2])), (at(1), Some(vec![1]))])?
            .expect("inside");
        assert_eq!(
            s.get(c, vec![at(1), at(3)])?.expect("read"),
            [Some(vec![1]), None]
        );
        let all: Vec<i32> = s.query(c)?.into_iter().map(|(p, _)| p.x).collect();
        assert_eq!(all, [1, 2]);
        s.commit().expect("valid");
        assert_eq!(
            s.region.data().block("m", "m:flow", [2, 1, 1]),
            Some(&[2][..])
        );
        s.set(c, vec![(at(2), None)])?.expect("remove");
        s.commit().expect("valid");
        assert_eq!(s.query(c)?.len(), 1);
        assert!(s.set(c, vec![(at(16), Some(vec![1]))])?.is_err());
        assert!(s.commit().is_err());
        Ok(())
    }

    #[test]
    fn commands_only_register_in_init_and_effects_commit_with_the_hook() -> wasmtime::Result<()> {
        use commands::Host;
        let mut s = state();
        assert!(s.register("pipes".into(), String::new())?.is_err());
        s.begin(Instant::now() + Duration::from_secs(10));
        s.in_init = true;
        assert!(s.register("Bad Name".into(), String::new())?.is_err());
        s.register("pipes".into(), "help".into())?.expect("valid");
        assert_eq!(s.commands.len(), 1);
        s.begin(Instant::now() + Duration::from_secs(10));
        s.reply(7, "hi".into())?.expect("reply");
        let mut out = Vec::new();
        s.region.drain_effects(&mut out);
        assert!(out.is_empty());
        s.commit().expect("valid");
        s.region.drain_effects(&mut out);
        assert_eq!(
            out,
            [Effect::Reply {
                player: 7,
                text: "hi".into()
            }]
        );
        Ok(())
    }

    #[test]
    fn zones_are_limited_to_the_mods_namespace() -> wasmtime::Result<()> {
        use zones::Host;
        let mut s = state();
        let zone = |id: &str| zones::ZoneDef {
            id: id.into(),
            name: String::new(),
            priority: 0,
            difficulty: 0,
            areas: vec![zones::Area {
                x: (0, 1),
                z: (0, 1),
                y: None,
            }],
            members: Vec::new(),
            build: Some(false),
            entry: None,
            pvp: None,
            spawns: None,
        };
        assert!(s.define(zone("other:a"))?.is_err());
        assert!(s.commit().is_err());
        s.define(zone("m:a"))?.expect("own");
        assert!(s.remove("core:a".into())?.is_err());
        assert!(s.at(vec![at(0)])?[0].build);
        Ok(())
    }
}
