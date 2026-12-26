//! Mod component values (`engine:api/components`), kept by the host.
//!
//! Keys are the mod id and the component *name*, never load-order indices or
//! the ids a guest gets from `register`, so values survive saving, a reload
//! and a build with another set of mods. Values of a mod that is not loaded
//! stay in the store untouched.

use std::collections::BTreeMap;

use world::ColumnPos;

/// One stored value with where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The mod that wrote it.
    pub mod_id: String,
    /// The component's registered name.
    pub component: String,
    /// The entity id the mod used.
    pub entity: u64,
    /// The column the value belongs to while its entity is not a live entity
    /// (where it was first written).
    pub anchor: ColumnPos,
    /// The tick of the last write: the newer value wins when two meet.
    pub stamp: u64,
    /// The bytes.
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
struct Value {
    anchor: ColumnPos,
    stamp: u64,
    bytes: Vec<u8>,
}

type Entities = BTreeMap<u64, Value>;

/// Mod component values of one region (or of the world, when dormant).
#[derive(Clone, Debug, Default)]
pub struct ModData {
    mods: BTreeMap<String, BTreeMap<String, Entities>>,
}

impl ModData {
    /// Whether no value is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mods.is_empty()
    }

    /// The value of `component` of mod `mod_id` on `entity`.
    #[must_use]
    pub fn get(&self, mod_id: &str, component: &str, entity: u64) -> Option<&[u8]> {
        self.mods
            .get(mod_id)?
            .get(component)?
            .get(&entity)
            .map(|v| v.bytes.as_slice())
    }

    /// The entities that have `component` of mod `mod_id`, ascending.
    pub fn entities<'a>(&'a self, mod_id: &str, component: &str) -> impl Iterator<Item = u64> + 'a {
        self.mods
            .get(mod_id)
            .and_then(|c| c.get(component))
            .into_iter()
            .flat_map(|e| e.keys().copied())
    }

    /// Writes a value. A new key is anchored at `anchor`; an existing one
    /// keeps its anchor. Allocates only for a new key or a longer value.
    pub fn set(
        &mut self,
        mod_id: &str,
        component: &str,
        entity: u64,
        bytes: Vec<u8>,
        anchor: impl FnOnce() -> ColumnPos,
        stamp: u64,
    ) {
        if let Some(value) = self
            .mods
            .get_mut(mod_id)
            .and_then(|c| c.get_mut(component))
            .and_then(|e| e.get_mut(&entity))
        {
            value.bytes = bytes;
            value.stamp = stamp;
            return;
        }
        let value = Value {
            anchor: anchor(),
            stamp,
            bytes,
        };
        self.mods
            .entry(mod_id.to_owned())
            .or_default()
            .entry(component.to_owned())
            .or_default()
            .insert(entity, value);
    }

    /// Adds a record; if the key already has a value, the newer stamp wins.
    pub fn insert(&mut self, record: Record) {
        let entities = self
            .mods
            .entry(record.mod_id)
            .or_default()
            .entry(record.component)
            .or_default();
        match entities.get(&record.entity) {
            Some(held) if held.stamp > record.stamp => {}
            _ => {
                entities.insert(
                    record.entity,
                    Value {
                        anchor: record.anchor,
                        stamp: record.stamp,
                        bytes: record.bytes,
                    },
                );
            }
        }
    }

    /// Every value, in key order.
    #[must_use]
    pub fn records(&self) -> Vec<Record> {
        self.records_where(|_| true)
    }

    /// Copies of the values of the entities `keep` accepts, in key order.
    #[must_use]
    pub fn records_where(&self, keep: impl Fn(u64) -> bool) -> Vec<Record> {
        let mut out = Vec::new();
        for (mod_id, components) in &self.mods {
            for (component, entities) in components {
                for (&entity, v) in entities.iter().filter(|(e, _)| keep(**e)) {
                    out.push(Record {
                        mod_id: mod_id.clone(),
                        component: component.clone(),
                        entity,
                        anchor: v.anchor,
                        stamp: v.stamp,
                        bytes: v.bytes.clone(),
                    });
                }
            }
        }
        out
    }

    /// Removes and returns every value.
    pub fn drain(&mut self) -> Vec<Record> {
        let out = self.records();
        self.mods.clear();
        out
    }

    /// Removes and returns the values of one entity.
    pub fn take_entity(&mut self, entity: u64) -> Vec<Record> {
        if self.mods.is_empty() {
            return Vec::new();
        }
        let out = self.records_where(|e| e == entity);
        for components in self.mods.values_mut() {
            for entities in components.values_mut() {
                entities.remove(&entity);
            }
            components.retain(|_, e| !e.is_empty());
        }
        self.mods.retain(|_, c| !c.is_empty());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_values_win_and_anchors_stay() {
        let a = ColumnPos { x: 1, z: 2 };
        let b = ColumnPos { x: 3, z: 4 };
        let mut data = ModData::default();
        data.set("m", "m:c", 0, vec![1], || a, 5);
        data.set("m", "m:c", 0, vec![2], || b, 6);
        let mut record = data.records()[0].clone();
        assert_eq!((record.anchor, record.stamp), (a, 6));
        record.stamp = 4;
        record.bytes = vec![9];
        data.insert(record.clone());
        assert_eq!(data.get("m", "m:c", 0), Some(&[2][..]));
        record.stamp = 7;
        data.insert(record);
        assert_eq!(data.get("m", "m:c", 0), Some(&[9][..]));
        data.set("m", "m:c", 8, vec![3], || b, 1);
        assert_eq!(data.entities("m", "m:c").collect::<Vec<_>>(), [0, 8]);
        assert_eq!(data.take_entity(0).len(), 1);
        assert_eq!(data.take_entity(8).len(), 1);
        assert!(data.is_empty());
    }
}
