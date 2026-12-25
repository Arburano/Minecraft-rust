//! GPU timestamps per frame stage (T1-22 part 2b, T1-41).
//!
//! Optional: only when the device was created with
//! `wgpu::Features::TIMESTAMP_QUERY`. Every render pass of a frame gets a
//! begin and an end timestamp; the pairs are summed per [`Stage`]. The
//! results are read back without blocking: a frame's timestamps are written
//! only while no earlier readback is pending, so on a slow readback some
//! frames are simply not measured.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::Stage;

/// Render passes measured per frame at most (shadow cascades, geometry
/// passes and full-screen passes; extra passes are not measured).
pub const MAX_TIMED_PASSES: u32 = 48;

const IDLE: u8 = 0;
const PENDING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;

/// The GPU time a frame may take: one frame at the 60 FPS target of
/// `performance-budgets.md`.
pub const GPU_BUDGET_MS: f32 = 1000.0 / 60.0;

/// Measured frames in a row over [`GPU_BUDGET_MS`] before a pack counts as
/// over budget (about 2 s at 60 FPS; one slow frame says nothing).
pub const OVER_AFTER_FRAMES: u32 = 120;

/// Measured frames in a row within the budget before it no longer does.
pub const WITHIN_AFTER_FRAMES: u32 = 60;

/// Whether the measured GPU time of a render graph stays over the budget
/// (ADR-0015, decision 5). It only reports: the player decides what to do.
#[derive(Clone, Copy, Debug, Default)]
pub struct BudgetWatch {
    /// Frames in a row that disagree with `over`.
    run: u32,
    over: bool,
}

impl BudgetWatch {
    /// Takes one measured frame's GPU time.
    pub fn observe(&mut self, total_ms: f32) {
        if (total_ms > GPU_BUDGET_MS) == self.over {
            self.run = 0;
            return;
        }
        self.run += 1;
        let needed = if self.over {
            WITHIN_AFTER_FRAMES
        } else {
            OVER_AFTER_FRAMES
        };
        if self.run >= needed {
            self.over = !self.over;
            self.run = 0;
        }
    }

    /// Whether the frames stay over the budget.
    #[must_use]
    pub fn over_budget(&self) -> bool {
        self.over
    }
}

/// GPU time of one stage in the last measured frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageTime {
    /// The stage.
    pub stage: Stage,
    /// Milliseconds of GPU time, summed over the stage's passes.
    pub ms: f32,
}

/// Sums `(begin, end)` timestamp pairs per stage, in frame order of first
/// appearance. `period_ns` is the queue's timestamp period. Pairs whose end
/// is before their begin (counter reset) count as zero.
#[must_use]
pub fn stage_times(raw: &[u64], stages: &[Stage], period_ns: f32) -> Vec<StageTime> {
    let mut out: Vec<StageTime> = Vec::new();
    for (pair, &stage) in raw.chunks_exact(2).zip(stages) {
        let ticks = pair[1].saturating_sub(pair[0]);
        let ms = (ticks as f64 * f64::from(period_ns) / 1.0e6) as f32;
        match out.iter_mut().find(|t| t.stage == stage) {
            Some(t) => t.ms += ms,
            None => out.push(StageTime { stage, ms }),
        }
    }
    out
}

/// One measured pass: the query set and its first query index.
pub(crate) struct TimedPass(wgpu::QuerySet, u32);

impl TimedPass {
    /// The writes of the first of two passes measured as one.
    pub(crate) fn begin_writes(&self) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.0,
            beginning_of_pass_write_index: Some(self.1),
            end_of_pass_write_index: None,
        }
    }

    /// The writes of the second of them.
    pub(crate) fn end_writes(&self) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.0,
            beginning_of_pass_write_index: None,
            end_of_pass_write_index: Some(self.1 + 1),
        }
    }
}

/// The timestamp writes of a measured pass.
pub(crate) fn writes(t: Option<&TimedPass>) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
    t.map(|TimedPass(q, i)| wgpu::RenderPassTimestampWrites {
        query_set: q,
        beginning_of_pass_write_index: Some(*i),
        end_of_pass_write_index: Some(i + 1),
    })
}

/// The query set and buffers of the stage timer.
pub(crate) struct StageTimer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    period_ns: f32,
    /// Stages of the passes recorded this frame (one per query pair).
    recording: Vec<Stage>,
    /// Stages of the frame being read back.
    in_flight: Vec<Stage>,
    /// Whether this frame writes timestamps.
    active: bool,
    state: Arc<AtomicU8>,
    last: Vec<StageTime>,
    /// Readbacks finished so far (tells a fresh `last` from a stale one).
    measured: u64,
}

impl StageTimer {
    /// A timer, or `None` when the device has no timestamp queries.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let count = MAX_TIMED_PASSES * 2;
        let bytes = u64::from(count) * 8;
        Some(Self {
            queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("graph stage timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count,
            }),
            resolve: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("graph timestamp resolve"),
                size: bytes,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            readback: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("graph timestamp readback"),
                size: bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            period_ns: queue.get_timestamp_period(),
            recording: Vec::with_capacity(MAX_TIMED_PASSES as usize),
            in_flight: Vec::with_capacity(MAX_TIMED_PASSES as usize),
            active: false,
            state: Arc::new(AtomicU8::new(IDLE)),
            last: Vec::new(),
            measured: 0,
        })
    }

    /// Starts a frame: it is measured when no readback is pending.
    pub(crate) fn begin_frame(&mut self) {
        self.collect();
        self.recording.clear();
        self.active = self.state.load(Ordering::Acquire) == IDLE;
    }

    /// The query slot of the next render pass of `stage`, if this frame is
    /// measured and the pass fits; [`writes`] turns it into the pass's
    /// timestamp writes. (The query set handle is shared, not copied.)
    pub(crate) fn pass(&mut self, stage: Stage) -> Option<TimedPass> {
        if !self.active || self.recording.len() >= MAX_TIMED_PASSES as usize {
            return None;
        }
        let i = self.recording.len() as u32 * 2;
        self.recording.push(stage);
        Some(TimedPass(self.queries.clone(), i))
    }

    /// Resolves this frame's queries into the readback buffer.
    pub(crate) fn end_frame(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.active || self.recording.is_empty() {
            self.active = false;
            return;
        }
        let n = self.recording.len() as u32 * 2;
        encoder.resolve_query_set(&self.queries, 0..n, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, u64::from(n) * 8);
        std::mem::swap(&mut self.recording, &mut self.in_flight);
    }

    /// Starts reading back the frame ended last, after its commands were
    /// submitted.
    pub(crate) fn after_submit(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        self.state.store(PENDING, Ordering::Release);
        let state = Arc::clone(&self.state);
        let bytes = self.in_flight.len() as u64 * 16;
        self.readback
            .slice(..bytes)
            .map_async(wgpu::MapMode::Read, move |r| {
                state.store(if r.is_ok() { READY } else { FAILED }, Ordering::Release);
            });
    }

    /// Takes a finished readback, if any.
    fn collect(&mut self) {
        match self.state.load(Ordering::Acquire) {
            READY => {
                let bytes = self.in_flight.len() as u64 * 16;
                let raw: Option<Vec<u64>> = self
                    .readback
                    .slice(..bytes)
                    .get_mapped_range()
                    .ok()
                    .map(|data| {
                        data.chunks_exact(8)
                            .map(|b| {
                                let mut a = [0u8; 8];
                                a.copy_from_slice(b);
                                u64::from_le_bytes(a)
                            })
                            .collect()
                    });
                self.readback.unmap();
                if let Some(raw) = raw {
                    self.last = stage_times(&raw, &self.in_flight, self.period_ns);
                    self.measured += 1;
                }
                self.state.store(IDLE, Ordering::Release);
            }
            FAILED => self.state.store(IDLE, Ordering::Release),
            _ => {}
        }
    }

    /// Readbacks finished so far.
    pub(crate) fn measured(&self) -> u64 {
        self.measured
    }

    /// GPU time per stage of the last measured frame.
    pub(crate) fn last(&mut self) -> &[StageTime] {
        self.collect();
        &self.last
    }
}

/// GPU time of a whole frame (T1-66 test mode): a timestamp before the
/// first command and one after the last, each from an empty compute pass,
/// so it measures every pass in between (the built-in renderer, a pack's
/// graph, the menu). Read back without blocking like [`StageTimer`]: a
/// frame is measured only while no earlier readback is pending, and
/// [`FrameTimer::take_ms`] gives each measured frame once.
pub struct FrameTimer {
    inner: StageTimer,
    /// The query pair of the frame being recorded, between `begin` and `end`.
    open: Option<TimedPass>,
    /// `inner.measured` when a value was last taken.
    taken: u64,
}

impl FrameTimer {
    /// A timer, or `None` when the device has no timestamp queries.
    #[must_use]
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        Some(Self {
            inner: StageTimer::new(device, queue)?,
            open: None,
            taken: 0,
        })
    }

    /// Writes the frame's first timestamp; call before the first pass of
    /// `encoder`.
    pub fn begin(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.inner.begin_frame();
        self.open = self.inner.pass(Stage::Final);
        if let Some(TimedPass(q, i)) = &self.open {
            drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("frame timer begin"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: q,
                    beginning_of_pass_write_index: Some(*i),
                    end_of_pass_write_index: None,
                }),
            }));
        }
    }

    /// Writes the frame's last timestamp and resolves the pair; call after
    /// the last pass of `encoder`, before it is finished.
    pub fn end(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(TimedPass(q, i)) = self.open.take() {
            drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("frame timer end"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &q,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: Some(i + 1),
                }),
            }));
        }
        self.inner.end_frame(encoder);
    }

    /// Starts reading back the frame ended last; call after submitting.
    pub fn after_submit(&mut self) {
        self.inner.after_submit();
    }

    /// The GPU milliseconds of a frame measured since the last call, or
    /// `None` when no new readback has finished (the device must be polled,
    /// which every submission does).
    pub fn take_ms(&mut self) -> Option<f32> {
        let ms: f32 = self.inner.last().iter().map(|t| t.ms).sum();
        if self.inner.measured == self.taken {
            return None;
        }
        self.taken = self.inner.measured;
        Some(ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_are_summed_per_stage_in_frame_order() {
        // Shadow ×2 (cascades), opaque, composite ×2; period 2 ns.
        let raw = [
            0, 500_000, 500_000, 1_000_000, 1_000_000, 4_000_000, 4_000_000, 4_250_000, 4_250_000,
            4_500_000,
        ];
        let stages = [
            Stage::Shadow,
            Stage::Shadow,
            Stage::GbufferOpaque,
            Stage::Composite,
            Stage::Composite,
        ];
        let t = stage_times(&raw, &stages, 2.0);
        let got: Vec<(Stage, f32)> = t.iter().map(|t| (t.stage, t.ms)).collect();
        assert_eq!(
            got,
            [
                (Stage::Shadow, 2.0),
                (Stage::GbufferOpaque, 6.0),
                (Stage::Composite, 1.0)
            ]
        );
    }

    #[test]
    fn over_budget_needs_a_run_of_slow_frames_and_clears_after_fast_ones() {
        let mut w = BudgetWatch::default();
        for _ in 0..OVER_AFTER_FRAMES - 1 {
            w.observe(GPU_BUDGET_MS * 2.0);
        }
        assert!(!w.over_budget());
        // One frame within the budget starts the count again.
        w.observe(1.0);
        for _ in 0..OVER_AFTER_FRAMES - 1 {
            w.observe(GPU_BUDGET_MS * 2.0);
        }
        assert!(!w.over_budget());
        w.observe(GPU_BUDGET_MS * 2.0);
        assert!(w.over_budget());
        for _ in 0..WITHIN_AFTER_FRAMES - 1 {
            w.observe(1.0);
        }
        assert!(w.over_budget());
        w.observe(1.0);
        assert!(!w.over_budget());
    }

    #[test]
    fn a_counter_reset_counts_as_zero() {
        let t = stage_times(&[10, 5], &[Stage::Final], 1.0);
        assert_eq!(t[0].ms, 0.0);
    }
}
