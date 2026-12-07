//! The chunks channel: one unidirectional stream per column, carrying one
//! [`ChunkStream`] message (`networking-protocol.md`: palette sections +
//! zstd level 1).
//!
//! The column body reuses the on-disk record encoding of T1-02
//! (`world::storage::encode_column`), so the server can stream what it loads
//! without re-encoding sections. Changing `world::storage::RECORD_VERSION`
//! (version 2 added the biome index, T1-46) therefore also requires a [`crate::PROTOCOL_VERSION`] bump (the golden
//! files catch it). Light is computed on the client (ADR-0011), so the light
//! blob is normally empty.

use std::io::Read;

use bitcode::{Decode, Encode};
use world::storage::{ColumnRecord, decode_column, encode_column};

use crate::{ColumnXz, Message, ProtocolError, check};

#[cfg(test)]
mod lod_tests {
    use super::*;

    #[test]
    fn a_lod_tile_round_trips_and_garbage_is_refused() {
        let heights: Vec<i16> = (0..LOD_SAMPLES as i16).map(|i| i % 300 - 64).collect();
        let states: Vec<u16> = (0..LOD_SAMPLES as u16).map(|i| i % 7).collect();
        let tile = crate::LodTileXz {
            level: 3,
            x: -4,
            z: 9,
        };
        let p = LodPayload::encode(0, tile, &heights, &states).expect("encodes");
        assert!(p.zstd.len() < LOD_SAMPLES * 4);
        let (h, s) = p.decode().expect("decodes");
        assert_eq!((h, s), (heights.clone(), states.clone()));
        let msg = ChunkStream::Lod(p.clone()).encode().expect("message");
        assert_eq!(
            ChunkStream::decode(&msg).expect("decodes"),
            ChunkStream::Lod(p.clone())
        );
        let bad = LodPayload {
            zstd: vec![1, 2, 3],
            ..p.clone()
        };
        assert!(bad.decode().is_err());
        let level = LodPayload {
            tile: crate::LodTileXz { level: 9, ..tile },
            ..p
        };
        assert!(level.decode().is_err());
        assert!(LodPayload::encode(0, tile, &heights[..10], &states).is_err());
    }
}

/// zstd level for columns on the wire (fast; saves use level 3).
pub const ZSTD_LEVEL: i32 = 1;
/// Largest compressed column payload.
pub const MAX_COLUMN_COMPRESSED: usize = 1 << 20;
/// Largest decompressed column record: a guard against decompression bombs.
/// 8 MiB holds ≈ 1,000 sections even in the uncompressed (direct) form;
/// a 24-section column is far below.
pub const MAX_COLUMN_RAW: usize = 8 << 20;

/// One column as sent: position and the compressed record.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub struct ColumnPayload {
    /// The column; must match the position inside the record.
    pub pos: ColumnXz,
    /// The dimension it belongs to ([`crate::Spawn::dimension`]).
    pub dimension: u8,
    /// zstd-compressed `world::storage` column record. Block states are the
    /// numbers of the connection's [`crate::RegistrySync`].
    pub zstd: Vec<u8>,
}

impl ColumnPayload {
    /// Encodes and compresses a column record of `dimension`.
    pub fn encode(record: &ColumnRecord, dimension: u8) -> Result<Self, ProtocolError> {
        let raw = encode_column(record, 0);
        if raw.len() > MAX_COLUMN_RAW {
            return Err(ProtocolError::TooLarge {
                len: raw.len(),
                max: MAX_COLUMN_RAW,
            });
        }
        let zstd = zstd::bulk::compress(&raw, ZSTD_LEVEL)
            .map_err(|e| ProtocolError::Malformed(e.to_string()))?;
        let payload = Self {
            pos: record.pos.into(),
            dimension,
            zstd,
        };
        payload.validate()?;
        Ok(payload)
    }

    /// Decompresses and decodes the record. Never panics on garbage, and
    /// never allocates more than [`MAX_COLUMN_RAW`] for the record. The
    /// receiver maps the state numbers to its registry with `Section::remap`
    /// and the table from `Registry::remap`.
    pub fn decode(&self) -> Result<ColumnRecord, ProtocolError> {
        self.validate()?;
        let mut raw = Vec::new();
        zstd::stream::read::Decoder::new(self.zstd.as_slice())
            .map_err(|e| ProtocolError::Malformed(e.to_string()))?
            .take(MAX_COLUMN_RAW as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| ProtocolError::Malformed(format!("column zstd: {e}")))?;
        if raw.len() > MAX_COLUMN_RAW {
            return Err(ProtocolError::TooLarge {
                len: raw.len(),
                max: MAX_COLUMN_RAW,
            });
        }
        let (record, _table) =
            decode_column(&raw).map_err(|e| ProtocolError::Malformed(e.to_string()))?;
        check(ColumnXz::from(record.pos) == self.pos, "column position")?;
        Ok(record)
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        if self.zstd.len() > MAX_COLUMN_COMPRESSED {
            return Err(ProtocolError::TooLarge {
                len: self.zstd.len(),
                max: MAX_COLUMN_COMPRESSED,
            });
        }
        Ok(())
    }
}

/// Samples of a far-LOD tile (32 × 32, `lod.md`).
pub const LOD_SAMPLES: usize = 32 * 32;
/// Largest compressed LOD tile.
pub const MAX_LOD_COMPRESSED: usize = 64 * 1024;

/// One far-LOD height tile as sent (T1-28): heights and top-block states of
/// its 32 × 32 samples, row by row, zstd-compressed.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub struct LodPayload {
    /// The dimension.
    pub dimension: u8,
    /// Which tile.
    pub tile: crate::LodTileXz,
    /// zstd of 1,024 little-endian `i16` heights, then 1,024 `u16` states
    /// (numbers of the connection's [`crate::RegistrySync`]).
    pub zstd: Vec<u8>,
}

impl LodPayload {
    /// Packs and compresses a tile's samples.
    pub fn encode(
        dimension: u8,
        tile: crate::LodTileXz,
        heights: &[i16],
        states: &[u16],
    ) -> Result<Self, ProtocolError> {
        check(
            heights.len() == LOD_SAMPLES && states.len() == LOD_SAMPLES,
            "LOD tile samples",
        )?;
        let mut raw = Vec::with_capacity(LOD_SAMPLES * 4);
        for h in heights {
            raw.extend_from_slice(&h.to_le_bytes());
        }
        for s in states {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let zstd = zstd::bulk::compress(&raw, ZSTD_LEVEL)
            .map_err(|e| ProtocolError::Malformed(e.to_string()))?;
        let p = Self {
            dimension,
            tile,
            zstd,
        };
        p.validate()?;
        Ok(p)
    }

    /// Decompresses the samples: heights and states. Bounded and never
    /// panics on garbage.
    pub fn decode(&self) -> Result<(Vec<i16>, Vec<u16>), ProtocolError> {
        self.validate()?;
        let mut raw = Vec::new();
        zstd::stream::read::Decoder::new(self.zstd.as_slice())
            .map_err(|e| ProtocolError::Malformed(e.to_string()))?
            .take(LOD_SAMPLES as u64 * 4 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| ProtocolError::Malformed(format!("LOD zstd: {e}")))?;
        check(raw.len() == LOD_SAMPLES * 4, "LOD tile size")?;
        let (h, s) = raw.split_at(LOD_SAMPLES * 2);
        Ok((
            h.chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect(),
            s.chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect(),
        ))
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        check((1..=5).contains(&self.tile.level), "LOD tile level")?;
        if self.zstd.len() > MAX_LOD_COMPRESSED {
            return Err(ProtocolError::TooLarge {
                len: self.zstd.len(),
                max: MAX_LOD_COMPRESSED,
            });
        }
        Ok(())
    }
}

/// The message of one chunk stream.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub enum ChunkStream {
    /// A full column.
    Column(ColumnPayload),
    /// A far-LOD height tile (T1-28).
    Lod(LodPayload),
}

impl Message for ChunkStream {
    const MAX_LEN: usize = MAX_COLUMN_COMPRESSED + 64;

    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Column(c) => c.validate(),
            Self::Lod(l) => l.validate(),
        }
    }
}
