//! Test mode (T1-66): scenarios for the automatic run through a real world,
//! the run's numbers, its frame-time chart and its report.
//!
//! A scenario is a TOML file in a mod's `data/bench/` folder (the built-in
//! ones are in `mods/core/data/bench/`), so a new one needs no code:
//!
//! ```toml
//! description = "Fly a 1000-block square at 16 chunks"
//! route = "fly"        # fly | line | circle | climb | walk
//! speed = 5.5          # blocks per second (flying routes)
//! height = 12          # blocks above the ground (flying routes)
//! warmup = 30          # seconds of loading before measuring
//! seconds = 120        # seconds measured
//! screenshots = [10, 60, 110]   # seconds into the measurement
//!
//! [settings]           # only what is set here changes (not saved)
//! quality = "high"
//! render_distance = 16
//! far_view = 256
//! ```
//!
//! The run itself (driving the player, recording frames, taking the
//! screenshots) is in the client binary's `bench` module; this module is
//! what can be tested without a window.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use render::terrain::profiles::{MAX_RENDER_DISTANCE, MIN_RENDER_DISTANCE, QualityProfile};
use serde::Deserialize;

use crate::settings::Settings;

/// The world seed every scenario uses unless it sets its own (the T1-15
/// route's), so runs on different days and machines see the same terrain.
pub const SEED: u64 = 12_345;
/// Flying speed in blocks per second at fly-speed multiplier 1. Measured on
/// the T1-15 route: multiplier 0.5 flew ≈ 5.5 blocks/s.
pub const FLY_BLOCKS_PER_SECOND: f64 = 11.0;
/// The fly-speed multipliers the movement profile allows (`sim::physics`).
const FLY_MULTIPLIER: [f64; 2] = [0.25, 8.0];
/// A frame longer than this is a spike (the stage 1 exit criterion).
pub const SPIKE_MS: f32 = 33.0;
/// The top of the `climb` route (T1-47: the view from up high).
pub const CLIMB_TOP: f64 = 300.0;
/// At most this many screenshots of slow frames per run.
pub const MAX_SPIKE_SHOTS: usize = 8;
/// Longest run accepted, seconds.
pub const MAX_SECONDS: f64 = 3600.0;

/// The path a scenario takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// A 1000-block square, flown at `height` above the ground (T1-15).
    #[default]
    Fly,
    /// Straight out, never turning: new land all the time, the hardest case
    /// for loading and the far view.
    Line,
    /// A circle of 200 blocks' radius: the same land seen from every side.
    Circle,
    /// Up to y 300 in the first half, back down in the second (T1-47).
    Climb,
    /// Sprinting on the ground at the walking speed (`speed` is ignored).
    Walk,
}

impl RouteKind {
    /// The name used in files and reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Fly => "fly",
            Self::Line => "line",
            Self::Circle => "circle",
            Self::Climb => "climb",
            Self::Walk => "walk",
        }
    }

    /// Whether the player flies (and `speed` and `height` apply).
    #[must_use]
    pub fn flies(self) -> bool {
        self != Self::Walk
    }
}

/// Settings a scenario runs with. Unset ones stay as the player has them;
/// none of them is saved.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSettings {
    /// The quality preset.
    pub quality: Option<QualityProfile>,
    /// Render distance in chunks, `8..=32`.
    pub render_distance: Option<u32>,
    /// Far view in chunks: 0 (off) to 1024, in steps of 32.
    pub far_view: Option<u32>,
    /// The voxel far view (T1-59): squares drawn from voxel sections over
    /// the height tiles.
    pub voxel_lod: Option<bool>,
    /// Smooth lighting.
    pub smooth_lighting: Option<bool>,
    /// Ambient occlusion.
    pub ambient_occlusion: Option<bool>,
    /// Screen-space ambient occlusion (T1-63): off, low, medium, high.
    pub ssao: Option<crate::settings::ScreenAo>,
    /// Fog.
    pub fog: Option<bool>,
    /// Wait for the display's refresh.
    pub vsync: Option<bool>,
    /// Frame rate cap; 0 = unlimited.
    pub max_fps: Option<u32>,
}

impl ScenarioSettings {
    /// `settings` with this scenario's values applied.
    pub fn apply(&self, settings: &mut Settings) {
        if let Some(q) = self.quality {
            settings.quality = q;
            settings.render_distance = None;
        }
        if let Some(d) = self.render_distance {
            settings.render_distance = Some(d);
        }
        if let Some(v) = self.far_view {
            settings.far_view = v;
        }
        if let Some(v) = self.voxel_lod {
            settings.voxel_lod = v;
        }
        if let Some(v) = self.smooth_lighting {
            settings.smooth_lighting = Some(v);
        }
        if let Some(v) = self.ambient_occlusion {
            settings.ambient_occlusion = Some(v);
        }
        if let Some(v) = self.ssao {
            settings.ssao = v;
        }
        if let Some(v) = self.fog {
            settings.fog = v;
        }
        if let Some(v) = self.vsync {
            settings.vsync = v;
        }
        if let Some(v) = self.max_fps {
            settings.max_fps = v;
        }
    }
}

/// One test-mode scenario.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// The file name without `.toml` (set when loaded).
    #[serde(skip)]
    pub name: String,
    /// One line for the menu and the report.
    #[serde(default)]
    pub description: String,
    /// World seed.
    #[serde(default = "default_seed")]
    pub seed: u64,
    /// The path.
    #[serde(default)]
    pub route: RouteKind,
    /// Blocks per second (flying routes; the movement profile allows about
    /// 2.75 to 88).
    #[serde(default = "default_speed")]
    pub speed: f64,
    /// Blocks above the ground (flying routes).
    #[serde(default = "default_height")]
    pub height: f64,
    /// Seconds of loading before measuring.
    #[serde(default = "default_warmup")]
    pub warmup: f64,
    /// Seconds measured.
    #[serde(default = "default_seconds")]
    pub seconds: f64,
    /// Screenshots, in seconds into the measurement.
    #[serde(default)]
    pub screenshots: Vec<f64>,
    /// A screenshot of every frame slower than this (ms), at most
    /// [`MAX_SPIKE_SHOTS`]; 0 = none.
    #[serde(default = "default_spike_shot_ms")]
    pub spike_screenshot_ms: f32,
    /// Settings for the run.
    #[serde(default)]
    pub settings: ScenarioSettings,
}

fn default_seed() -> u64 {
    SEED
}
fn default_speed() -> f64 {
    5.5
}
fn default_height() -> f64 {
    12.0
}
fn default_warmup() -> f64 {
    30.0
}
fn default_seconds() -> f64 {
    120.0
}
fn default_spike_shot_ms() -> f32 {
    100.0
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            name: "fly-default".to_owned(),
            description: String::new(),
            seed: SEED,
            route: RouteKind::Fly,
            speed: default_speed(),
            height: default_height(),
            warmup: default_warmup(),
            seconds: default_seconds(),
            screenshots: Vec::new(),
            spike_screenshot_ms: default_spike_shot_ms(),
            settings: ScenarioSettings::default(),
        }
    }
}

impl Scenario {
    /// Parses a scenario file's text; `name` is its file name.
    ///
    /// # Errors
    /// A TOML error or a value out of range, with the field named.
    pub fn parse(name: &str, text: &str) -> Result<Self, String> {
        let mut s: Self = toml::from_str(text).map_err(|e| format!("scenario {name}: {e}"))?;
        s.name = name.to_owned();
        s.validate()?;
        Ok(s)
    }

    /// The flying speeds a scenario may set, blocks per second (the fly
    /// speed notches' range).
    #[must_use]
    pub fn speed_range() -> [f64; 2] {
        FLY_MULTIPLIER.map(|m| m * FLY_BLOCKS_PER_SECOND)
    }

    /// Checks every value's range.
    ///
    /// # Errors
    /// The first value out of range, with the field named.
    pub fn validate(&self) -> Result<(), String> {
        let bad = |what: String| Err(format!("scenario {}: {what}", self.name));
        let [lo, hi] = FLY_MULTIPLIER.map(|m| m * FLY_BLOCKS_PER_SECOND);
        if self.route.flies() && !(lo..=hi).contains(&self.speed) {
            return bad(format!(
                "speed {} is outside {lo:.2}..={hi:.0} blocks/s",
                self.speed
            ));
        }
        if !(2.0..=CLIMB_TOP).contains(&self.height) {
            return bad(format!("height {} is outside 2..=300", self.height));
        }
        if !(0.0..=600.0).contains(&self.warmup) {
            return bad(format!("warmup {} s is outside 0..=600", self.warmup));
        }
        if !(self.seconds > 0.0 && self.seconds <= MAX_SECONDS) {
            return bad(format!("seconds {} is outside (0, 3600]", self.seconds));
        }
        if let Some(t) = self
            .screenshots
            .iter()
            .find(|t| !(0.0..=self.seconds).contains(*t))
        {
            return bad(format!("screenshot at {t} s is outside the run"));
        }
        if self.spike_screenshot_ms < 0.0 {
            return bad("spike_screenshot_ms is negative".to_owned());
        }
        let s = &self.settings;
        if let Some(d) = s.render_distance
            && !(MIN_RENDER_DISTANCE..=MAX_RENDER_DISTANCE).contains(&d)
        {
            return bad(format!(
                "render_distance {d} is outside {MIN_RENDER_DISTANCE}..={MAX_RENDER_DISTANCE}"
            ));
        }
        if let Some(f) = s.far_view
            && (f > 1024 || f % 32 != 0)
        {
            return bad(format!("far_view {f} must be 0..=1024 in steps of 32"));
        }
        Ok(())
    }

    /// The fly-speed multiplier for [`Scenario::speed`].
    #[must_use]
    pub fn fly_multiplier(&self) -> f64 {
        (self.speed / FLY_BLOCKS_PER_SECOND).clamp(FLY_MULTIPLIER[0], FLY_MULTIPLIER[1])
    }

    /// The scenario with the command line's or the menu's overrides.
    ///
    /// # Errors
    /// An override out of range.
    pub fn with_overrides(
        mut self,
        speed: Option<f64>,
        seconds: Option<f64>,
    ) -> Result<Self, String> {
        if let Some(v) = speed {
            self.speed = v;
        }
        if let Some(v) = seconds {
            self.seconds = v;
            self.screenshots.retain(|t| *t <= v);
        }
        self.validate()?;
        Ok(self)
    }

    /// The folder name of a run started at `stamp`.
    #[must_use]
    pub fn run_folder(&self, stamp: &str) -> String {
        let name: String = self
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!("{stamp}-{name}")
    }
}

/// Every scenario of the build: `data/bench/*.toml` of each mod, in mod
/// order; a later mod's file replaces an earlier one of the same name.
/// Files that do not parse are returned as errors next to the rest.
#[must_use]
pub fn load(data_dirs: &[PathBuf]) -> (Vec<Scenario>, Vec<String>) {
    let mut found: Vec<Scenario> = Vec::new();
    let mut errors = Vec::new();
    for dir in data_dirs {
        let Ok(entries) = std::fs::read_dir(dir.join("bench")) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .collect();
        files.sort();
        for f in files {
            let name = f
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let parsed = std::fs::read_to_string(&f)
                .map_err(|e| format!("scenario {name}: {e}"))
                .and_then(|t| Scenario::parse(&name, &t));
            match parsed {
                Ok(s) => {
                    found.retain(|o| o.name != s.name);
                    found.push(s);
                }
                Err(e) => errors.push(e),
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    (found, errors)
}

/// The numbers of a run, from its frame times in ms.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    /// Frames measured.
    pub frames: usize,
    /// Seconds measured (the sum of the frame times).
    pub seconds: f32,
    /// Frames per second over the run.
    pub avg_fps: f32,
    /// The average FPS of the slowest 1 % of frames.
    pub low1_fps: f32,
    /// Frame time percentiles and the longest, ms.
    pub p50: f32,
    /// 95th percentile, ms.
    pub p95: f32,
    /// 99th percentile, ms.
    pub p99: f32,
    /// The longest frame, ms.
    pub max: f32,
    /// Frames over [`SPIKE_MS`].
    pub spikes: usize,
}

impl Stats {
    /// The numbers of `frames` (ms each).
    #[must_use]
    pub fn of(frames: &[f32]) -> Self {
        let mut sorted = frames.to_vec();
        sorted.sort_by(f32::total_cmp);
        let n = sorted.len().max(1);
        let total: f32 = frames.iter().sum();
        let slow = &sorted[sorted.len() - n.div_ceil(100).min(sorted.len())..];
        let pct = |p: f32| {
            sorted
                .get(((n - 1) as f32 * p) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        Self {
            frames: frames.len(),
            seconds: total / 1000.0,
            avg_fps: frames.len() as f32 * 1000.0 / total.max(1e-3),
            low1_fps: slow.len() as f32 * 1000.0 / slow.iter().sum::<f32>().max(1e-3),
            p50: pct(0.5),
            p95: pct(0.95),
            p99: pct(0.99),
            max: sorted.last().copied().unwrap_or(0.0),
            spikes: frames.iter().filter(|&&f| f > SPIKE_MS).count(),
        }
    }
}

/// Chart size in SVG units.
const CHART_W: f32 = 960.0;
const CHART_H: f32 = 320.0;
const PAD_L: f32 = 48.0;
const PAD_R: f32 = 12.0;
const PAD_T: f32 = 28.0;
const PAD_B: f32 = 32.0;
/// At most this many spike marks (the rest are counted in the title).
const MAX_MARKS: usize = 400;

/// The frame-time chart of a run as an SVG image: frame time (ms) over the
/// run's time, the slowest frame of each pixel column drawn so no spike
/// hides, lines at 60 and 30 FPS, spikes over [`SPIKE_MS`] marked in red.
/// Plain text, no dependency; the same input gives the same bytes.
#[must_use]
pub fn svg_chart(frames: &[f32], title: &str) -> String {
    let total: f32 = frames.iter().sum::<f32>().max(1.0);
    let max = frames.iter().copied().fold(0.0f32, f32::max);
    // The y range: 50 ms at least, up to the slowest frame, at most 250.
    let top = (max.max(50.0) / 25.0).ceil().min(10.0) * 25.0;
    let plot_w = CHART_W - PAD_L - PAD_R;
    let plot_h = CHART_H - PAD_T - PAD_B;
    let x_of = |t: f32| PAD_L + t / total * plot_w;
    let y_of = |ms: f32| PAD_T + plot_h - ms.min(top) / top * plot_h;
    let mut svg = String::new();
    let _ = writeln!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CHART_W} {CHART_H}" width="{CHART_W}" height="{CHART_H}" font-family="sans-serif" font-size="12">"##
    );
    let _ = writeln!(
        svg,
        r##"<rect width="{CHART_W}" height="{CHART_H}" fill="#ffffff"/>"##
    );
    let _ = writeln!(
        svg,
        r##"<text x="{PAD_L}" y="18" fill="#222">{}</text>"##,
        escape(title)
    );
    // Grid: every 25 ms; 16.7 ms (60 FPS) and 33.3 ms (30 FPS) dashed.
    let mut ms = 0.0;
    while ms <= top {
        let y = y_of(ms);
        let _ = writeln!(
            svg,
            r##"<line x1="{PAD_L}" y1="{y:.1}" x2="{:.1}" y2="{y:.1}" stroke="#e4e4e4"/><text x="{:.1}" y="{:.1}" fill="#666" text-anchor="end">{ms:.0}</text>"##,
            CHART_W - PAD_R,
            PAD_L - 6.0,
            y + 4.0
        );
        ms += 25.0;
    }
    for (ms, label) in [(1000.0 / 60.0, "60 FPS"), (1000.0 / 30.0, "30 FPS")] {
        let y = y_of(ms);
        let _ = writeln!(
            svg,
            r##"<line x1="{PAD_L}" y1="{y:.1}" x2="{:.1}" y2="{y:.1}" stroke="#999" stroke-dasharray="4 4"/><text x="{:.1}" y="{:.1}" fill="#999" text-anchor="end">{label}</text>"##,
            CHART_W - PAD_R,
            CHART_W - PAD_R - 2.0,
            y - 3.0
        );
    }
    // Seconds along the bottom: about 8 labels.
    let step = nice_step(total / 1000.0 / 8.0);
    let mut s = 0.0;
    while s <= total / 1000.0 + 1e-3 {
        let x = x_of(s * 1000.0);
        let _ = writeln!(
            svg,
            r##"<text x="{x:.1}" y="{:.1}" fill="#666" text-anchor="middle">{s:.0} s</text>"##,
            CHART_H - 10.0
        );
        s += step;
    }
    // The curve: per pixel column, its slowest frame.
    let columns = plot_w as usize;
    let mut worst = vec![f32::NAN; columns];
    let mut t = 0.0;
    for &f in frames {
        let c = ((t / total * plot_w) as usize).min(columns - 1);
        worst[c] = if worst[c].is_nan() {
            f
        } else {
            worst[c].max(f)
        };
        t += f;
    }
    svg.push_str(r##"<polyline fill="none" stroke="#2563eb" stroke-width="1" points=""##);
    let mut first = true;
    for (c, w) in worst.iter().enumerate() {
        if w.is_nan() {
            continue;
        }
        if !first {
            svg.push(' ');
        }
        first = false;
        let _ = write!(svg, "{:.1},{:.1}", PAD_L + c as f32 + 0.5, y_of(*w));
    }
    svg.push_str("\"/>\n");
    // Spikes.
    let mut t = 0.0;
    let mut marks = 0;
    for &f in frames {
        if f > SPIKE_MS && marks < MAX_MARKS {
            marks += 1;
            let _ = writeln!(
                svg,
                r##"<circle cx="{:.1}" cy="{:.1}" r="2.5" fill="#dc2626"/>"##,
                x_of(t),
                y_of(f)
            );
        }
        t += f;
    }
    svg.push_str("</svg>\n");
    svg
}

fn nice_step(raw: f32) -> f32 {
    for s in [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0] {
        if s >= raw {
            return s;
        }
    }
    1200.0
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// What a finished run hands to [`report_markdown`].
pub struct RunInfo<'a> {
    /// The scenario as run (with overrides).
    pub scenario: &'a Scenario,
    /// Frame times, ms.
    pub frames: &'a [f32],
    /// GPU, backend and vsync line.
    pub gpu: &'a str,
    /// The settings in effect (preset and distances).
    pub profile: &'a str,
    /// Horizontal distance covered while measuring.
    pub distance: f64,
    /// Why the run stopped early, if it did.
    pub aborted: Option<&'a str>,
    /// The spike-cause section (T1-25).
    pub causes: &'a str,
    /// Peak and average process memory, MiB.
    pub memory_mib: (f64, f64),
    /// Screenshot files in the run's folder, with when they were taken.
    pub shots: &'a [(String, String)],
    /// Whole-frame GPU times measured during the run, ms (T1-66; empty
    /// without timestamp queries).
    pub gpu_frames: &'a [f32],
}

/// The report line of the measured GPU frame times: p50 / p95 / longest and
/// how many frames were measured, or why there is no number.
#[must_use]
pub fn gpu_line(gpu_frames: &[f32]) -> String {
    if gpu_frames.is_empty() {
        return "not measured (no GPU timestamp queries)".to_owned();
    }
    let s = Stats::of(gpu_frames);
    format!(
        "{:.2} / {:.2} / {:.2} ms ({} frames measured)",
        s.p50, s.p95, s.max, s.frames
    )
}

/// The run's `report.md`.
#[must_use]
pub fn report_markdown(run: &RunInfo<'_>) -> String {
    let s = Stats::of(run.frames);
    let sc = run.scenario;
    let mut md = format!("# Test mode: {}\n\n", sc.name);
    if let Some(r) = run.aborted {
        let _ = writeln!(md, "**RUN STOPPED EARLY:** {r}\n");
    }
    if !sc.description.is_empty() {
        let _ = writeln!(md, "{}\n", sc.description);
    }
    let speed = if run.distance > 0.0 && s.seconds > 0.0 {
        format!(
            "{:.1} blocks/s measured",
            run.distance / f64::from(s.seconds)
        )
    } else {
        "not measured".to_owned()
    };
    let _ = writeln!(
        md,
        "- Route: {}, speed set {} ({speed}), {:.0} blocks covered\n- Seed {}, warm-up {:.0} s, measured {:.0} s of {:.0} s\n- GPU: {}\n- Settings: {}\n",
        sc.route.name(),
        if sc.route.flies() {
            format!("{} blocks/s", sc.speed)
        } else {
            "walking".to_owned()
        },
        run.distance,
        sc.seed,
        sc.warmup,
        s.seconds,
        sc.seconds,
        run.gpu.trim_start_matches("GPU: "),
        run.profile,
    );
    let _ = writeln!(
        md,
        "| Number | Value | Target |\n| --- | --- | --- |\n\
         | Frames | {} | |\n\
         | Average FPS | {:.1} | 60 |\n\
         | 1 % low FPS | {:.1} | ≥ 45 |\n\
         | Frame time p50 / p95 / p99 | {:.2} / {:.2} / {:.2} ms | |\n\
         | Longest frame | {:.2} ms | |\n\
         | Frames over 33 ms | {} | 0 |\n\
         | GPU frame time p50 / p95 / longest | {} | |\n\
         | Process memory peak / average | {:.0} / {:.0} MiB | ≤ 1536 MiB |\n",
        s.frames,
        s.avg_fps,
        s.low1_fps,
        s.p50,
        s.p95,
        s.p99,
        s.max,
        s.spikes,
        gpu_line(run.gpu_frames),
        run.memory_mib.0,
        run.memory_mib.1,
    );
    md.push_str("## Frame time\n\n![frame time](chart.svg)\n\n");
    if !run.shots.is_empty() {
        md.push_str("## Screenshots\n\n");
        for (file, when) in run.shots {
            let _ = writeln!(md, "**{when}**\n\n![{when}]({file})\n");
        }
    }
    let _ = writeln!(
        md,
        "## Spikes\n\n```text\n{}```\n\nFiles: `frames.csv` (every frame), `spikes.csv` (where each slow frame's time went).",
        run.causes
    );
    md
}

/// `YYYYMMDD-HHMMSSZ` for Unix seconds (UTC), as the launcher's reports
/// name their folders.
#[must_use]
pub fn utc_stamp(secs: u64) -> String {
    // Days to a civil date (H. Hinnant's algorithm).
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// `<data>/bench`, where runs are written.
#[must_use]
pub fn bench_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bench")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_with_defaults_and_settings() {
        let s = Scenario::parse(
            "far",
            "route = \"line\"\nspeed = 22\nseconds = 60\nscreenshots = [5, 30]\n[settings]\nquality = \"ultra\"\nfar_view = 512\n",
        )
        .expect("valid");
        assert_eq!(s.name, "far");
        assert_eq!(s.route, RouteKind::Line);
        assert_eq!(s.seed, SEED);
        assert!((s.fly_multiplier() - 2.0).abs() < 1e-9);
        assert_eq!(s.settings.quality, Some(QualityProfile::Ultra));
        let mut settings = Settings {
            render_distance: Some(20),
            ..Settings::default()
        };
        s.settings.apply(&mut settings);
        assert_eq!(settings.quality, QualityProfile::Ultra);
        assert_eq!(settings.render_distance, None, "the preset's own distance");
        assert_eq!(settings.far_view, 512);
    }

    #[test]
    fn rejects_bad_values_naming_them() {
        let err = |t: &str| Scenario::parse("x", t).expect_err("invalid");
        assert!(err("speed = 500").contains("speed 500"));
        assert!(err("seconds = 0").contains("seconds 0"));
        assert!(err("seconds = 10\nscreenshots = [11]").contains("screenshot at 11"));
        assert!(err("[settings]\nrender_distance = 4").contains("render_distance 4"));
        assert!(err("[settings]\nfar_view = 100").contains("far_view 100"));
        assert!(err("rout = \"fly\"").contains("unknown field"));
        assert!(err("route = \"teleport\"").contains("unknown variant"));
        // Walking ignores the speed.
        assert!(Scenario::parse("w", "route = \"walk\"\nspeed = 500").is_ok());
    }

    #[test]
    fn overrides_are_checked_and_trim_screenshots() {
        let s = Scenario::parse("a", "seconds = 100\nscreenshots = [10, 90]").expect("valid");
        let o = s
            .clone()
            .with_overrides(Some(11.0), Some(50.0))
            .expect("valid");
        assert_eq!(o.screenshots, vec![10.0]);
        assert!((o.fly_multiplier() - 1.0).abs() < 1e-9);
        assert!(s.with_overrides(Some(1000.0), None).is_err());
    }

    #[test]
    fn built_in_scenarios_load() {
        let core = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mods/core/data");
        let (found, errors) = load(&[core]);
        assert!(errors.is_empty(), "{errors:?}");
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        for n in [
            "climb-high",
            "far-256",
            "far-256-tiles",
            "fly-default",
            "fly-far-512",
            "options",
            "sprint-line",
            "weak-pc",
        ] {
            assert!(names.contains(&n), "{n} missing from {names:?}");
        }
    }

    #[test]
    fn a_scenario_switches_the_voxel_far_view() {
        let core = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mods/core/data");
        let (found, errors) = load(&[core]);
        assert!(errors.is_empty(), "{errors:?}");
        let get = |name: &str| found.iter().find(|s| s.name == name).expect(name);
        // The same run twice, once from sections and once from tiles only.
        let (on, off) = (get("far-256"), get("far-256-tiles"));
        assert_eq!(on.route, off.route);
        assert_eq!(on.speed, off.speed);
        assert_eq!(on.settings.far_view, off.settings.far_view);
        assert_eq!(on.settings.far_view, Some(256));
        let mut settings = Settings::default();
        off.settings.apply(&mut settings);
        assert!(!settings.voxel_lod);
        on.settings.apply(&mut settings);
        assert!(settings.voxel_lod);
    }

    #[test]
    fn a_later_mod_replaces_a_scenario() {
        let root = std::env::temp_dir().join(format!("scenario-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (m, text) in [("a", "seconds = 10"), ("b", "seconds = 20")] {
            let d = root.join(m).join("bench");
            std::fs::create_dir_all(&d).expect("mkdir");
            std::fs::write(d.join("same.toml"), text).expect("write");
        }
        std::fs::write(root.join("b/bench/broken.toml"), "seconds = -1").expect("write");
        let (found, errors) = load(&[root.join("a"), root.join("b")]);
        assert_eq!(found.len(), 1);
        assert!((found[0].seconds - 20.0).abs() < 1e-9);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn utc_stamps() {
        assert_eq!(utc_stamp(0), "19700101-000000Z");
        assert_eq!(utc_stamp(1_797_018_185), "20261211-194305Z");
        assert_eq!(utc_stamp(951_782_400), "20000229-000000Z");
    }

    #[test]
    fn stats_of_a_known_run() {
        let mut frames = vec![16.0f32; 990];
        frames.extend([40.0f32; 10]);
        let s = Stats::of(&frames);
        assert_eq!(s.spikes, 10);
        assert!((s.low1_fps - 25.0).abs() < 1e-3);
        assert!((s.p50 - 16.0).abs() < 1e-6 && (s.max - 40.0).abs() < 1e-6);
        assert_eq!(Stats::of(&[]).frames, 0);
    }

    #[test]
    fn chart_matches_the_golden_file() {
        // 10 s at 60 FPS with a 45 ms and a 120 ms frame.
        let mut frames = vec![16.0f32; 600];
        frames[200] = 45.0;
        frames[450] = 120.0;
        let svg = svg_chart(&frames, "golden <test>");
        let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/chart-golden.svg");
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&golden, &svg).expect("write golden");
        }
        let want = std::fs::read_to_string(&golden).expect("golden file");
        assert_eq!(
            svg, want,
            "run with UPDATE_GOLDEN=1 after a deliberate change"
        );
        assert_eq!(svg.matches("<circle").count(), 2);
        assert!(svg.contains("golden &lt;test&gt;"));
    }

    #[test]
    fn report_has_numbers_chart_and_shots() {
        let sc = Scenario::default();
        let frames = vec![16.0f32; 100];
        let shots = vec![("shot-010s.png".to_owned(), "10 s".to_owned())];
        let md = report_markdown(&RunInfo {
            scenario: &sc,
            frames: &frames,
            gpu: "test GPU",
            profile: "high (16 chunks)",
            distance: 8.8,
            aborted: None,
            causes: "spikes attributed: 0\n",
            memory_mib: (300.0, 200.0),
            gpu_frames: &[],
            shots: &shots,
        });
        assert!(md.starts_with("# Test mode: fly-default"));
        assert!(md.contains("| Average FPS | 62.5 | 60 |"), "{md}");
        assert!(md.contains("5.5 blocks/s measured"), "{md}");
        assert!(md.contains("![frame time](chart.svg)"));
        assert!(md.contains("![10 s](shot-010s.png)"));
    }
}
