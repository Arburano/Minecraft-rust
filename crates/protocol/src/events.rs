//! The events channel: reliable, ordered messages (chat, block edits, column
//! unloads). Block edits travel here rather than in input datagrams because
//! each one must arrive exactly once; T2-04 builds prediction and rollback on
//! the `seq` numbers.

use bitcode::{Decode, Encode};

use crate::{
    BlockXyz, ColumnXz, LodSectionKey, MAX_VOXEL_LOD_LEVEL, Message, ProtocolError, check,
    check_text,
};

/// Longest chat message, in bytes.
pub const MAX_CHAT_LEN: usize = 256;
/// Most block changes in one message.
pub const MAX_BLOCK_CHANGES: usize = 4096;
/// Most far-LOD tiles one request asks for (T1-28).
pub const MAX_LOD_REQUEST: usize = 32;
/// Most voxel LOD sections one request asks for (T1-59, ADR-0023).
pub const MAX_LOD_SECTION_REQUEST: usize = 32;
/// Voxel LOD sections in one [`ServerEvent::LodSectionsChanged`] at most.
pub const MAX_LOD_SECTIONS_CHANGED: usize = 1024;

/// A far-LOD height tile (T1-28, `lod.md`): level 1 ..= 5 and its position
/// in tiles of that level.
#[derive(Encode, Decode, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LodTileXz {
    /// Level (samples every `2^(level+1)` blocks).
    pub level: u8,
    /// Tile x.
    pub x: i32,
    /// Tile z.
    pub z: i32,
}

/// One changed block, with the state as a number of [`crate::RegistrySync`].
#[derive(Encode, Decode, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BlockChange {
    /// Where.
    pub pos: BlockXyz,
    /// The new state.
    pub state: u16,
}

/// Inventory slots (T1-58): the hotbar's 9, then three rows of 9.
pub const INVENTORY_SLOTS: usize = 36;
/// Most items in one inventory slot.
pub const MAX_STACK: u8 = 64;

/// One inventory slot on the wire (T1-58): an item as a state number of
/// [`crate::RegistrySync`] and a count; `count == 0` is an empty slot.
#[derive(Encode, Decode, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WireStack {
    /// The item: the first state of its block.
    pub state: u16,
    /// How many, `0..=MAX_STACK`.
    pub count: u8,
}

/// A change the player makes in the inventory screen (T1-58).
#[derive(Encode, Decode, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InventoryAction {
    /// Move `count` items from slot `from` to slot `to` (merge, split, or
    /// swap whole stacks).
    Move {
        /// Source slot.
        from: u8,
        /// Target slot.
        to: u8,
        /// Items, at least 1.
        count: u8,
    },
    /// Creative: put `stack` into `slot` (count 0 empties it).
    Set {
        /// The slot.
        slot: u8,
        /// The new content.
        stack: WireStack,
    },
}

/// Client → server events.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub enum ClientEvent {
    /// A chat line.
    Chat {
        /// Text.
        text: String,
    },
    /// The player broke a block (predicted on the client).
    Dig {
        /// Client sequence number, echoed in [`ServerEvent::BlockAck`].
        seq: u32,
        /// The dimension the client saw the block in (edits made just
        /// before a travel are refused, T4-02).
        dimension: u8,
        /// The block.
        pos: BlockXyz,
    },
    /// The player placed a block (predicted on the client).
    Place {
        /// Client sequence number.
        seq: u32,
        /// The dimension the client saw the cell in.
        dimension: u8,
        /// The cell that receives the block.
        pos: BlockXyz,
        /// The placed state.
        state: u16,
        /// The hotbar slot the block comes from (T1-58): survival uses one
        /// of its items.
        slot: u8,
    },
    /// An inventory change (T1-58). `seq` shares the numbering of `Dig`
    /// and `Place`: [`ServerEvent::Inventory`] acknowledges the last one.
    Inventory {
        /// Client sequence number.
        seq: u32,
        /// The change.
        action: InventoryAction,
    },
    /// Switch to game mode `mode` (0 survival, 1 creative; T1-58), if the
    /// server allows it.
    SetGameMode {
        /// The mode.
        mode: u8,
    },
    /// Send these far-LOD tiles of `dimension` (T1-28), nearest first; each
    /// comes back as a [`crate::ChunkStream::Lod`] stream.
    LodRequest {
        /// The dimension the client is in.
        dimension: u8,
        /// The tiles, at most [`MAX_LOD_REQUEST`].
        tiles: Vec<LodTileXz>,
    },
    /// Stream columns within this Chebyshev radius around the player (the
    /// client's render distance + 2, T1-30). The server keeps it within its
    /// own view distance ([`crate::Spawn::view_distance`]); sent again when
    /// the player changes the render distance or travels.
    ViewDistance {
        /// Radius in columns, at least 2.
        columns: u8,
    },
    /// Send these voxel LOD sections of `dimension` (T1-59, ADR-0023),
    /// nearest first; each comes back as a [`crate::ChunkStream::LodSection`]
    /// stream: a section that is complete and all air as an empty one. A
    /// section whose columns are not all in yet gets no answer (ask again;
    /// a later [`ServerEvent::LodSectionsChanged`] names it too).
    LodSectionRequest {
        /// The dimension the client is in.
        dimension: u8,
        /// The sections, at most [`MAX_LOD_SECTION_REQUEST`].
        sections: Vec<LodSectionKey>,
    },
}

/// Server → client events.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// A chat line.
    Chat {
        /// Sender name (empty for server messages).
        from: String,
        /// Text.
        text: String,
    },
    /// Authoritative block changes in loaded columns of `dimension`.
    BlockChanges {
        /// The dimension ([`crate::Spawn::dimension`]).
        dimension: u8,
        /// The changes.
        changes: Vec<BlockChange>,
    },
    /// The result of a client edit: rejected edits are rolled back.
    BlockAck {
        /// The client's sequence number.
        seq: u32,
        /// Whether the server applied it.
        accepted: bool,
    },
    /// The client may drop this column of `dimension` (out of view).
    ForgetColumn {
        /// The dimension.
        dimension: u8,
        /// The column.
        column: ColumnXz,
    },
    /// Edits changed these far-LOD tiles of `dimension` (T1-43): a client
    /// holding one asks for it again.
    LodChanged {
        /// The dimension.
        dimension: u8,
        /// The tiles, at most [`MAX_LOD_CHANGED`].
        tiles: Vec<LodTileXz>,
    },
    /// The player's whole inventory (T1-58): after a join or travel, and in
    /// each tick that changed it or handled one of the client's `Dig`,
    /// `Place` or `Inventory` events.
    Inventory {
        /// The `seq` of the last such client event handled (0: none yet);
        /// the client replays its later predictions on top.
        ack: u32,
        /// [`INVENTORY_SLOTS`] slots.
        slots: Vec<WireStack>,
    },
    /// The player's game mode (0 survival, 1 creative; T1-58): after a join
    /// or travel and on every change.
    GameMode {
        /// The mode.
        mode: u8,
    },
    /// A moving grid near the player, sent when it comes into range and
    /// after its blocks change (capability `moving_grids`): its storage
    /// record (`moving-structures.md`), at most [`MAX_GRID_RECORD`] bytes.
    Grid {
        /// The dimension.
        dimension: u8,
        /// The grid.
        id: u64,
        /// The record.
        record: Vec<u8>,
    },
    /// The client drops this grid: removed or out of range.
    GridRemoved {
        /// The dimension.
        dimension: u8,
        /// The grid.
        id: u64,
    },
    /// These voxel LOD sections of `dimension` changed or became complete
    /// (T1-59): a client that wants one asks for it with
    /// [`ClientEvent::LodSectionRequest`].
    LodSectionsChanged {
        /// The dimension.
        dimension: u8,
        /// The sections, at most [`MAX_LOD_SECTIONS_CHANGED`].
        sections: Vec<LodSectionKey>,
    },
}

/// Bytes of one [`ServerEvent::Grid`] record at most (a larger grid is not
/// replicated).
pub const MAX_GRID_RECORD: usize = 60 * 1024;

/// Tiles in one [`ServerEvent::LodChanged`] at most.
pub const MAX_LOD_CHANGED: usize = 1024;

impl Message for ClientEvent {
    const MAX_LEN: usize = 1024;

    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Chat { text } => check_text(text, MAX_CHAT_LEN, "chat text"),
            Self::Dig { .. } | Self::Place { .. } => Ok(()),
            Self::Inventory { action, .. } => match *action {
                InventoryAction::Move { from, to, count } => check(
                    usize::from(from) < INVENTORY_SLOTS
                        && usize::from(to) < INVENTORY_SLOTS
                        && (1..=MAX_STACK).contains(&count),
                    "inventory move",
                ),
                InventoryAction::Set { slot, stack } => check(
                    usize::from(slot) < INVENTORY_SLOTS && stack.count <= MAX_STACK,
                    "inventory slot",
                ),
            },
            Self::SetGameMode { mode } => check(*mode <= 1, "game mode"),
            Self::ViewDistance { columns } => check(*columns >= 2, "view distance"),
            Self::LodRequest { tiles, .. } => {
                check(tiles.len() <= MAX_LOD_REQUEST, "LOD request size")?;
                check(
                    tiles.iter().all(|t| (1..=5).contains(&t.level)),
                    "LOD tile level",
                )
            }
            Self::LodSectionRequest { sections, .. } => {
                check(
                    sections.len() <= MAX_LOD_SECTION_REQUEST,
                    "LOD section request size",
                )?;
                check_section_levels(sections)
            }
        }
    }
}

impl Message for ServerEvent {
    const MAX_LEN: usize = 64 * 1024;

    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Chat { from, text } => {
                check_text(from, crate::MAX_NAME_LEN, "chat sender")?;
                check_text(text, MAX_CHAT_LEN, "chat text")
            }
            Self::BlockChanges { changes, .. } => {
                check(changes.len() <= MAX_BLOCK_CHANGES, "too many block changes")
            }
            Self::BlockAck { .. } | Self::ForgetColumn { .. } => Ok(()),
            Self::Inventory { slots, .. } => check(
                slots.len() == INVENTORY_SLOTS && slots.iter().all(|s| s.count <= MAX_STACK),
                "inventory",
            ),
            Self::GameMode { mode } => check(*mode <= 1, "game mode"),
            Self::Grid { record, .. } => {
                check(record.len() <= MAX_GRID_RECORD, "grid record too large")
            }
            Self::GridRemoved { .. } => Ok(()),
            Self::LodChanged { tiles, .. } => {
                check(tiles.len() <= MAX_LOD_CHANGED, "too many changed LOD tiles")
            }
            Self::LodSectionsChanged { sections, .. } => {
                check(
                    sections.len() <= MAX_LOD_SECTIONS_CHANGED,
                    "too many changed LOD sections",
                )?;
                check_section_levels(sections)
            }
        }
    }
}

fn check_section_levels(sections: &[LodSectionKey]) -> Result<(), ProtocolError> {
    check(
        sections
            .iter()
            .all(|k| (1..=MAX_VOXEL_LOD_LEVEL).contains(&k.level)),
        "LOD section level",
    )
}
