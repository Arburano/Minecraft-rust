//! Per-instance resource limits (`[budget] memory_mb`).

use wasmtime::ResourceLimiter;

/// Most elements a guest table may grow to.
const MAX_TABLE_ELEMENTS: usize = 20_000;

/// Refuses linear memory growth past the mod's limit and remembers it, so the
/// failure that usually follows can be explained.
pub(crate) struct Limits {
    pub(crate) memory_bytes: usize,
    pub(crate) denied: bool,
}

impl ResourceLimiter for Limits {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let allowed = desired <= self.memory_bytes;
        self.denied |= !allowed;
        Ok(allowed)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= MAX_TABLE_ELEMENTS)
    }
}
