//! Where a release is read from. Both transports are untrusted: integrity
//! comes from the signature and the SHA-256 sums.

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::{Error, Result};

/// A release root.
pub trait Source {
    /// The whole file at `path` (relative, `/` separators), at most `max`
    /// bytes. A shorter result than the real file must be an error or fail
    /// the caller's size check.
    fn fetch(&self, path: &str, max: u64) -> Result<Vec<u8>>;
}

/// Picks the transport for a location: `https://…`, `http://` for this
/// machine only, or a directory.
pub fn open(location: &str) -> Result<Box<dyn Source>> {
    if location.starts_with("https://") || location.starts_with("http://") {
        Ok(Box::new(HttpSource::new(location)?))
    } else {
        Ok(Box::new(DirSource(PathBuf::from(location))))
    }
}

fn read_limited(reader: impl Read, path: &str, max: u64) -> Result<Vec<u8>> {
    let fail = |reason: String| Error::Fetch {
        what: path.to_owned(),
        reason,
    };
    let mut data = Vec::new();
    reader
        .take(max.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| fail(e.to_string()))?;
    if data.len() as u64 > max {
        return Err(fail(format!("larger than {max} bytes")));
    }
    Ok(data)
}

/// A local directory.
#[derive(Debug, Clone)]
pub struct DirSource(pub PathBuf);

impl Source for DirSource {
    fn fetch(&self, path: &str, max: u64) -> Result<Vec<u8>> {
        let file = std::fs::File::open(self.0.join(path)).map_err(|e| Error::Fetch {
            what: path.to_owned(),
            reason: e.to_string(),
        })?;
        read_limited(file, path, max)
    }
}

/// An HTTP(S) server.
#[derive(Debug, Clone)]
pub struct HttpSource {
    base: String,
    agent: ureq::Agent,
}

impl HttpSource {
    /// Plain HTTP is accepted for loopback addresses only (tests, a local
    /// mirror).
    pub fn new(base: &str) -> Result<Self> {
        if let Some(rest) = base.strip_prefix("http://") {
            let host = rest.split(['/', ':']).next().unwrap_or_default();
            if host != "127.0.0.1" && host != "localhost" && !rest.starts_with("[::1]") {
                return Err(Error::Other(format!("{base}: releases need https")));
            }
        }
        // A dead network must not hold up the start of the game.
        // The system's certificate store, as browsers do (no bundled roots).
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
            .build()
            .into();
        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            agent,
        })
    }
}

impl Source for HttpSource {
    fn fetch(&self, path: &str, max: u64) -> Result<Vec<u8>> {
        let url = format!("{}/{path}", self.base);
        let small = max <= crate::manifest::MAX_MANIFEST_BYTES;
        let mut request = self.agent.get(&url);
        if small {
            request = request
                .config()
                .timeout_recv_body(Some(Duration::from_secs(15)))
                .build();
        }
        let response = request.call().map_err(|e| Error::Fetch {
            what: path.to_owned(),
            reason: e.to_string(),
        })?;
        read_limited(response.into_body().into_reader(), path, max)
    }
}
