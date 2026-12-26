//! The updater of ADR-0010: signed updates of the game with rollback.
//!
//! Spec: `docs/architecture/client-menu-and-updater.md` ("Updater").
//!
//! - [`manifest`]: the signed version manifest.
//! - [`source`]: where releases are read from (HTTPS or a local directory).
//! - [`install`]: downloads into a new version folder and switches to it.
//! - [`launch`]: starts the game and rolls back a version that does not start.
//! - [`selfupdate`]: replaces the updater itself on its next start.
//! - [`publish`]: builds a release folder (the `make-release` tool).
//!
//! The one trust anchor is the ed25519 public key built into the updater: the
//! manifest is signed, and every downloaded byte is checked against a SHA-256
//! from the manifest.

pub mod delta;
pub mod install;
pub mod launch;
pub mod manifest;
pub mod publish;
pub mod selfupdate;
pub mod source;

use std::path::Path;

use sha2::{Digest, Sha256};

/// The game binary's file name inside a version folder.
pub const CLIENT_EXE: &str = if cfg!(windows) {
    "client.exe"
} else {
    "client"
};

/// The name of this platform in the manifest, e.g. `windows-x86_64`.
#[must_use]
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Why an update or a launch failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file or folder operation failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The operating system's error.
        source: std::io::Error,
    },
    /// The release could not be read (network or missing file).
    #[error("cannot download {what}: {reason}")]
    Fetch {
        /// The file asked for.
        what: String,
        /// Why.
        reason: String,
    },
    /// The manifest is not signed with the trusted key.
    #[error("the manifest's signature is not valid; the update is refused")]
    Signature,
    /// The manifest is signed but must not be used.
    #[error("the manifest is refused: {0}")]
    Manifest(String),
    /// Downloaded data does not match the manifest.
    #[error("{0} does not match the manifest")]
    Mismatch(String),
    /// Anything else, as a sentence for the person.
    #[error("{0}")]
    Other(String),
}

/// Result of the updater's steps.
pub type Result<T> = std::result::Result<T, Error>;

/// Adds "what was being done" to an I/O error.
pub(crate) trait Context<T> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T>;
}

impl<T> Context<T> for std::io::Result<T> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| Error::Io {
            context: what(),
            source,
        })
    }
}

/// Lower-case hex.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parses `N` bytes of hex (either case); `None` when the text is not that.
#[must_use]
pub fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let text = text.trim().as_bytes();
    if text.len() != N * 2 {
        return None;
    }
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(text.chunks_exact(2)) {
        let digit = |c: u8| char::from(c).to_digit(16);
        *byte = u8::try_from(digit(pair[0])? * 16 + digit(pair[1])?).ok()?;
    }
    Some(out)
}

/// SHA-256 of `data` as hex.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    to_hex(&Sha256::digest(data))
}

/// SHA-256 of a file as hex.
pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    let data = std::fs::read(path).context(|| format!("cannot read {}", path.display()))?;
    Ok(sha256_hex(&data))
}

/// Writes a file so that a crash leaves either the old or the new content.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let what = || format!("cannot write {}", path.display());
    let mut file = std::fs::File::create(&tmp).context(what)?;
    file.write_all(data).context(what)?;
    file.sync_all().context(what)?;
    drop(file);
    std::fs::rename(&tmp, path).context(what)
}
