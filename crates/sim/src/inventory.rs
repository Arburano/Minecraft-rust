//! Game modes and the player inventory (T1-58, `docs/architecture/inventory.md`).
//!
//! The server owns every inventory; the client predicts its own by applying
//! the same [`Action`]s with the same [`Inventory::apply`], then replaying
//! those the server has not confirmed on top of each authoritative copy.
//! Both ends therefore run exactly this code.
//!
//! Items are blocks for now: an item is the first state of a block whose
//! file does not say `item = false` (`world::Registry::items`).

use world::BlockStateId;

/// Hotbar slots: inventory slots `0..HOTBAR_SLOTS`.
pub const HOTBAR_SLOTS: usize = 9;
/// All inventory slots: the hotbar, then three rows of nine.
pub const SLOTS: usize = 36;
/// Most items in one slot.
pub const MAX_STACK: u8 = 64;

/// How a player plays (T1-58).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GameMode {
    /// Items run out and are gained by digging; blocks take time to dig;
    /// no flight.
    #[default]
    Survival,
    /// Every item without limit, instant digging without drops, flight.
    Creative,
}

impl GameMode {
    /// Every mode, in switcher order.
    pub const ALL: [Self; 2] = [Self::Survival, Self::Creative];

    /// The next mode in switcher order (wraps around).
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Survival => Self::Creative,
            Self::Creative => Self::Survival,
        }
    }

    /// The mode's wire number.
    #[must_use]
    pub fn to_wire(self) -> u8 {
        match self {
            Self::Survival => 0,
            Self::Creative => 1,
        }
    }

    /// The mode of a wire number.
    #[must_use]
    pub fn from_wire(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Survival),
            1 => Some(Self::Creative),
            _ => None,
        }
    }

    /// The name in files and commands: `survival`, `creative`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Survival => "survival",
            Self::Creative => "creative",
        }
    }

    /// The mode named `name` ([`Self::name`]).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }

    /// Whether the player may fly.
    #[must_use]
    pub fn may_fly(self) -> bool {
        self == Self::Creative
    }

    /// Whether placing uses no items, digging is instant and gives none.
    #[must_use]
    pub fn is_creative(self) -> bool {
        self == Self::Creative
    }
}

/// Items of one kind in one slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ItemStack {
    /// The item: the first state of its block.
    pub item: BlockStateId,
    /// How many, `1..=MAX_STACK`.
    pub count: u8,
}

/// One change to an inventory, applied the same way on both ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// A block of `item` was placed from `slot`: one item is used in
    /// survival.
    Use {
        /// The slot.
        slot: u8,
        /// The item placed.
        item: BlockStateId,
    },
    /// Digging gave `item` (survival).
    Gain {
        /// The item.
        item: BlockStateId,
    },
    /// Moves `count` items from slot `from` to slot `to`: onto an empty
    /// slot or a stack of the same item (up to [`MAX_STACK`]), or swaps two
    /// stacks when the whole stack moves onto another item.
    Move {
        /// Source slot.
        from: u8,
        /// Target slot.
        to: u8,
        /// Items to move, at least 1.
        count: u8,
    },
    /// Creative: puts `stack` into `slot` (`None` empties it).
    Set {
        /// The slot.
        slot: u8,
        /// The new content.
        stack: Option<ItemStack>,
    },
}

/// A player's items: [`SLOTS`] slots, the hotbar first.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Inventory {
    slots: [Option<ItemStack>; SLOTS],
}

impl Default for Inventory {
    fn default() -> Self {
        Self {
            slots: [None; SLOTS],
        }
    }
}

impl Inventory {
    /// An empty inventory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every slot, the hotbar first.
    #[must_use]
    pub fn slots(&self) -> &[Option<ItemStack>; SLOTS] {
        &self.slots
    }

    /// Slot `i` (`None` when empty or out of range).
    #[must_use]
    pub fn get(&self, i: usize) -> Option<ItemStack> {
        self.slots.get(i).copied().flatten()
    }

    /// Puts `stack` into slot `i` without any check (loading saved files and
    /// the server's copy; counts above [`MAX_STACK`] are clamped, 0 empties).
    pub fn put(&mut self, i: usize, stack: Option<ItemStack>) {
        if let Some(s) = self.slots.get_mut(i) {
            *s = stack.filter(|st| st.count > 0).map(|st| ItemStack {
                count: st.count.min(MAX_STACK),
                ..st
            });
        }
    }

    /// Whether every slot is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// Items of `item` in all slots.
    #[must_use]
    pub fn count_of(&self, item: BlockStateId) -> u32 {
        self.slots
            .iter()
            .flatten()
            .filter(|s| s.item == item)
            .map(|s| u32::from(s.count))
            .sum()
    }

    /// Applies `action` in `mode`; `is_item` tells which states are items.
    /// Returns whether it was valid (an invalid action changes nothing).
    pub fn apply(
        &mut self,
        action: &Action,
        mode: GameMode,
        is_item: impl Fn(BlockStateId) -> bool,
    ) -> bool {
        match *action {
            Action::Use { slot, item } => {
                if mode.is_creative() {
                    return true;
                }
                let Some(s) = self.slots.get_mut(usize::from(slot)) else {
                    return false;
                };
                match s {
                    Some(st) if st.item == item => {
                        st.count -= 1;
                        if st.count == 0 {
                            *s = None;
                        }
                        true
                    }
                    _ => false,
                }
            }
            Action::Gain { item } => !mode.is_creative() && is_item(item) && self.gain(item),
            Action::Move { from, to, count } => self.move_items(from, to, count),
            Action::Set { slot, stack } => {
                if !mode.is_creative()
                    || usize::from(slot) >= SLOTS
                    || stack
                        .is_some_and(|s| s.count == 0 || s.count > MAX_STACK || !is_item(s.item))
                {
                    return false;
                }
                self.slots[usize::from(slot)] = stack;
                true
            }
        }
    }

    /// Adds one `item`: onto a stack of it with room, else into the first
    /// empty slot (the hotbar first). `false` when nothing has room.
    fn gain(&mut self, item: BlockStateId) -> bool {
        if let Some(st) = self
            .slots
            .iter_mut()
            .flatten()
            .find(|s| s.item == item && s.count < MAX_STACK)
        {
            st.count += 1;
            return true;
        }
        if let Some(s) = self.slots.iter_mut().find(|s| s.is_none()) {
            *s = Some(ItemStack { item, count: 1 });
            return true;
        }
        false
    }

    fn move_items(&mut self, from: u8, to: u8, count: u8) -> bool {
        let (from, to) = (usize::from(from), usize::from(to));
        if from == to || from >= SLOTS || to >= SLOTS || count == 0 {
            return false;
        }
        let Some(src) = self.slots[from] else {
            return false;
        };
        if count > src.count {
            return false;
        }
        match self.slots[to] {
            None => {
                self.slots[to] = Some(ItemStack { count, ..src });
            }
            Some(dst) if dst.item == src.item => {
                let room = MAX_STACK.saturating_sub(dst.count);
                let n = count.min(room);
                if n == 0 {
                    return false;
                }
                self.slots[to] = Some(ItemStack {
                    count: dst.count + n,
                    ..dst
                });
                let left = src.count - n;
                self.slots[from] = (left > 0).then_some(ItemStack { count: left, ..src });
                return true;
            }
            Some(dst) => {
                if count != src.count {
                    return false;
                }
                self.slots[from] = Some(dst);
                self.slots[to] = Some(src);
                return true;
            }
        }
        let left = src.count - count;
        self.slots[from] = (left > 0).then_some(ItemStack { count: left, ..src });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: BlockStateId = BlockStateId(2);
    const DIRT: BlockStateId = BlockStateId(3);
    const WATER: BlockStateId = BlockStateId(4);

    fn is_item(s: BlockStateId) -> bool {
        s == STONE || s == DIRT
    }

    fn stack(item: BlockStateId, count: u8) -> Option<ItemStack> {
        Some(ItemStack { item, count })
    }

    #[test]
    fn modes_round_trip() {
        for m in GameMode::ALL {
            assert_eq!(GameMode::from_wire(m.to_wire()), Some(m));
            assert_eq!(GameMode::from_name(m.name()), Some(m));
            assert_ne!(m.next(), m);
            assert_eq!(m.next().next(), m);
        }
        assert_eq!(GameMode::from_wire(9), None);
        assert!(GameMode::Creative.may_fly() && !GameMode::Survival.may_fly());
    }

    #[test]
    fn survival_gains_and_uses_items() {
        let mut inv = Inventory::new();
        let s = GameMode::Survival;
        for _ in 0..70 {
            assert!(inv.apply(&Action::Gain { item: STONE }, s, is_item));
        }
        assert_eq!(inv.get(0), stack(STONE, 64));
        assert_eq!(inv.get(1), stack(STONE, 6));
        assert!(inv.apply(&Action::Gain { item: DIRT }, s, is_item));
        assert_eq!(inv.get(2), stack(DIRT, 1));
        // Not an item, and no drops in creative.
        assert!(!inv.apply(&Action::Gain { item: WATER }, s, is_item));
        assert!(!inv.apply(&Action::Gain { item: DIRT }, GameMode::Creative, is_item));
        // Using needs the item in that slot.
        assert!(inv.apply(
            &Action::Use {
                slot: 2,
                item: DIRT
            },
            s,
            is_item
        ));
        assert_eq!(inv.get(2), None);
        assert!(!inv.apply(
            &Action::Use {
                slot: 2,
                item: DIRT
            },
            s,
            is_item
        ));
        assert!(!inv.apply(
            &Action::Use {
                slot: 0,
                item: DIRT
            },
            s,
            is_item
        ));
        assert!(!inv.apply(
            &Action::Use {
                slot: 99,
                item: DIRT
            },
            s,
            is_item
        ));
        // Creative uses nothing.
        assert!(inv.apply(
            &Action::Use {
                slot: 5,
                item: DIRT
            },
            GameMode::Creative,
            is_item
        ));
        assert_eq!(inv.count_of(STONE), 70);
        // Full: nothing has room.
        let mut full = Inventory::new();
        for i in 0..SLOTS {
            full.put(i, stack(DIRT, 64));
        }
        assert!(!full.apply(&Action::Gain { item: STONE }, s, is_item));
        assert!(!full.apply(&Action::Gain { item: DIRT }, s, is_item));
    }

    #[test]
    fn moves_merge_split_and_swap() {
        let s = GameMode::Survival;
        let mut inv = Inventory::new();
        inv.put(0, stack(STONE, 40));
        inv.put(1, stack(STONE, 30));
        inv.put(2, stack(DIRT, 5));
        // Merge up to a full stack; the rest stays.
        assert!(inv.apply(
            &Action::Move {
                from: 0,
                to: 1,
                count: 40
            },
            s,
            is_item
        ));
        assert_eq!(
            (inv.get(0), inv.get(1)),
            (stack(STONE, 6), stack(STONE, 64))
        );
        // A full stack takes nothing.
        assert!(!inv.apply(
            &Action::Move {
                from: 0,
                to: 1,
                count: 1
            },
            s,
            is_item
        ));
        // Split onto an empty slot.
        assert!(inv.apply(
            &Action::Move {
                from: 0,
                to: 9,
                count: 2
            },
            s,
            is_item
        ));
        assert_eq!((inv.get(0), inv.get(9)), (stack(STONE, 4), stack(STONE, 2)));
        // Whole stacks of different items swap; part of one does not.
        assert!(!inv.apply(
            &Action::Move {
                from: 0,
                to: 2,
                count: 1
            },
            s,
            is_item
        ));
        assert!(inv.apply(
            &Action::Move {
                from: 0,
                to: 2,
                count: 4
            },
            s,
            is_item
        ));
        assert_eq!((inv.get(0), inv.get(2)), (stack(DIRT, 5), stack(STONE, 4)));
        // Bad moves change nothing.
        let before = inv.clone();
        for (from, to, count) in [(0, 0, 1), (0, 36, 1), (3, 4, 1), (0, 4, 6), (0, 4, 0)] {
            assert!(!inv.apply(&Action::Move { from, to, count }, s, is_item));
        }
        assert_eq!(inv, before);
    }

    #[test]
    fn creative_sets_slots_with_items_only() {
        let c = GameMode::Creative;
        let mut inv = Inventory::new();
        assert!(inv.apply(
            &Action::Set {
                slot: 3,
                stack: stack(DIRT, 64)
            },
            c,
            is_item
        ));
        assert_eq!(inv.get(3), stack(DIRT, 64));
        assert!(inv.apply(
            &Action::Set {
                slot: 3,
                stack: None
            },
            c,
            is_item
        ));
        assert_eq!(inv.get(3), None);
        for bad in [stack(WATER, 1), stack(DIRT, 0), stack(DIRT, 65)] {
            assert!(!inv.apply(
                &Action::Set {
                    slot: 3,
                    stack: bad
                },
                c,
                is_item
            ));
        }
        assert!(!inv.apply(
            &Action::Set {
                slot: 36,
                stack: stack(DIRT, 1)
            },
            c,
            is_item
        ));
        // Survival may not conjure items.
        let s = GameMode::Survival;
        assert!(!inv.apply(
            &Action::Set {
                slot: 0,
                stack: stack(DIRT, 1)
            },
            s,
            is_item
        ));
        assert!(inv.is_empty());
    }
}
