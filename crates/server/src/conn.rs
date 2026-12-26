//! One client connection (`networking-protocol.md`, "Handshake").
//!
//! The handshake runs on the control stream; then the connection forwards
//! input datagrams to the world thread, opens one prioritized stream per
//! column the world hands it, and sends column unloads on the events stream.
//! Everything the client sends is size-limited, validated and rate-limited;
//! a client that keeps sending garbage is disconnected, never the server.

use std::sync::Arc;
use std::time::{Duration, Instant};

use auth::{AdmissionPolicy, Identity};
use crossbeam_channel::Sender;
use net::messages::{read_header, read_message, write_header, write_message};
use protocol::{
    ClientControl, ClientEvent, Hello, InputDatagram, KickReason, Message, RegistrySync,
    ServerControl, Welcome,
};
use quinn::{Connection, SendStream, VarInt};
use tokio::sync::mpsc;

use crate::game::{Edit, TICK_RATE, ToConn, ToWorld};

/// Time allowed for the whole handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Mod sync connections served at the same time (T3-07).
pub(crate) const MAX_MOD_TRANSFERS: usize = 8;
/// Time allowed for one mod sync connection.
const MOD_SYNC_TIMEOUT: Duration = Duration::from_secs(600);
/// Input datagrams per second a client may send (it needs 20); excess is dropped.
const DATAGRAMS_PER_SECOND: f64 = 60.0;
/// Burst allowance for the datagram rate.
const DATAGRAM_BURST: f64 = 120.0;
/// Malformed datagrams tolerated before the client is disconnected.
const MAX_BAD_DATAGRAMS: u32 = 50;
/// Block edits per second a client may make; more are refused (and rolled
/// back on the client), never queued.
const EDITS_PER_SECOND: f64 = 20.0;
/// Burst allowance for edits (fast building).
const EDIT_BURST: f64 = 40.0;

/// QUIC close codes.
mod code {
    pub const NORMAL: u32 = 0;
    pub const VERSION: u32 = 1;
    pub const REFUSED: u32 = 2;
    pub const PROTOCOL: u32 = 3;
}

/// Shared by all connections.
pub struct ConnContext {
    /// The world thread's inbox.
    pub world: Sender<ToWorld>,
    /// Who may join.
    pub policy: AdmissionPolicy,
    /// Server display name.
    pub server_name: String,
    /// Message of the day.
    pub motd: String,
    /// The block ID table sent to every client.
    pub block_states: Arc<Vec<String>>,
    /// The capabilities the server runs (ADR-0018), sent in `Welcome`.
    pub capabilities: Vec<String>,
    /// The mod manifest and packages (T3-07).
    pub mods: Arc<modsync::Repository>,
    /// Free mod sync slots.
    pub mod_transfers: tokio::sync::Semaphore,
    /// Far-LOD tiles (T1-28).
    pub lod: Arc<crate::lod::LodService>,
    /// Voxel LOD sections (T1-59).
    pub voxel_lod: Arc<crate::voxel_lod::VoxelLodService>,
}

fn close(conn: &Connection, code: u32, reason: &str) {
    conn.close(VarInt::from_u32(code), reason.as_bytes());
}

/// Serves one connection to its end. Never panics on client input.
pub async fn serve(incoming: quinn::Incoming, ctx: Arc<ConnContext>) {
    let Ok(Ok(conn)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming).await else {
        return;
    };
    let joined = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(&conn, &ctx)).await;
    let (id, name, ctrl) = match joined {
        Ok(Ok(Joined::Player(id, name, ctrl))) => (id, name, ctrl),
        Ok(Ok(Joined::ModSync(send, recv))) => {
            let done = tokio::time::timeout(MOD_SYNC_TIMEOUT, send_mods(&conn, &ctx, send, recv));
            let (code, reason) = match done.await {
                Ok(Ok(())) => (code::NORMAL, "done".to_string()),
                Ok(Err(e)) => e,
                Err(_) => (code::PROTOCOL, "mod sync timeout".to_string()),
            };
            close(&conn, code, &reason);
            return;
        }
        Ok(Err(reason)) => {
            close(&conn, reason.0, &reason.1);
            return;
        }
        Err(_) => {
            close(&conn, code::PROTOCOL, "handshake timeout");
            return;
        }
    };
    play(conn, ctx, id, name, ctrl).await;
}

type Refusal = (u32, String);

/// What a connection is for.
enum Joined {
    /// A player: id, name and the control stream.
    Player(String, String, (SendStream, quinn::RecvStream)),
    /// A mod sync connection (no player joins): the control stream.
    ModSync(SendStream, quinn::RecvStream),
}

async fn handshake(conn: &Connection, ctx: &ConnContext) -> Result<Joined, Refusal> {
    let proto = |e: &dyn std::fmt::Display| (code::PROTOCOL, e.to_string());
    let (mut send, mut recv) = conn.accept_bi().await.map_err(|e| proto(&e))?;
    let theirs = read_header(&mut recv).await.map_err(|e| proto(&e))?;
    write_header(&mut send).await.map_err(|e| proto(&e))?;
    if let Err(e) = theirs.check() {
        // The client reads our header and reports the mismatch itself.
        flush(send).await;
        return Err((code::VERSION, e.to_string()));
    }
    let (hello, sync): (Hello, bool) = match read_message::<ClientControl>(&mut recv).await {
        Ok(Some(ClientControl::Hello(h))) => (h, false),
        Ok(Some(ClientControl::FetchMods(h))) => (h, true),
        Ok(_) => return Err((code::PROTOCOL, "expected Hello".into())),
        Err(e) => return Err(proto(&e)),
    };
    let refusal = Identity::offline(&hello.player_name)
        .map_err(|e| (KickReason::BadName, e.to_string()))
        .and_then(|i| {
            ctx.policy
                .admit(&i)
                .map(|()| i)
                .map_err(|e| (KickReason::LoginRequired, e.to_string()))
        });
    let identity = match refusal {
        Ok(i) => i,
        Err((reason, message)) => {
            let _ = write_message(
                &mut send,
                &ServerControl::Kick {
                    reason,
                    message: message.clone(),
                },
            )
            .await;
            flush(send).await;
            return Err((code::REFUSED, message));
        }
    };
    // Mods are only sent to players the server admits.
    if sync {
        return Ok(Joined::ModSync(send, recv));
    }
    let welcome = ServerControl::Welcome(Welcome {
        server_name: ctx.server_name.clone(),
        motd: ctx.motd.clone(),
        server_version: env!("CARGO_PKG_VERSION").into(),
        player_id: identity.id().0,
        tick_rate: TICK_RATE,
        mod_manifest_hash: ctx.mods.hash(),
        capabilities: ctx.capabilities.clone(),
    });
    write_message(&mut send, &welcome)
        .await
        .map_err(|e| proto(&e))?;
    let registry = ServerControl::Registry(RegistrySync {
        block_states: ctx.block_states.as_ref().clone(),
        component_schema_hash: [0; 32],
    });
    write_message(&mut send, &registry)
        .await
        .map_err(|e| proto(&e))?;
    Ok(Joined::Player(
        identity.id().to_string(),
        identity.name().to_string(),
        (send, recv),
    ))
}

/// Serves a mod sync connection (T3-07): the manifest, then each package the
/// client asks for, once, on a stream of its own.
async fn send_mods(
    conn: &Connection,
    ctx: &ConnContext,
    mut send: SendStream,
    mut recv: quinn::RecvStream,
) -> Result<(), Refusal> {
    let proto = |e: &dyn std::fmt::Display| (code::PROTOCOL, e.to_string());
    let Ok(_slot) = ctx.mod_transfers.try_acquire() else {
        let message = "the server is busy sending mods; try again shortly".to_string();
        let _ = write_message(
            &mut send,
            &ServerControl::Kick {
                reason: KickReason::ServerFull,
                message: message.clone(),
            },
        )
        .await;
        flush(send).await;
        return Err((code::REFUSED, message));
    };
    let manifest = ServerControl::ModManifest(ctx.mods.manifest().clone());
    write_message(&mut send, &manifest)
        .await
        .map_err(|e| proto(&e))?;
    let mut sent = std::collections::HashSet::new();
    loop {
        match read_message::<ClientControl>(&mut recv).await {
            Ok(Some(ClientControl::GetMod { sha256 })) => {
                let Some(package) = ctx.mods.package(&sha256).filter(|_| sent.insert(sha256))
                else {
                    return Err((code::PROTOCOL, "unknown or repeated mod request".into()));
                };
                let mut stream = conn.open_uni().await.map_err(|e| proto(&e))?;
                stream.write_all(&package).await.map_err(|e| proto(&e))?;
                stream.finish().map_err(|e| proto(&e))?;
            }
            Ok(Some(ClientControl::Leave)) | Ok(None) => return Ok(()),
            Ok(Some(_)) => return Err((code::PROTOCOL, "unexpected message".into())),
            // The client closed the connection.
            Err(net::messages::StreamError::Read(_)) => return Ok(()),
            Err(e) => return Err(proto(&e)),
        }
    }
}

async fn play(
    conn: Connection,
    ctx: Arc<ConnContext>,
    id: String,
    name: String,
    (mut ctrl_send, mut ctrl_recv): (SendStream, quinn::RecvStream),
) {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ToConn>();
    if ctx
        .world
        .send(ToWorld::Join {
            id: id.clone(),
            name: name.clone(),
            out: out_tx,
        })
        .is_err()
    {
        close(&conn, code::NORMAL, "server is shutting down");
        return;
    }
    let mut events: Option<SendStream> = None;

    // The control stream is read in its own task: `read_message` is not
    // cancel-safe, so it cannot sit in the `select!` below.
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel(4);
    let reader = tokio::spawn(async move {
        loop {
            let msg = read_message::<ClientControl>(&mut ctrl_recv).await;
            let end = !matches!(msg, Ok(Some(_)));
            if ctrl_tx.send(msg).await.is_err() || end {
                break;
            }
        }
    });
    // The client's events stream (edits, chat): the first stream it opens.
    let edits = tokio::spawn(read_client_events(
        conn.clone(),
        ctx.world.clone(),
        id.clone(),
        Arc::clone(&ctx.lod),
        Arc::clone(&ctx.voxel_lod),
    ));

    let mut tokens = DATAGRAM_BURST;
    let mut last = Instant::now();
    let mut bad = 0u32;
    let reason = loop {
        tokio::select! {
            out = out_rx.recv() => match out {
                None => break (code::NORMAL, "server is shutting down".to_string()),
                Some(ToConn::Spawn(s)) => {
                    if write_message(&mut ctrl_send, &ServerControl::Spawn(s)).await.is_err() {
                        break (code::NORMAL, "connection lost".into());
                    }
                }
                Some(ToConn::Column { pos, bytes, priority }) => {
                    let (conn, world, id) = (conn.clone(), ctx.world.clone(), id.clone());
                    tokio::spawn(async move {
                        let ok = send_column(&conn, &bytes, priority).await;
                        let _ = world.send(ToWorld::Delivered { id, pos, ok });
                    });
                }
                Some(ToConn::Datagram(bytes)) => {
                    // Unreliable by design: the next tick's datagram supersedes it.
                    let _ = conn.send_datagram(bytes.into());
                }
                Some(ToConn::Event(msg)) => {
                    if events.is_none() {
                        events = conn.open_bi().await.ok().map(|(s, _)| s);
                    }
                    let sent = match events.as_mut() {
                        Some(s) => write_message(s, &msg).await.is_ok(),
                        None => false,
                    };
                    if !sent {
                        break (code::NORMAL, "connection lost".into());
                    }
                }
                Some(ToConn::Kick(reason, message)) => {
                    let _ = write_message(
                        &mut ctrl_send,
                        &ServerControl::Kick { reason, message: message.clone() },
                    )
                    .await;
                    let _ = ctrl_send.finish();
                    let _ = tokio::time::timeout(Duration::from_secs(1), ctrl_send.stopped()).await;
                    break (code::REFUSED, message);
                }
            },
            d = conn.read_datagram() => match d {
                Err(_) => break (code::NORMAL, "connection lost".into()),
                Ok(bytes) => {
                    let now = Instant::now();
                    tokens = (tokens + now.duration_since(last).as_secs_f64() * DATAGRAMS_PER_SECOND)
                        .min(DATAGRAM_BURST);
                    last = now;
                    if tokens < 1.0 {
                        continue; // over the rate: dropped
                    }
                    tokens -= 1.0;
                    match InputDatagram::decode(&bytes) {
                        Ok(d) => {
                            let _ = ctx.world.send(ToWorld::Intents {
                                id: id.clone(),
                                intents: d.intents,
                                ack_snapshot: d.ack_snapshot,
                            });
                        }
                        Err(_) => {
                            bad += 1;
                            if bad > MAX_BAD_DATAGRAMS {
                                break (code::PROTOCOL, "too many malformed datagrams".into());
                            }
                        }
                    }
                }
            },
            c = ctrl_rx.recv() => match c {
                Some(Ok(Some(ClientControl::Leave))) | Some(Ok(None)) | None => {
                    break (code::NORMAL, "left".into());
                }
                Some(Ok(Some(
                    ClientControl::Hello(_)
                    | ClientControl::FetchMods(_)
                    | ClientControl::GetMod { .. },
                ))) => {
                    break (code::PROTOCOL, "login message after login".into());
                }
                Some(Err(e)) => break (code::PROTOCOL, e.to_string()),
            },
        }
    };
    reader.abort();
    edits.abort();
    let _ = ctx.world.send(ToWorld::Leave { id });
    close(&conn, reason.0, &reason.1);
}

/// Reads the client's events stream and forwards edits to the world, marking
/// those over the rate limit so the world refuses them. A malformed event
/// closes the connection.
async fn read_client_events(
    conn: Connection,
    world: Sender<ToWorld>,
    id: String,
    lod: Arc<crate::lod::LodService>,
    voxel_lod: Arc<crate::voxel_lod::VoxelLodService>,
) {
    // LOD streams (tiles and voxel sections) in flight per connection. A
    // send takes a slot and waits for a free one instead of being dropped:
    // a dropped one would come only when the client asks again (10 s
    // later), and a client asking for a thousand section keys at once
    // (T1-59) would wait out that delay key after key. Voxel sections
    // leave `lod::TILES_RESERVED` of the slots to the tiles, so tiles keep
    // flowing behind a burst of sections.
    let slots = Arc::new(tokio::sync::Semaphore::new(crate::lod::MAX_IN_FLIGHT));
    let section_slots = Arc::new(tokio::sync::Semaphore::new(
        crate::lod::MAX_IN_FLIGHT - crate::lod::TILES_RESERVED,
    ));
    let Ok((_, mut recv)) = conn.accept_bi().await else {
        return;
    };
    let mut tokens = EDIT_BURST;
    let mut last = Instant::now();
    loop {
        match read_message::<ClientEvent>(&mut recv).await {
            Ok(Some(e)) => {
                let edit = match e {
                    ClientEvent::Dig {
                        seq,
                        pos,
                        dimension,
                    } => Some((seq, pos, Edit::Dig, dimension)),
                    ClientEvent::Place {
                        seq,
                        pos,
                        state,
                        dimension,
                        slot,
                    } => Some((seq, pos, Edit::Place(state, slot), dimension)),
                    // Inventory changes share the edits' order and acks
                    // (T1-58), not their rate limit.
                    ClientEvent::Inventory { seq, action } => {
                        let _ = world.send(ToWorld::Edit {
                            id: id.clone(),
                            seq,
                            pos: world::coords::BlockPos::new(0, 0, 0),
                            edit: Edit::Inventory(action),
                            allowed: true,
                            dimension: u8::MAX,
                        });
                        None
                    }
                    ClientEvent::SetGameMode { mode } => {
                        if let Some(mode) = sim::inventory::GameMode::from_wire(mode) {
                            let _ = world.send(ToWorld::SetGameMode {
                                id: id.clone(),
                                mode,
                            });
                        }
                        None
                    }
                    ClientEvent::LodRequest { dimension, tiles } => {
                        // Only a player that asks for far LOD is told when
                        // it changes (T2-12). Sent before the lookup.
                        let _ = world.send(ToWorld::WantsLod {
                            id: id.clone(),
                            voxel: false,
                        });
                        for tile in tiles {
                            let rx = lod.request(dimension, tile);
                            let (conn, slots) = (conn.clone(), Arc::clone(&slots));
                            tokio::spawn(async move {
                                // Held until the send is done.
                                let Ok(_slot) = slots.acquire_owned().await else {
                                    return;
                                };
                                if let Ok(Some(bytes)) = rx.await {
                                    send_column(&conn, &bytes, crate::lod::LOD_PRIORITY).await;
                                }
                            });
                        }
                        None
                    }
                    ClientEvent::LodSectionRequest {
                        dimension,
                        sections,
                    } => {
                        let _ = world.send(ToWorld::WantsLod {
                            id: id.clone(),
                            voxel: true,
                        });
                        // Sections dropped from memory are read from disk:
                        // off the async workers.
                        let (vl, conn, slots, section_slots) = (
                            Arc::clone(&voxel_lod),
                            conn.clone(),
                            Arc::clone(&slots),
                            Arc::clone(&section_slots),
                        );
                        tokio::spawn(async move {
                            let found = tokio::task::spawn_blocking(move || {
                                sections
                                    .into_iter()
                                    .filter_map(|k| {
                                        let key = (dimension, k.level, (k.x, k.y, k.z));
                                        // Complete and all air: answered
                                        // empty. Columns not all in: not yet.
                                        vl.section(key).or_else(|| vl.empty(key))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .await
                            .unwrap_or_default();
                            // Sections whose columns are not all in yet get
                            // no answer (a later `LodSectionsChanged` names
                            // them, or the client asks again). The others
                            // wait for a slot each: always in this order
                            // (a section slot, then any), so none waits
                            // forever.
                            for bytes in found {
                                let (conn, slots, section_slots) =
                                    (conn.clone(), Arc::clone(&slots), Arc::clone(&section_slots));
                                tokio::spawn(async move {
                                    // Both slots are held until the send is done.
                                    let (Ok(_sections), Ok(_slot)) = (
                                        section_slots.acquire_owned().await,
                                        slots.acquire_owned().await,
                                    ) else {
                                        return;
                                    };
                                    send_column(&conn, &bytes, crate::lod::LOD_PRIORITY).await;
                                });
                            }
                        });
                        None
                    }
                    ClientEvent::ViewDistance { columns } => {
                        let _ = world.send(ToWorld::ViewDistance {
                            id: id.clone(),
                            columns: i32::from(columns),
                        });
                        None
                    }
                    ClientEvent::Chat { text } => {
                        // Chat UI comes with stage 4; the world sees commands.
                        let _ = world.send(ToWorld::Chat {
                            id: id.clone(),
                            text,
                        });
                        None
                    }
                };
                if let Some((seq, pos, edit, dimension)) = edit {
                    let now = Instant::now();
                    tokens = (tokens + now.duration_since(last).as_secs_f64() * EDITS_PER_SECOND)
                        .min(EDIT_BURST);
                    last = now;
                    let allowed = tokens >= 1.0;
                    if allowed {
                        tokens -= 1.0;
                    }
                    let _ = world.send(ToWorld::Edit {
                        id: id.clone(),
                        seq,
                        pos: pos.into(),
                        edit,
                        allowed,
                        dimension,
                    });
                }
            }
            Ok(None) => return,
            Err(e) => {
                close(&conn, code::PROTOCOL, &e.to_string());
                return;
            }
        }
    }
}

/// Finishes a stream and waits (briefly) until the peer has it, so that a
/// refusal is read before the connection closes.
async fn flush(mut send: SendStream) {
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
}

async fn send_column(conn: &Connection, bytes: &[u8], priority: i32) -> bool {
    let Ok(mut s) = conn.open_uni().await else {
        return false;
    };
    let _ = s.set_priority(priority);
    s.write_all(bytes).await.is_ok() && s.finish().is_ok() && s.stopped().await.is_ok()
}
