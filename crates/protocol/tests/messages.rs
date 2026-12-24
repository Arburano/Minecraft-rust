//! T2-01: every message round-trips; the handshake bytes match golden files.
//!
//! Golden files pin the wire format: a failure means the format changed. If
//! that was deliberate, raise `PROTOCOL_VERSION` and refresh them with
//! `UPDATE_GOLDEN=1 cargo test -p protocol --test messages`.

mod common;

use std::path::PathBuf;

use common::*;
use protocol::*;

fn round_trip<M: Message + PartialEq + std::fmt::Debug>(msg: &M) -> Vec<u8> {
    let bytes = msg.encode().expect("encode");
    assert!(bytes.len() <= M::MAX_LEN);
    assert_eq!(&M::decode(&bytes).expect("decode"), msg);
    // Framed form as well.
    let mut framed = Vec::new();
    encode_frame(msg, &mut framed).expect("frame");
    let (body, used) = split_frame(&framed).expect("split").expect("complete");
    assert_eq!(used, framed.len());
    assert_eq!(&M::decode(body).expect("decode framed"), msg);
    bytes
}

#[test]
fn every_message_round_trips() {
    round_trip(&hello());
    round_trip(&ClientControl::Leave);
    for m in [welcome(), registry(), spawn(), kick()] {
        round_trip(&m);
    }
    for n in 1..=MAX_INTENTS {
        round_trip(&input(n));
    }
    round_trip(&entities(0));
    round_trip(&entities(20));
    round_trip(&moving(20));
    round_trip(&corrected());
    for e in client_events() {
        round_trip(&e);
    }
    for e in server_events() {
        round_trip(&e);
    }
    let payload = ColumnPayload::encode(&small_record(), 0).expect("column");
    round_trip(&ChunkStream::Column(payload));
}

#[test]
fn column_payload_round_trips_blocks() {
    let record = small_record();
    let payload = ColumnPayload::encode(&record, 0).expect("encode");
    let back = payload.decode().expect("decode");
    assert_eq!(back.pos, record.pos);
    assert_eq!(back.bounds, record.bounds);
    for (a, b) in back.sections.iter().zip(&record.sections) {
        for i in 0..4096 {
            assert_eq!(a.get(i), b.get(i));
        }
    }
}

#[test]
fn column_payload_with_wrong_position_is_rejected() {
    let mut payload = ColumnPayload::encode(&small_record(), 0).expect("encode");
    payload.pos.x += 1;
    assert!(matches!(
        payload.decode(),
        Err(ProtocolError::Invalid("column position"))
    ));
}

#[test]
fn handshake_header_detects_versions_and_strangers() {
    let ours = HandshakeHeader::current();
    let back = HandshakeHeader::decode(&ours.encode()).expect("decode");
    assert_eq!(back, ours);
    assert_eq!(back.check(), Ok(()));

    let newer = HandshakeHeader {
        protocol: PROTOCOL_VERSION + 1,
    };
    let err = HandshakeHeader::decode(&newer.encode())
        .expect("decode")
        .check()
        .expect_err("mismatch");
    assert!(err.to_string().contains("Update the game"), "{err}");

    assert_eq!(
        HandshakeHeader::decode(b"GET / HTTP/1.1"),
        Err(ProtocolError::BadMagic)
    );
    assert_eq!(
        HandshakeHeader::decode(b"VXE"),
        Err(ProtocolError::Truncated)
    );
}

#[test]
fn invalid_values_are_refused_on_both_sides() {
    // The sender refuses what the receiver would reject.
    let mut gap = input(2);
    gap.intents[1].tick += 5;
    assert!(gap.encode().is_err());
    let none = InputDatagram {
        ack_snapshot: 0,
        intents: vec![],
    };
    assert!(none.encode().is_err());
    let mut bits = input(1);
    bits.intents[0].buttons = Buttons(1 << 15);
    assert!(bits.encode().is_err());

    let mut e = entities(1);
    e.baseline = e.snapshot;
    assert!(e.encode().is_err());
    let mut c = corrected();
    if let Some(k) = c.correction.as_mut() {
        k.pos[1] = f64::NAN;
    }
    assert!(c.encode().is_err());
    assert!(entities(MAX_ENTITY_UPDATES + 1).encode().is_err());

    let long = ClientEvent::Chat {
        text: "x".repeat(MAX_CHAT_LEN + 1),
    };
    assert!(long.encode().is_err());
    let control = ClientEvent::Chat {
        text: "a\u{7}b".into(),
    };
    assert!(control.encode().is_err());

    // The receiver refuses it too: encode by hand with bitcode.
    let raw = bitcode::encode(&gap);
    assert!(matches!(
        InputDatagram::decode(&raw),
        Err(ProtocolError::Invalid(_))
    ));
}

fn golden(name: &str, bytes: &[u8]) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, bytes).expect("write golden");
        return;
    }
    let expected = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run with UPDATE_GOLDEN=1)", path.display()));
    assert_eq!(
        bytes,
        expected.as_slice(),
        "{name}: the wire format changed. If deliberate, raise PROTOCOL_VERSION and run with UPDATE_GOLDEN=1"
    );
}

#[test]
fn handshake_bytes_match_golden_files() {
    assert_eq!(
        PROTOCOL_VERSION, 14,
        "a version bump needs new golden files"
    );
    golden("header.bin", &HandshakeHeader::current().encode());
    golden("hello.bin", &hello().encode().expect("hello"));
    golden("welcome.bin", &welcome().encode().expect("welcome"));
    golden("registry.bin", &registry().encode().expect("registry"));
    golden("spawn.bin", &spawn().encode().expect("spawn"));
    golden("kick.bin", &kick().encode().expect("kick"));
}

#[test]
fn lod_changed_round_trips_and_is_bounded() {
    let tiles: Vec<LodTileXz> = (0..5)
        .map(|l| LodTileXz {
            level: l + 1,
            x: -3,
            z: 7,
        })
        .collect();
    let e = ServerEvent::LodChanged {
        dimension: 1,
        tiles: tiles.clone(),
    };
    let back = ServerEvent::decode(&e.encode().expect("encode")).expect("decode");
    assert!(matches!(back, ServerEvent::LodChanged { dimension: 1, tiles: t } if t == tiles));
    let many = ServerEvent::LodChanged {
        dimension: 0,
        tiles: vec![LodTileXz::default(); MAX_LOD_CHANGED + 1],
    };
    assert!(many.encode().is_err());
}

#[test]
fn inventory_events_are_bounded() {
    let full = |count: u8| ServerEvent::Inventory {
        ack: 1,
        slots: vec![WireStack { state: 3, count }; INVENTORY_SLOTS],
    };
    assert!(full(MAX_STACK).validate().is_ok());
    assert!(full(MAX_STACK + 1).validate().is_err());
    let short = ServerEvent::Inventory {
        ack: 1,
        slots: vec![WireStack::default(); INVENTORY_SLOTS - 1],
    };
    assert!(short.validate().is_err());
    let mv = |from: u8, to: u8, count: u8| ClientEvent::Inventory {
        seq: 1,
        action: InventoryAction::Move { from, to, count },
    };
    assert!(mv(0, 35, 64).validate().is_ok());
    assert!(mv(0, 36, 1).validate().is_err());
    assert!(mv(0, 1, 0).validate().is_err());
    assert!(mv(0, 1, 65).validate().is_err());
    assert!(ClientEvent::SetGameMode { mode: 1 }.validate().is_ok());
    assert!(ClientEvent::SetGameMode { mode: 2 }.validate().is_err());
    assert!(ServerEvent::GameMode { mode: 2 }.validate().is_err());
}

#[test]
fn lod_section_request_and_change_round_trip_and_are_bounded() {
    let keys: Vec<LodSectionKey> = (1..=4)
        .map(|level| LodSectionKey {
            level,
            x: -9,
            y: 3,
            z: 2,
        })
        .collect();
    let req = ClientEvent::LodSectionRequest {
        dimension: 2,
        sections: keys.clone(),
    };
    let back = ClientEvent::decode(&req.encode().expect("encode")).expect("decode");
    assert_eq!(back, req);
    let full = ClientEvent::LodSectionRequest {
        dimension: 0,
        sections: vec![
            LodSectionKey {
                level: 4,
                x: i32::MIN,
                y: i32::MAX,
                z: i32::MIN,
            };
            MAX_LOD_SECTION_REQUEST
        ],
    };
    assert!(full.encode().is_ok(), "the largest request fits");
    let over = ClientEvent::LodSectionRequest {
        dimension: 0,
        sections: vec![keys[0]; MAX_LOD_SECTION_REQUEST + 1],
    };
    assert!(over.encode().is_err());
    for level in [0, 5] {
        let bad = ClientEvent::LodSectionRequest {
            dimension: 0,
            sections: vec![LodSectionKey { level, ..keys[0] }],
        };
        assert!(bad.encode().is_err(), "level {level}");
    }

    let e = ServerEvent::LodSectionsChanged {
        dimension: 1,
        sections: keys.clone(),
    };
    let back = ServerEvent::decode(&e.encode().expect("encode")).expect("decode");
    assert_eq!(back, e);
    let full = ServerEvent::LodSectionsChanged {
        dimension: 1,
        sections: vec![
            LodSectionKey {
                level: 4,
                x: i32::MIN,
                y: i32::MIN,
                z: i32::MIN,
            };
            MAX_LOD_SECTIONS_CHANGED
        ],
    };
    assert!(full.encode().is_ok(), "the largest change list fits");
    let many = ServerEvent::LodSectionsChanged {
        dimension: 1,
        sections: vec![keys[0]; MAX_LOD_SECTIONS_CHANGED + 1],
    };
    assert!(many.encode().is_err());
}

/// Bytes a moving grid adds to the entity datagram (T4-05; the number in
/// `performance-budgets.md`).
#[test]
fn a_grid_pose_costs_about_twenty_bytes() {
    use protocol::{EntityDatagram, GridPoseUpdate, MAX_GRID_POSES, Message};
    let size = |grids: usize| {
        let d = EntityDatagram {
            snapshot: 1000,
            baseline: 999,
            ack_tick: Some(1000),
            correction: None,
            origin: protocol::BlockXyz { x: 8, y: 70, z: 8 },
            updates: Vec::new(),
            removed: Vec::new(),
            dimension: 0,
            grids: (0..grids)
                .map(|i| GridPoseUpdate {
                    id: 1 + i as u64,
                    pos: [12.3, -4.5, 40.0 + i as f32],
                    rotation: [100, -3000, 7, 32000],
                })
                .collect(),
        };
        d.encode().expect("fits").len()
    };
    let (none, one, full) = (size(0), size(1), size(MAX_GRID_POSES));
    let each = (full - one) as f64 / (MAX_GRID_POSES - 1) as f64;
    println!("datagram: {none} B empty, {one} B with one grid, {each:.1} B per further grid");
    assert!(each <= 24.0, "{each}");
}
