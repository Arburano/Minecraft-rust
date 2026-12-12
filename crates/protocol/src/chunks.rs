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

    #[test]
    fn a_voxel_lod_section_round_trips_and_garbage_is_refused() {
        let section: Vec<u8> = (0..900u32).map(|i| (i % 13) as u8).collect();
        let emitters = [
            LodEmitter {
                voxel: 7,
                light: 14,
            },
            LodEmitter {
                voxel: 4095,
                light: 15,
            },
        ];
        let key = LodSectionKey {
            level: 2,
            x: -3,
            y: 1,
            z: 8,
        };
        let p = LodSectionPayload::encode(1, key, &section, &emitters).expect("encodes");
        assert_eq!(
            p.decode().expect("decodes"),
            (section.clone(), emitters.to_vec())
        );
        let msg = ChunkStream::LodSection(p.clone())
            .encode()
            .expect("message");
        assert_eq!(
            ChunkStream::decode(&msg).expect("decodes"),
            ChunkStream::LodSection(p.clone())
        );
        let level = LodSectionPayload {
            key: LodSectionKey { level: 5, ..key },
            ..p.clone()
        };
        assert!(level.decode().is_err());
        let long = LodSectionPayload {
            section_len: 5000,
            ..p.clone()
        };
        assert!(long.decode().is_err(), "section longer than the body");
        let odd = LodSectionPayload {
            section_len: 899,
            ..p.clone()
        };
        assert!(odd.decode().is_err(), "emitters not a multiple of 3");
        let bad_light = LodSectionPayload::encode(
            1,
            key,
            &section,
            &[LodEmitter {
                voxel: 1,
                light: 16,
            }],
        )
        .expect("encodes");
        assert!(bad_light.decode().is_err());
        assert!(
            LodSectionPayload {
                zstd: vec![1, 2, 3],
                ..p
            }
            .decode()
            .is_err()
        );
        let bomb = vec![0u8; MAX_LOD_SECTION_RAW + 1];
        assert!(LodSectionPayload::encode(1, key, &bomb, &[]).is_err());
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

/// Highest voxel LOD level (ADR-0023: levels 1–4, 2ⁿ blocks per voxel).
pub const MAX_VOXEL_LOD_LEVEL: u8 = 4;
/// Largest decompressed voxel LOD section: an encoded palette section
/// (at most 2 bytes per voxel plus a palette) and the emitter list.
pub const MAX_LOD_SECTION_RAW: usize = 64 * 1024;
/// Emitters in one voxel LOD section at most (one per voxel).
pub const MAX_LOD_EMITTERS: usize = 16 * 16 * 16;

/// A voxel LOD section (T1-59, ADR-0023): level 1 ..= 4 and its position in
/// sections of that level, y counted from the world bottom.
#[derive(Encode, Decode, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LodSectionKey {
    /// Level: voxels of `2^level` blocks.
    pub level: u8,
    /// Section x.
    pub x: i32,
    /// Section y, from the world bottom.
    pub y: i32,
    /// Section z.
    pub z: i32,
}

/// A voxel that holds a light emitter: its index in the section (y, z, x
/// order) and the strongest emission under it (ADR-0023 decision 3).
#[derive(Encode, Decode, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodEmitter {
    /// Voxel index, `0..4096`.
    pub voxel: u16,
    /// Block light emitted, `0..=15`.
    pub light: u8,
}

/// One voxel LOD section as sent (`ChunkStream::LodSection`): zstd of the
/// palette section's encoding (`world::Section::encode`, states numbered
/// as in the connection's [`crate::RegistrySync`]) followed by the
/// emitters, each 2 bytes voxel and 1 byte light.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub struct LodSectionPayload {
    /// The dimension.
    pub dimension: u8,
    /// Which section.
    pub key: LodSectionKey,
    /// Bytes of the section encoding inside the decompressed body.
    pub section_len: u32,
    /// zstd of the section encoding, then the emitters.
    pub zstd: Vec<u8>,
}

impl LodSectionPayload {
    /// Compresses an encoded section and its emitters.
    pub fn encode(
        dimension: u8,
        key: LodSectionKey,
        section: &[u8],
        emitters: &[LodEmitter],
    ) -> Result<Self, ProtocolError> {
        check(emitters.len() <= MAX_LOD_EMITTERS, "LOD emitters")?;
        let mut raw = Vec::with_capacity(section.len() + emitters.len() * 3);
        raw.extend_from_slice(section);
        for e in emitters {
            raw.extend_from_slice(&e.voxel.to_le_bytes());
            raw.push(e.light);
        }
        check(raw.len() <= MAX_LOD_SECTION_RAW, "LOD section size")?;
        let zstd = zstd::bulk::compress(&raw, ZSTD_LEVEL)
            .map_err(|e| ProtocolError::Malformed(e.to_string()))?;
        let p = Self {
            dimension,
            key,
            section_len: u32::try_from(section.len())
                .map_err(|_| ProtocolError::Malformed("LOD section size".into()))?,
            zstd,
        };
        p.validate()?;
        Ok(p)
    }

    /// Decompresses: the section encoding and the emitters. Bounded and
    /// never panics on garbage.
    pub fn decode(&self) -> Result<(Vec<u8>, Vec<LodEmitter>), ProtocolError> {
        self.validate()?;
        let mut raw = Vec::new();
        zstd::stream::read::Decoder::new(self.zstd.as_slice())
            .map_err(|e| ProtocolError::Malformed(e.to_string()))?
            .take(MAX_LOD_SECTION_RAW as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| ProtocolError::Malformed(format!("LOD section zstd: {e}")))?;
        check(raw.len() <= MAX_LOD_SECTION_RAW, "LOD section size")?;
        let n = self.section_len as usize;
        check(n <= raw.len(), "LOD section length")?;
        let (section, rest) = raw.split_at(n);
        check(rest.len() % 3 == 0, "LOD emitters")?;
        let emitters: Vec<LodEmitter> = rest
            .chunks_exact(3)
            .map(|b| LodEmitter {
                voxel: u16::from_le_bytes([b[0], b[1]]),
                light: b[2],
            })
            .collect();
        check(
            emitters.iter().all(|e| e.voxel < 4096 && e.light <= 15),
            "LOD emitter",
        )?;
        Ok((section.to_vec(), emitters))
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        check(
            (1..=MAX_VOXEL_LOD_LEVEL).contains(&self.key.level),
            "LOD section level",
        )?;
        check(
            self.section_len as usize <= MAX_LOD_SECTION_RAW,
            "LOD section length",
        )?;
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
    /// A voxel LOD section (T1-59, protocol 12).
    LodSection(LodSectionPayload),
}

impl Message for ChunkStream {
    const MAX_LEN: usize = MAX_COLUMN_COMPRESSED + 64;

    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Column(c) => c.validate(),
            Self::Lod(l) => l.validate(),
            Self::LodSection(l) => l.validate(),
        }
    }
}
