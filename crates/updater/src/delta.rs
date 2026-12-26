//! zstd compression of whole files and of `--patch-from` deltas (the old file
//! is the reference prefix, as in the `zstd` command line tool).

use std::io::{Read, Write};

/// Compression level of releases: made once, downloaded many times.
const LEVEL: i32 = 19;
/// The largest window used (1 GiB, [`crate::manifest::MAX_FILE_BYTES`]).
const MAX_WINDOW_LOG: u32 = 30;

fn window_log(len: usize) -> u32 {
    (usize::BITS - len.leading_zeros()).clamp(10, MAX_WINDOW_LOG)
}

/// Compresses `new`; with `old`, the result is a delta from it.
pub fn compress(new: &[u8], old: Option<&[u8]>) -> std::io::Result<Vec<u8>> {
    let prefix = old.unwrap_or_default();
    let mut encoder = zstd::stream::write::Encoder::with_ref_prefix(Vec::new(), LEVEL, prefix)?;
    if old.is_some() {
        // The window must reach back over the old file.
        encoder.window_log(window_log(prefix.len() + new.len()))?;
        encoder.long_distance_matching(true)?;
    }
    encoder.set_pledged_src_size(Some(new.len() as u64))?;
    encoder.write_all(new)?;
    encoder.finish()
}

/// Restores a file of `size` bytes from `data`; `old` is the file a delta was
/// made from. Never produces more than `size + 1` bytes.
pub fn decompress(data: &[u8], old: Option<&[u8]>, size: u64) -> std::io::Result<Vec<u8>> {
    let mut decoder = zstd::stream::read::Decoder::with_ref_prefix(data, old.unwrap_or_default())?;
    decoder.window_log_max(MAX_WINDOW_LOG)?;
    let mut out = Vec::new();
    decoder.take(size.saturating_add(1)).read_to_end(&mut out)?;
    Ok(out)
}
