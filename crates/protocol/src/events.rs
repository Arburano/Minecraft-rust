//! The events channel: reliable, ordered messages (chat, block edits, column
//! unloads). Block edits travel here rather than in input datagrams because
//! each one must arrive exactly once; T2-04 builds prediction and rollback on
//! the `seq` numbers.

use bitcode::{Decode, Encode};

use crate::{BlockXyz, ColumnXz, Message, ProtocolError, check, check_text};

/// Longest chat message, in bytes.
pub const MAX_CHAT_LEN: usize = 256;
/// Most block changes in one message.
pub const MAX_BLOCK_CHANGES: usize = 4096;
/// Most far-LOD tiles one request asks for (T1-28).
pub const MAX_LOD_REQUEST: usize = 32;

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
}

/// Tiles in one [`ServerEvent::LodChanged`] at most.
pub const MAX_LOD_CHANGED: usize = 1024;

impl Message for ClientEvent {
    const MAX_LEN: usize = 1024;

    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Chat { text } => check_text(text, MAX_CHAT_LEN, "chat text"),
            Self::Dig { .. } | Self::Place { .. } => Ok(()),
            Self::ViewDistance { columns } => check(*columns >= 2, "view distance"),
            Self::LodRequest { tiles, .. } => {
                check(tiles.len() <= MAX_LOD_REQUEST, "LOD request size")?;
                check(
                    tiles.iter().all(|t| (1..=5).contains(&t.level)),
                    "LOD tile level",
                )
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
            Self::LodChanged { tiles, .. } => {
                check(tiles.len() <= MAX_LOD_CHANGED, "too many changed LOD tiles")
            }
        }
    }
}
