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
    /// The entity id the mod used (0 for a block value).
    pub entity: u64,
    /// The block the value is attached to (`block-components`), else `None`.
    pub block: Option<[i32; 3]>,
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
type Blocks = BTreeMap<[i32; 3], Value>;

/// Mod component values of one region (or of the world, when dormant).
#[derive(Clone, Debug, Default)]
pub struct ModData {
    mods: BTreeMap<String, BTreeMap<String, Entities>>,
    /// Values attached to blocks, anchored at the block's column.
    blocks: BTreeMap<String, BTreeMap<String, Blocks>>,
}

impl ModData {
    /// Whether no value is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mods.is_empty() && self.blocks.is_empty()
    }

    /// The value of `component` of mod `mod_id` on the block `pos`.
    #[must_use]
    pub fn block(&self, mod_id: &str, component: &str, pos: [i32; 3]) -> Option<&[u8]> {
        self.blocks
            .get(mod_id)?
            .get(component)?
            .get(&pos)
            .map(|v| v.bytes.as_slice())
    }

    /// The blocks that have `component` of mod `mod_id`, with their values,
    /// ascending by position.
    pub fn blocks<'a>(
        &'a self,
        mod_id: &str,
        component: &str,
    ) -> impl Iterator<Item = ([i32; 3], &'a [u8])> + 'a {
        self.blocks
            .get(mod_id)
            .and_then(|c| c.get(component))
            .into_iter()
            .flat_map(|b| b.iter().map(|(&pos, v)| (pos, v.bytes.as_slice())))
    }

    /// Writes (or with `None` removes) a value attached to a block. It belongs
    /// to the block's column.
    pub fn set_block(
        &mut self,
        mod_id: &str,
        component: &str,
        pos: [i32; 3],
        bytes: Option<Vec<u8>>,
        stamp: u64,
    ) {
        match bytes {
            Some(bytes) => {
                let value = Value {
                    anchor: column_of(pos),
                    stamp,
                    bytes,
                };
                if let Some(held) = self
                    .blocks
                    .get_mut(mod_id)
                    .and_then(|c| c.get_mut(component))
                    .and_then(|b| b.get_mut(&pos))
                {
                    *held = value;
                    return;
                }
                self.blocks
                    .entry(mod_id.to_owned())
                    .or_default()
                    .entry(component.to_owned())
                    .or_default()
                    .insert(pos, value);
            }
            None => {
                if let Some(components) = self.blocks.get_mut(mod_id) {
                    if let Some(values) = components.get_mut(component) {
                        values.remove(&pos);
                        if values.is_empty() {
                            components.remove(component);
                        }
                    }
                    if components.is_empty() {
                        self.blocks.remove(mod_id);
                    }
                }
            }
        }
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
        let value = Value {
            anchor: record.anchor,
            stamp: record.stamp,
            bytes: record.bytes,
        };
        if let Some(pos) = record.block {
            let blocks = self
                .blocks
                .entry(record.mod_id)
                .or_default()
                .entry(record.component)
                .or_default();
            if blocks
                .get(&pos)
                .is_none_or(|held| held.stamp <= value.stamp)
            {
                blocks.insert(pos, value);
            }
            return;
        }
        let entities = self
            .mods
            .entry(record.mod_id)
            .or_default()
            .entry(record.component)
            .or_default();
        if entities
            .get(&record.entity)
            .is_none_or(|held| held.stamp <= value.stamp)
        {
            entities.insert(record.entity, value);
        }
    }

    /// Every value, in key order: the entities', then the blocks'.
    #[must_use]
    pub fn records(&self) -> Vec<Record> {
        let mut out = self.records_where(|_| true);
        out.extend(self.block_records());
        out
    }

    /// Copies of the values attached to blocks.
    #[must_use]
    pub fn block_records(&self) -> Vec<Record> {
        let mut out = Vec::new();
        for (mod_id, components) in &self.blocks {
            for (component, blocks) in components {
                for (&pos, v) in blocks {
                    out.push(Record {
                        mod_id: mod_id.clone(),
                        component: component.clone(),
                        entity: 0,
                        block: Some(pos),
                        anchor: v.anchor,
                        stamp: v.stamp,
                        bytes: v.bytes.clone(),
                    });
                }
            }
        }
        out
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
                        block: None,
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
        self.blocks.clear();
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

fn column_of(pos: [i32; 3]) -> ColumnPos {
    ColumnPos {
        x: pos[0].div_euclid(16),
        z: pos[2].div_euclid(16),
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

    #[test]
    fn block_values_live_apart_and_anchor_at_their_column() {
        let mut data = ModData::default();
        data.set_block("m", "m:c", [-1, 5, 32], Some(vec![1]), 1);
        data.set("m", "m:c", 0, vec![2], || ColumnPos { x: 0, z: 0 }, 1);
        assert_eq!(data.block("m", "m:c", [-1, 5, 32]), Some(&[1][..]));
        // Entity operations never touch block values.
        assert_eq!(data.entities("m", "m:c").collect::<Vec<_>>(), [0]);
        assert_eq!(data.take_entity(0).len(), 1);
        let records = data.records();
        assert_eq!(records[0].block, Some([-1, 5, 32]));
        assert_eq!(records[0].anchor, ColumnPos { x: -1, z: 2 });
        let mut copy = ModData::default();
        copy.insert(records[0].clone());
        assert_eq!(copy.blocks("m", "m:c").count(), 1);
        data.set_block("m", "m:c", [-1, 5, 32], None, 2);
        assert!(data.is_empty());
    }
}
