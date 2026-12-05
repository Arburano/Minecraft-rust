//! Hold to dig (T1-38): how long a held button takes to break the targeted
//! block, without a window, so the timing is testable.
//!
//! The block breaks after [`break_time`] of holding the button on the same
//! block. Changing the target or releasing the button starts over. A block
//! with no hardness (or hardness 0) breaks at once; while the button stays
//! held, the next one breaks after [`REPEAT_DELAY`], so holding the button
//! does not clear a row of such blocks in one frame.

use world::coords::BlockPos;

/// Seconds of break time per point of hardness, by hand (no tools yet).
// OPEN-QUESTION: 24
pub const SECONDS_PER_HARDNESS: f32 = 1.5;

/// The pause after a block breaks before the next one starts, while the
/// button stays held.
pub const REPEAT_DELAY: f32 = 0.25;

/// How long a block of `hardness` takes to break by hand, in seconds. `None`
/// (the block file has no hardness) breaks at once.
#[must_use]
pub fn break_time(hardness: Option<f32>) -> f32 {
    hardness.map_or(0.0, |h| h.max(0.0) * SECONDS_PER_HARDNESS)
}

/// What one [`Digging::tick`] did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DigStep {
    /// Nothing is being dug.
    Idle,
    /// The target is being dug; the value is the progress, 0 ≤ p < 1.
    Progress(f32),
    /// The target breaks now: the caller removes it.
    Break,
}

/// The digging state between frames.
#[derive(Clone, Debug, Default)]
pub struct Digging {
    target: Option<BlockPos>,
    /// Seconds the button has been held on `target`.
    elapsed: f32,
    /// Seconds left before the next block may start (after a break).
    cooldown: f32,
    progress: f32,
}

impl Digging {
    /// A new state: nothing dug.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances digging by `dt` seconds. `held` is the dig button;
    /// `target` is the block under the crosshair and its hardness.
    pub fn tick(
        &mut self,
        dt: f32,
        held: bool,
        target: Option<(BlockPos, Option<f32>)>,
    ) -> DigStep {
        if !held {
            // A new press digs at once: no delay carried over.
            *self = Self::default();
            return DigStep::Idle;
        }
        let dt = dt.max(0.0);
        if self.cooldown > 0.0 {
            self.cooldown -= dt;
            if self.cooldown > 0.0 {
                self.target = None;
                self.progress = 0.0;
                return DigStep::Idle;
            }
            // The rest of the frame after the delay counts as digging.
            let spare = -self.cooldown;
            self.cooldown = 0.0;
            return self.dig(spare, target);
        }
        self.dig(dt, target)
    }

    fn dig(&mut self, dt: f32, target: Option<(BlockPos, Option<f32>)>) -> DigStep {
        let Some((pos, hardness)) = target else {
            self.target = None;
            self.elapsed = 0.0;
            self.progress = 0.0;
            return DigStep::Idle;
        };
        if self.target != Some(pos) {
            self.target = Some(pos);
            self.elapsed = 0.0;
        } else {
            self.elapsed += dt;
        }
        let time = break_time(hardness);
        if self.elapsed >= time {
            self.target = None;
            self.elapsed = 0.0;
            self.progress = 0.0;
            self.cooldown = REPEAT_DELAY;
            return DigStep::Break;
        }
        self.progress = self.elapsed / time;
        DigStep::Progress(self.progress)
    }

    /// The block being dug and its progress (0 ≤ p < 1), for the cracks.
    #[must_use]
    pub fn progress(&self) -> Option<(BlockPos, f32)> {
        self.target.map(|t| (t, self.progress))
    }

    /// The crack stage of the block being dug, 0..=9 (10 stages).
    #[must_use]
    pub fn crack_stage(&self) -> Option<(BlockPos, u8)> {
        // Truncation is the intent: stage k covers [k/10, (k+1)/10).
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        self.progress().map(|(t, p)| (t, ((p * 10.0) as u8).min(9)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: BlockPos = BlockPos { x: 1, y: 2, z: 3 };
    const B: BlockPos = BlockPos { x: 1, y: 3, z: 3 };

    /// Holds the button on `target` in steps of `dt` until it breaks; returns
    /// the seconds it took, or `None` after `limit` seconds.
    fn time_to_break(
        d: &mut Digging,
        target: (BlockPos, Option<f32>),
        dt: f32,
        limit: f32,
    ) -> Option<f32> {
        let mut t = 0.0;
        loop {
            if d.tick(dt, true, Some(target)) == DigStep::Break {
                return Some(t);
            }
            t += dt;
            if t > limit {
                return None;
            }
        }
    }

    #[test]
    fn break_time_follows_hardness() {
        assert_eq!(break_time(None), 0.0);
        assert_eq!(break_time(Some(0.0)), 0.0);
        assert!((break_time(Some(1.0)) - 1.5).abs() < 1e-6);
        assert!((break_time(Some(0.5)) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn held_block_breaks_after_its_break_time() {
        let mut d = Digging::new();
        let t = time_to_break(&mut d, (A, Some(1.0)), 1.0 / 60.0, 10.0).expect("breaks");
        assert!((t - 1.5).abs() < 0.02, "took {t} s");
    }

    #[test]
    fn soft_block_breaks_on_the_first_frame() {
        let mut d = Digging::new();
        assert_eq!(d.tick(0.016, true, Some((A, None))), DigStep::Break);
        let mut d = Digging::new();
        assert_eq!(d.tick(0.016, true, Some((A, Some(0.0)))), DigStep::Break);
    }

    #[test]
    fn soft_blocks_repeat_with_a_delay_while_held() {
        let mut d = Digging::new();
        assert_eq!(d.tick(0.016, true, Some((A, None))), DigStep::Break);
        // The next block waits for the delay.
        let t = time_to_break(&mut d, (B, None), 0.01, 1.0).expect("breaks");
        assert!((t - REPEAT_DELAY).abs() < 0.015, "took {t} s");
    }

    #[test]
    fn release_resets_progress_and_delay() {
        let mut d = Digging::new();
        for _ in 0..30 {
            d.tick(0.025, true, Some((A, Some(1.0))));
        }
        let (_, p) = d.progress().expect("digging");
        assert!(p > 0.4 && p < 0.6, "progress {p}");
        assert_eq!(d.tick(0.025, false, Some((A, Some(1.0)))), DigStep::Idle);
        assert_eq!(d.progress(), None);
        // A new press after a break digs at once (no delay).
        assert_eq!(d.tick(0.016, true, Some((A, None))), DigStep::Break);
        d.tick(0.016, false, None);
        assert_eq!(d.tick(0.016, true, Some((B, None))), DigStep::Break);
    }

    #[test]
    fn changing_target_starts_over() {
        let mut d = Digging::new();
        for _ in 0..40 {
            d.tick(0.025, true, Some((A, Some(1.0))));
        }
        assert_eq!(
            d.tick(0.025, true, Some((B, Some(1.0)))),
            DigStep::Progress(0.0)
        );
        let t = time_to_break(&mut d, (B, Some(1.0)), 0.025, 10.0).expect("breaks");
        assert!((t - 1.5).abs() < 0.03, "took {t} s");
        // Looking at the sky resets too.
        d.tick(0.025, true, Some((A, Some(1.0))));
        d.tick(0.5, true, Some((A, Some(1.0))));
        assert_eq!(d.tick(0.025, true, None), DigStep::Idle);
        assert_eq!(
            d.tick(0.025, true, Some((A, Some(1.0)))),
            DigStep::Progress(0.0)
        );
    }

    #[test]
    fn crack_stages_cover_ten_steps() {
        let mut d = Digging::new();
        d.tick(0.0, true, Some((A, Some(1.0))));
        assert_eq!(d.crack_stage(), Some((A, 0)));
        d.tick(0.75, true, Some((A, Some(1.0))));
        assert_eq!(d.crack_stage(), Some((A, 5)));
        d.tick(0.7, true, Some((A, Some(1.0))));
        assert_eq!(d.crack_stage(), Some((A, 9)));
    }

    #[test]
    fn a_long_frame_never_skips_the_break() {
        let mut d = Digging::new();
        d.tick(0.0, true, Some((A, Some(1.0))));
        assert_eq!(d.tick(5.0, true, Some((A, Some(1.0)))), DigStep::Break);
    }
}
