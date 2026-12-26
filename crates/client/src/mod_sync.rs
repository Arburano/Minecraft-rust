//! Getting a server's mods before joining it (T3-07, `docs/modding/mod-sync.md`).
//!
//! Two steps, each on a connection of its own, so that no connection waits
//! for the player: [`check`] reads the server's manifest and plans what to
//! use and download; [`install`] downloads, checks and returns the mod set to
//! join with. If [`modsync::Plan::new_publishers`] is not empty, the player
//! must agree between the two: [`install`] records those keys as trusted.
//!
//! Both block; [`Job`] runs one on a thread for the menu.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use modsync::{ModStore, Plan, manifest_hash};
use net::messages::{read_header, read_message, write_header, write_message};
use protocol::{ClientControl, Hello, ModEntry, ModManifest, ServerControl};
use quinn::{Connection, RecvStream, SendStream};
use world::ModSet;

use crate::remote::{RemoteError, close, open};

/// Time allowed to connect and receive the manifest.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Time a download may make no progress.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Why the mods could not be synced.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// The server could not be reached or refused.
    #[error(transparent)]
    Remote(#[from] RemoteError),
    /// The server's mods are refused.
    #[error(transparent)]
    Refused(#[from] modsync::PlanError),
    /// A package or the cache failed a check.
    #[error(transparent)]
    Mods(#[from] modsync::Error),
    /// The downloaded mods cannot run here.
    #[error("{0}")]
    Set(#[from] world::modset::ModSetError),
    /// The server's mod list changed between the two steps.
    #[error("the server's mods changed while downloading; join again")]
    Changed,
    /// The player cancelled.
    #[error("cancelled")]
    Cancelled,
}

impl From<net::messages::StreamError> for SyncError {
    fn from(e: net::messages::StreamError) -> Self {
        Self::Remote(e.into())
    }
}

fn connection(e: impl std::fmt::Display) -> SyncError {
    SyncError::Remote(RemoteError::Connection(e.to_string()))
}

/// What to sync with.
#[derive(Debug, Clone)]
pub struct SyncRequest {
    /// The server.
    pub addr: SocketAddr,
    /// The player's offline name.
    pub name: String,
    /// The cache and trust folder.
    pub store: PathBuf,
    /// The player's installed mods (`mods/`); identical ones are used as is.
    pub mods_root: PathBuf,
}

/// The mod set to join with.
#[derive(Debug, Clone)]
pub struct Synced {
    /// The server's mods, in its load order.
    pub mods: ModSet,
    /// [`modsync::manifest_hash`], to compare with `Welcome`.
    pub hash: [u8; 32],
}

/// Shared between a running step and whoever watches it.
#[derive(Debug, Default)]
pub struct Control {
    cancel: AtomicBool,
    received: AtomicU64,
}

impl Control {
    /// Stops the step soon; it returns [`SyncError::Cancelled`].
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Package bytes received so far (of [`Plan::download_size`]).
    #[must_use]
    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Runs `future` unless the player cancels or `limit` passes.
    async fn within<T>(
        &self,
        limit: Duration,
        future: impl Future<Output = T>,
    ) -> Result<T, SyncError> {
        let start = tokio::time::Instant::now();
        tokio::pin!(future);
        loop {
            if self.cancelled() {
                return Err(SyncError::Cancelled);
            }
            tokio::select! {
                out = &mut future => return Ok(out),
                () = tokio::time::sleep(Duration::from_millis(50)) => {
                    if start.elapsed() > limit {
                        return Err(RemoteError::Timeout(limit).into());
                    }
                }
            }
        }
    }
}

fn block_on<T>(future: impl Future<Output = Result<T, SyncError>>) -> Result<T, SyncError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(connection)?
        .block_on(future)
}

/// A sync connection after the manifest.
struct Session {
    endpoint: quinn::Endpoint,
    conn: Connection,
    send: SendStream,
    _recv: RecvStream,
    manifest: ModManifest,
}

impl Session {
    async fn open(request: &SyncRequest) -> Result<Self, SyncError> {
        let (endpoint, conn) = open(request.addr).await?;
        let (mut send, mut recv) = conn.open_bi().await.map_err(connection)?;
        write_header(&mut send).await?;
        write_message(
            &mut send,
            &ClientControl::FetchMods(Hello {
                client_version: env!("CARGO_PKG_VERSION").into(),
                player_name: request.name.clone(),
                session_jwt: None,
            }),
        )
        .await?;
        read_header(&mut recv)
            .await?
            .check()
            .map_err(RemoteError::Protocol)?;
        let manifest = match read_message::<ServerControl>(&mut recv).await? {
            Some(ServerControl::ModManifest(m)) => m,
            Some(ServerControl::Kick { message, .. }) => {
                return Err(RemoteError::Refused(message).into());
            }
            _ => return Err(connection("expected the server's mod list")),
        };
        Ok(Self {
            endpoint,
            conn,
            send,
            _recv: recv,
            manifest,
        })
    }

    /// Downloads and installs `downloads`, if the server still offers the
    /// planned mods.
    async fn fetch_all(
        &mut self,
        plan: &Plan,
        downloads: &[ModEntry],
        store: &ModStore,
        control: &Control,
    ) -> Result<(), SyncError> {
        if self.manifest != plan.manifest {
            return Err(SyncError::Changed);
        }
        for entry in downloads {
            let bytes = self.fetch(entry, control).await?;
            store.install(entry, &bytes)?;
        }
        Ok(())
    }

    /// Asks for one package and reads it, never more than the manifest said.
    async fn fetch(&mut self, entry: &ModEntry, control: &Control) -> Result<Vec<u8>, SyncError> {
        let want = entry.packed_size as usize;
        write_message(
            &mut self.send,
            &ClientControl::GetMod {
                sha256: entry.sha256,
            },
        )
        .await?;
        let mut stream = control
            .within(STALL_TIMEOUT, self.conn.accept_uni())
            .await?
            .map_err(connection)?;
        let mut data = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        while let Some(n) = control
            .within(STALL_TIMEOUT, stream.read(&mut chunk))
            .await?
            .map_err(connection)?
        {
            if data.len() + n > want {
                return Err(connection(format!(
                    "the server sent more than announced for mod {}",
                    entry.id
                )));
            }
            data.extend_from_slice(&chunk[..n]);
            control.received.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(data)
    }
}

/// Asks the server for its mods and plans what joining it needs. Refuses a
/// server with an unsigned or wrongly signed mod the player lacks, or one
/// whose publisher changed, before anything is downloaded.
pub fn check(request: &SyncRequest, control: &Control) -> Result<Plan, SyncError> {
    let session = block_on(async {
        let session = control
            .within(CHECK_TIMEOUT, Session::open(request))
            .await??;
        close(&session.endpoint, &session.conn, "checked").await;
        Ok(session.manifest)
    })?;
    // A broken folder among the installed mods only means nothing is reused.
    let installed = world::modset::installed(&request.mods_root).unwrap_or_default();
    Ok(ModStore::new(&request.store).plan(session, &installed)?)
}

/// Downloads and checks what the plan lacks, trusts its publishers and
/// returns the mod set. Call only after the player agreed to
/// [`Plan::new_publishers`].
pub fn install(request: &SyncRequest, plan: &Plan, control: &Control) -> Result<Synced, SyncError> {
    let store = ModStore::new(&request.store);
    let downloads: Vec<ModEntry> = plan.downloads().cloned().collect();
    if !downloads.is_empty() {
        block_on(async {
            let mut session = control
                .within(CHECK_TIMEOUT, Session::open(request))
                .await??;
            let done = session.fetch_all(plan, &downloads, &store, control).await;
            // Also after a failure: the server frees its sync slot.
            close(&session.endpoint, &session.conn, "done").await;
            done
        })?;
    }
    if control.cancelled() {
        return Err(SyncError::Cancelled);
    }
    store.accept(plan)?;
    let mods = store.resolve(plan)?;
    mods.check_compiled(crate::capabilities(), "client")?;
    Ok(Synced {
        mods,
        hash: manifest_hash(&plan.manifest),
    })
}

/// A step running on its own thread. Dropping it cancels it.
pub struct Job<T> {
    result: Receiver<Result<T, SyncError>>,
    control: Arc<Control>,
}

impl<T: Send + 'static> Job<T> {
    /// Starts `step`.
    pub fn spawn(step: impl FnOnce(&Control) -> Result<T, SyncError> + Send + 'static) -> Self {
        let (tx, result) = channel();
        let control = Arc::new(Control::default());
        let theirs = Arc::clone(&control);
        // If the thread cannot start, `tx` is dropped and `poll` reports it.
        let _ = std::thread::Builder::new()
            .name("mod-sync".into())
            .spawn(move || {
                let _ = tx.send(step(&theirs));
            });
        Self { result, control }
    }

    /// The result, once the step is done.
    pub fn poll(&self) -> Option<Result<T, SyncError>> {
        match self.result.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(connection("mod sync stopped"))),
        }
    }

    /// Progress and cancellation.
    #[must_use]
    pub fn control(&self) -> &Control {
        &self.control
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.control.cancel();
    }
}
