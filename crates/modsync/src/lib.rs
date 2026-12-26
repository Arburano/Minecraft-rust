//! Mod packages for server mod sync (T3-07).
//!
//! Spec: `docs/modding/mod-sync.md`; wire messages: `protocol::ModManifest`.
//!
//! - [`package`]: the canonical archive of a mod's client files, its limits
//!   and its path rules;
//! - [`sign`]: publisher keys, signatures and `mod.sig`;
//! - [`repository`]: what a server serves;
//! - [`store`]: the client's content-addressed cache and publisher trust.
//!
//! Nothing here touches the network. All input from a server is untrusted.

mod package;
mod repository;
mod sign;
mod store;
#[cfg(test)]
mod store_tests;

pub use package::{Package, PackageError, client_package};
pub use repository::{Repository, manifest_hash};
pub use sign::{
    SIGNATURE_FILE, SigningKey, fingerprint, from_hex, read_signature, sign_mod, to_hex, verify,
};
pub use store::{ModStore, Plan, PlanError, Source};

/// Errors of packaging, signing and the cache.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file could not be read or written.
    #[error("{0}")]
    Io(String),
    /// A package breaks a rule.
    #[error(transparent)]
    Package(#[from] PackageError),
    /// A mod's manifest or set is invalid.
    #[error(transparent)]
    Mods(#[from] world::modset::ModSetError),
    /// A signature or key is missing or wrong.
    #[error("{0}")]
    Signature(String),
}

pub(crate) fn io_error(path: &std::path::Path, e: &std::io::Error) -> Error {
    Error::Io(format!("{}: {e}", path.display()))
}
