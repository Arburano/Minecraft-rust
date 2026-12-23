//! The test mode's run (T1-66; first the stage 1 exit measurement, T1-15,
//! and frame spike attribution, T1-25): a scenario's route through a
//! fixed-seed world, logging every frame time, the process memory and, for
//! every frame over 33 ms, where the frame went; screenshots at the
//! scenario's times and after slow frames.
//! `client --test-scenario NAME [--speed N] [--seconds N]`, or the older
//! `client --bench-route SECONDS [--bench-mode fly|walk]`.
//!
//! Routes (`client::scenario::RouteKind`): `fly` a 1000-block square at a
//! height above the ground; `line` straight out; `circle` 200 blocks'
//! radius; `climb` up to y 300 and back; `walk` sprinting on the ground
//! (≈ 5.6 blocks/s, jumping over steps, turning when stuck).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use client::scenario::{self, RouteKind, Scenario};
use client::session::{Session, UpdateCost};
use render::terrain::profiles::QualityProfile;
use sim::physics::PlayerInput;

use crate::view::{PrepareCost, SyncCost};

/// Side of the square route in blocks.
const SIDE: f64 = 1000.0;
/// Radius of the circle route in blocks.
const RADIUS: f64 = 200.0;
/// Fixed ticks per second (the route turns once per tick).
const TPS: f64 = 20.0;
/// A frame longer than this is a spike (the exit criterion).
pub const SPIKE_MS: f32 = scenario::SPIKE_MS;
/// Spikes recorded in full; later ones are only counted (no allocation while
/// measuring).
const SPIKE_CAPACITY: usize = 8192;
/// Walking: ticks between progress checks, and the progress that counts as
/// not stuck.
const STUCK_TICKS: u32 = 60;
const STUCK_BLOCKS: f64 = 2.0;
/// The run is given up when no frame was presented for this long (a
/// minimized window, the display off, a lost GPU), T1-26.
const STALL: Duration = Duration::from_secs(30);
/// The run is given up when the player is not playing this long after the
/// world opened (terrain never ready around it).
const NEVER_PLAYED: Duration = Duration::from_secs(300);
/// A progress line on stdout this often, so a stuck run shows why.
const HEARTBEAT: Duration = Duration::from_secs(60);

/// Which route to take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Route {
    /// Fly 12 blocks above the ground at 16 chunks (T1-15, the stress case).
    #[default]
    Fly,
    /// Sprint on the ground at 12 chunks (the exit criterion literally).
    Walk,
}

impl Route {
    /// The quality profile the route runs at.
    #[must_use]
    pub fn quality(self) -> QualityProfile {
        match self {
            Self::Fly => QualityProfile::High,
            Self::Walk => QualityProfile::Default,
        }
    }

    /// The `--bench-route` run as a test-mode scenario.
    #[must_use]
    pub fn scenario(self, seconds: u32) -> Scenario {
        let mut s = Scenario {
            name: format!("bench-route-{}", route_name(self)),
            seconds: f64::from(seconds),
            route: match self {
                Self::Fly => RouteKind::Fly,
                Self::Walk => RouteKind::Walk,
            },
            ..Scenario::default()
        };
        s.settings.quality = Some(self.quality());
        s
    }
}

fn describe(s: &Scenario) -> String {
    match s.route {
        RouteKind::Walk => "walked (sprinting) on the ground at ≈ 5.6 blocks/s".to_owned(),
        r => format!(
            "{} {} blocks above the ground at ≈ {} blocks/s",
            match r {
                RouteKind::Line => "flown straight",
                RouteKind::Circle => "flown in a circle",
                RouteKind::Climb => "climbed to y 300 and back, otherwise",
                _ => "flown in a square",
            },
            s.height,
            s.speed
        ),
    }
}

/// Where one frame's time went, measured inside `App::frame`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameCost {
    /// `Session::update` and its parts.
    pub update: UpdateCost,
    /// Fixed 20 TPS ticks run in this frame.
    pub ticks: Duration,
    /// Number of those ticks.
    pub tick_count: u32,
    /// Inside the ticks (T1-26): the route's input (bench only).
    pub tick_input: Duration,
    /// Inside the ticks: the player's physics.
    pub tick_physics: Duration,
    /// Inside the ticks: prediction history and sending the input.
    pub tick_send: Duration,
    /// Building the UI (egui).
    pub ui: Duration,
    /// Terrain and light uploads.
    pub sync: SyncCost,
    /// Camera, culling and draw lists.
    pub prepare: Duration,
    /// Inside `prepare` (T1-26).
    pub prepare_detail: PrepareCost,
    /// Waiting for the next surface texture.
    pub acquire: Duration,
    /// Render passes, egui tessellation and buffers.
    pub encode: Duration,
    /// `queue.submit`.
    pub submit: Duration,
    /// `queue.present`.
    pub present: Duration,
}

/// Names of the phases [`FrameCost::phases`] reports, in order.
pub const PHASES: [&str; 15] = [
    "generation",
    "saved_reads",
    "relight",
    "saves",
    "autosave",
    "ticks",
    "ui",
    "upload_batches",
    "upload_light",
    "prepare",
    "acquire",
    "encode",
    "submit",
    "present",
    "outside",
];

impl FrameCost {
    /// Milliseconds per phase (names in [`PHASES`]) for a frame interval of
    /// `frame_ms`; "outside" is the part no engine phase accounts for (event
    /// handling, the OS, the driver outside our calls).
    #[must_use]
    pub fn phases(&self, frame_ms: f32) -> [f32; 15] {
        let ms = |d: Duration| d.as_secs_f32() * 1000.0;
        let u = &self.update;
        let other_update = u
            .total
            .saturating_sub(u.loader + u.light + u.saves + u.autosave);
        let mut p = [
            // Loader work that is not reading saves, plus the small rest of
            // `update` (spawn placement), which has no phase of its own.
            ms(u.loader.saturating_sub(u.source) + other_update),
            ms(u.source),
            ms(u.light),
            ms(u.saves),
            ms(u.autosave),
            ms(self.ticks),
            ms(self.ui),
            ms(self.sync.batch_time),
            ms(self.sync.light_time),
            ms(self.prepare),
            ms(self.acquire),
            ms(self.encode),
            ms(self.submit),
            ms(self.present),
            0.0,
        ];
        let engine: f32 = p.iter().sum();
        p[14] = (frame_ms - engine).max(0.0);
        p
    }
}

/// One frame over [`SPIKE_MS`].
#[derive(Clone, Copy, Debug)]
struct Spike {
    frame: u32,
    ms: f32,
    cost: FrameCost,
}

/// The running measurement.
pub struct Bench {
    scenario: Scenario,
    /// The run's folder: `<data>/bench/<time>-<scenario>/`.
    dir: PathBuf,
    warmup: Duration,
    duration: Duration,
    started: Option<Instant>,
    frames: Vec<f32>,
    ram: Vec<u64>,
    last_ram: Instant,
    segment_start: Option<[f64; 2]>,
    flying_requested: bool,
    /// Horizontal distance flown while measuring.
    distance: f64,
    last_pos: Option<[f64; 2]>,
    spikes: Vec<Spike>,
    /// Spikes after the first [`SPIKE_CAPACITY`] (counted, not recorded).
    spikes_dropped: u32,
    /// Walking: ticks since the last progress check and where it was.
    stuck_ticks: u32,
    stuck_from: Option<[f64; 2]>,
    /// When the world was opened, the last frame presented and the last
    /// progress line (the watchdog, T1-26).
    opened: Instant,
    last_presented: Instant,
    last_heartbeat: Instant,
    /// Why the run was given up, if it was.
    aborted: Option<String>,
    /// Screenshots taken: (file in `dir`, when).
    shots: Vec<(String, String)>,
    /// The scenario's screenshot times not reached yet, soonest last.
    shots_due: Vec<f64>,
    /// Screenshots of slow frames taken.
    spike_shots: usize,
    /// A screenshot was taken in the frame just drawn: its interval is not
    /// measured (reading the frame back stalls it).
    skip_next: bool,
    /// Frame intervals not measured because of screenshots.
    skipped: u32,
    /// The world's counts at the latest frame (see [`Bench::world_counts`]).
    counts: WorldCounts,
    /// The counts at each measured frame, parallel to `frames`.
    frame_counts: Vec<WorldCounts>,
    /// The player pressed Esc: the run ends with what was recorded.
    stopped: bool,
    /// The GPU time handed over for the frame being drawn (see
    /// [`Bench::gpu_time`]).
    gpu: Option<f32>,
    /// The GPU time per measured frame, parallel to `frames`; `None` where
    /// no new GPU measurement arrived (readbacks lag and skip frames).
    frame_gpu: Vec<Option<f32>>,
}

/// What the world holds at a frame (T1-66): written per frame to `frames.csv`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldCounts {
    /// Columns in the client's world map.
    pub columns: u32,
    /// Far-LOD tiles on the GPU.
    pub far_tiles: u32,
    /// Squares of voxel LOD sections on the GPU (T1-59).
    pub far_squares: u32,
}

impl Bench {
    /// A run of `scenario`, written to `dir`.
    #[must_use]
    pub fn new(scenario: Scenario, dir: PathBuf) -> Self {
        let mut shots_due = scenario.screenshots.clone();
        shots_due.sort_by(|a, b| b.total_cmp(a));
        Self {
            dir,
            warmup: Duration::from_secs_f64(scenario.warmup),
            duration: Duration::from_secs_f64(scenario.seconds),
            started: None,
            frames: Vec::with_capacity(scenario.seconds as usize * 70),
            ram: Vec::new(),
            last_ram: Instant::now(),
            segment_start: None,
            flying_requested: false,
            distance: 0.0,
            last_pos: None,
            spikes: Vec::with_capacity(SPIKE_CAPACITY),
            spikes_dropped: 0,
            stuck_ticks: 0,
            stuck_from: None,
            opened: Instant::now(),
            last_presented: Instant::now(),
            last_heartbeat: Instant::now(),
            aborted: None,
            shots: Vec::new(),
            shots_due,
            spike_shots: 0,
            skip_next: false,
            skipped: 0,
            counts: WorldCounts::default(),
            frame_counts: Vec::with_capacity(scenario.seconds as usize * 70),
            stopped: false,
            gpu: None,
            frame_gpu: Vec::with_capacity(scenario.seconds as usize * 70),
            scenario,
        }
    }

    /// The seconds of warm-up before measuring.
    #[cfg(test)]
    fn warmup(&self) -> Duration {
        self.warmup
    }

    /// Whether the frame being drawn should be saved, and as which file:
    /// a scenario screenshot whose time has come, or the frame right after
    /// one slower than the scenario's `spike_screenshot_ms`. The next frame
    /// interval is then not measured.
    pub fn take_shot(&mut self) -> Option<PathBuf> {
        let t = self.started?.elapsed().as_secs_f64();
        let (file, when) = if self.shots_due.last().is_some_and(|&due| t >= due) {
            let due = self.shots_due.pop().unwrap_or(t);
            (format!("shot-{:04.0}s.png", due), format!("{due:.0} s"))
        } else {
            let limit = self.scenario.spike_screenshot_ms;
            let last = self.frames.last().copied().unwrap_or(0.0);
            if limit <= 0.0 || last <= limit || self.spike_shots >= scenario::MAX_SPIKE_SHOTS {
                return None;
            }
            self.spike_shots += 1;
            (
                format!("spike-{:02}.png", self.spike_shots),
                format!("after a {last:.0} ms frame at {t:.1} s"),
            )
        };
        self.skip_next = true;
        let path = self.dir.join(&file);
        self.shots.push((file, when));
        Some(path)
    }

    /// Checks that the run makes progress; called whenever the event loop
    /// is idle, even when no frame is drawn. Prints a progress line every
    /// minute. Returns `true` when the run must be given up: the world
    /// closed, the player never started playing, or frames stopped being
    /// presented. The reason goes into the summary.
    pub fn watchdog(&mut self, session: Option<&Session>, playing_since: Option<Instant>) -> bool {
        let state = |s: &Session| {
            let p = s.player().pos;
            format!(
                "playing {}, terrain loading {}, position {:.0} {:.0} {:.0}",
                s.is_playing(),
                s.terrain_loading(),
                p.x,
                p.y,
                p.z
            )
        };
        if self.last_heartbeat.elapsed() >= HEARTBEAT {
            self.last_heartbeat = Instant::now();
            let measured = self.started.map_or(0, |t| t.elapsed().as_secs());
            println!(
                "bench: {} s since the world opened, measured {measured} of {} s, {} frames; {}",
                self.opened.elapsed().as_secs(),
                self.duration.as_secs(),
                self.frames.len(),
                session.map_or_else(|| "no world".to_owned(), state)
            );
        }
        let reason = match session {
            None => Some("the world closed".to_owned()),
            Some(s) if playing_since.is_none() && self.opened.elapsed() >= NEVER_PLAYED => {
                Some(format!(
                    "not playing {} s after the world opened ({})",
                    NEVER_PLAYED.as_secs(),
                    state(s)
                ))
            }
            Some(s) if self.last_presented.elapsed() >= STALL => Some(format!(
                "no frame presented for {} s: window minimized, display off or GPU lost ({})",
                self.last_presented.elapsed().as_secs(),
                state(s)
            )),
            Some(_) => None,
        };
        if let Some(r) = reason {
            self.abort(r);
            return true;
        }
        self.stopped
    }

    /// The player pressed Esc: the run ends at the next check and its
    /// folder holds what was recorded so far (T1-66).
    pub fn stop(&mut self) {
        let measured = self.started.map_or(0.0, |t| t.elapsed().as_secs_f64());
        self.abort(format!(
            "stopped with Esc after {measured:.0} of {:.0} measured seconds; the numbers cover that part",
            self.duration.as_secs_f64()
        ));
        self.stopped = true;
    }

    /// The world's counts for the frame being drawn; [`Bench::frame`]
    /// records them with the frame's time.
    pub fn world_counts(&mut self, counts: WorldCounts) {
        self.counts = counts;
    }

    /// A whole frame's GPU milliseconds measured since the last frame, if
    /// any (the timestamps arrive a frame or more late, so the value belongs
    /// to a recent frame, not exactly this one); [`Bench::frame`] records it.
    pub fn gpu_time(&mut self, ms: Option<f32>) {
        self.gpu = ms;
    }

    /// Gives the run up; the summary says why.
    pub fn abort(&mut self, reason: String) {
        eprintln!("bench: run aborted: {reason}");
        self.aborted.get_or_insert(reason);
    }

    /// The route's input for this tick (and yaw changes on the session).
    pub fn input(&mut self, s: &mut Session, playing_since: Option<Instant>) -> PlayerInput {
        let Some(since) = playing_since else {
            return PlayerInput::default();
        };
        if self.scenario.route == RouteKind::Walk {
            return self.walk(s, since);
        }
        if !s.is_flying() {
            // Jump, then double-tap: the toggle comes while rising.
            let toggle = self.flying_requested;
            self.flying_requested = true;
            return PlayerInput {
                jump: !toggle,
                toggle_fly: toggle,
                ..PlayerInput::default()
            };
        }
        s.set_fly_speed(self.scenario.fly_multiplier());
        if since.elapsed() < Duration::from_secs(5) {
            return PlayerInput::default();
        }
        let p = s.player().pos;
        self.track_route(s, [p.x, p.z]);
        // Keep `height` above the ground (mountains are flown over); the
        // climb goes to y 300 in the first half of the measurement.
        let ground = f64::from(
            s.map()
                .height(p.x.floor() as i32, p.z.floor() as i32)
                .unwrap_or(64),
        );
        let mut target = ground.max(62.0) + self.scenario.height;
        if self.scenario.route == RouteKind::Climb
            && self
                .started
                .is_some_and(|t| t.elapsed() < self.duration / 2)
        {
            target = target.max(scenario::CLIMB_TOP);
        }
        PlayerInput {
            forward: 1.0,
            jump: p.y < target,
            descend: p.y > target + 4.0,
            ..PlayerInput::default()
        }
    }

    /// Distance while measuring, and a 90° turn at the end of each side.
    fn track_route(&mut self, s: &mut Session, p: [f64; 2]) {
        let dist =
            |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        if self.started.is_some() {
            if let Some(l) = self.last_pos {
                self.distance += dist(p, l);
            }
            self.last_pos = Some(p);
        }
        let start = *self.segment_start.get_or_insert(p);
        match self.scenario.route {
            RouteKind::Fly | RouteKind::Walk | RouteKind::Climb if dist(p, start) >= SIDE => {
                s.look(std::f64::consts::FRAC_PI_2, 0.0);
                self.segment_start = Some(p);
            }
            // The yaw turns as far per tick as the speed covers of the arc.
            RouteKind::Circle => s.look(self.scenario.speed / RADIUS / TPS, 0.0),
            _ => {}
        }
    }

    /// The walking route: sprint forward, jump when blocked or in water,
    /// turn 90° when stuck (less than 2 blocks of progress in 3 s).
    fn walk(&mut self, s: &mut Session, since: Instant) -> PlayerInput {
        if since.elapsed() < Duration::from_secs(5) {
            return PlayerInput::default();
        }
        let body = *s.player();
        let p = [body.pos.x, body.pos.z];
        self.track_route(s, p);
        let from = *self.stuck_from.get_or_insert(p);
        self.stuck_ticks += 1;
        if self.stuck_ticks >= STUCK_TICKS {
            if ((p[0] - from[0]).powi(2) + (p[1] - from[1]).powi(2)).sqrt() < STUCK_BLOCKS {
                s.look(std::f64::consts::FRAC_PI_2, 0.0);
                self.segment_start = Some(p);
            }
            self.stuck_ticks = 0;
            self.stuck_from = Some(p);
        }
        PlayerInput {
            forward: 1.0,
            sprint: true,
            jump: walk_jump(body.on_ground, body.in_fluid, body.vel.x, body.vel.z),
            ..PlayerInput::default()
        }
    }

    /// Records one frame interval `dt` and, if it is a spike, where the
    /// previous frame's time went (`dt` ends where that frame's work began
    /// the interval). Returns true when the measurement is over.
    pub fn frame(
        &mut self,
        dt: Duration,
        cost: &FrameCost,
        playing_since: Option<Instant>,
    ) -> bool {
        self.last_presented = Instant::now();
        let Some(since) = playing_since else {
            return false;
        };
        if since.elapsed() < self.warmup {
            return false;
        }
        let started = *self.started.get_or_insert_with(Instant::now);
        let gpu = self.gpu.take();
        if std::mem::take(&mut self.skip_next) {
            self.skipped += 1;
            return started.elapsed() >= self.duration;
        }
        let ms = dt.as_secs_f32() * 1000.0;
        if ms > SPIKE_MS {
            if self.spikes.len() < SPIKE_CAPACITY {
                self.spikes.push(Spike {
                    frame: self.frames.len() as u32,
                    ms,
                    cost: *cost,
                });
            } else {
                self.spikes_dropped += 1;
            }
        }
        self.frames.push(ms);
        self.frame_counts.push(self.counts);
        self.frame_gpu.push(gpu);
        if self.last_ram.elapsed() >= Duration::from_secs(1) {
            self.last_ram = Instant::now();
            if let Some(m) = memory_stats::memory_stats() {
                self.ram.push(m.physical_mem as u64);
            }
        }
        started.elapsed() >= self.duration
    }

    /// Writes the run's folder: `report.md`, `chart.svg`, `frames.csv`,
    /// `spikes.csv` and `summary.txt` (the screenshots are already there).
    /// Returns the report's path and the summary.
    pub fn finish(&self, gpu: &str, profile: &str) -> std::io::Result<(PathBuf, String)> {
        let dir = &self.dir;
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("frames.csv"), self.frames_csv())?;
        std::fs::write(dir.join("spikes.csv"), self.spikes_csv())?;
        let stats = scenario::Stats::of(&self.frames);
        let title = format!(
            "{}: frame time (ms) over {:.0} s, {} frames over 33 ms",
            self.scenario.name, stats.seconds, stats.spikes
        );
        std::fs::write(
            dir.join("chart.svg"),
            scenario::svg_chart(&self.frames, &title),
        )?;
        let aborted = self
            .aborted
            .as_ref()
            .map(|r| format!("RUN ABORTED: {r}\n"))
            .unwrap_or_default();
        let causes = self.causes();
        let summary = format!(
            "{aborted}{}scenario {}, route {}: {:.0} blocks {}; {} memory samples; {} frames not measured (screenshots)\n{}{causes}",
            summarize(&self.frames, &self.ram, gpu, profile),
            self.scenario.name,
            self.scenario.route.name(),
            self.distance,
            describe(&self.scenario),
            self.ram.len(),
            self.skipped,
            self.counts_line(),
        );
        std::fs::write(dir.join("summary.txt"), &summary)?;
        let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
        let peak = self.ram.iter().copied().max().unwrap_or(0);
        let avg = self.ram.iter().sum::<u64>() / (self.ram.len().max(1) as u64);
        let report = scenario::report_markdown(&scenario::RunInfo {
            scenario: &self.scenario,
            frames: &self.frames,
            gpu,
            profile,
            distance: self.distance,
            aborted: self.aborted.as_deref(),
            causes: &causes,
            memory_mib: (mib(peak), mib(avg)),
            shots: &self.shots,
            gpu_frames: &self.gpu_frames(),
        });
        let path = dir.join("report.md");
        std::fs::write(&path, report)?;
        Ok((path, summary))
    }

    /// The whole-frame GPU times recorded, ms.
    fn gpu_frames(&self) -> Vec<f32> {
        self.frame_gpu.iter().flatten().copied().collect()
    }

    /// The loaded columns and far meshes at the last measured frame and
    /// their peaks (empty before the first measured frame).
    fn counts_line(&self) -> String {
        let Some(last) = self.frame_counts.last() else {
            return String::new();
        };
        let peak = |f: fn(&WorldCounts) -> u32| self.frame_counts.iter().map(f).max().unwrap_or(0);
        format!(
            "loaded columns {} at the end (peak {}), far tiles on the GPU {} at the end (peak {}), far squares from voxel sections {} at the end (peak {})\nGPU frame time p50 / p95 / longest: {}\n",
            last.columns,
            peak(|c| c.columns),
            last.far_tiles,
            peak(|c| c.far_tiles),
            last.far_squares,
            peak(|c| c.far_squares),
            scenario::gpu_line(&self.gpu_frames()),
        )
    }

    /// One row per measured frame: its time into the run, its length and
    /// the world's counts.
    fn frames_csv(&self) -> String {
        let mut csv = String::from("frame,time_s,ms,columns,far_tiles,far_squares,gpu_ms\n");
        let mut t = 0.0f64;
        for (i, ((f, c), g)) in self
            .frames
            .iter()
            .zip(&self.frame_counts)
            .zip(&self.frame_gpu)
            .enumerate()
        {
            t += f64::from(*f) / 1000.0;
            let gpu = g.map(|g| format!("{g:.3}")).unwrap_or_default();
            let _ = writeln!(
                csv,
                "{i},{t:.3},{f:.3},{},{},{},{gpu}",
                c.columns, c.far_tiles, c.far_squares
            );
        }
        csv
    }

    /// One row per spike: its length, each phase in ms and the counters.
    fn spikes_csv(&self) -> String {
        let mut csv = String::from("frame,ms");
        for name in PHASES {
            let _ = write!(csv, ",{name}_ms");
        }
        csv.push_str(
            ",cause,saved_reads,unloaded_columns,ticks,batches,quads,light_sections,removed_sections",
        );
        // T1-26: inside the loader, the ticks and `prepare`.
        csv.push_str(
            ",unload_ms,apply_ms,scan_ms,submit_ms,longest_submit_ms,applied,candidates,\
             light_jobs,mesh_jobs,meshes_dropped,tick_input_ms,tick_physics_ms,tick_send_ms,\
             visibility_ms,cull_ms,boxes_ms,terrain_ms,visible\n",
        );
        for sp in &self.spikes {
            let phases = sp.cost.phases(sp.ms);
            let _ = write!(csv, "{},{:.3}", sp.frame, sp.ms);
            for v in phases {
                let _ = write!(csv, ",{v:.3}");
            }
            let c = &sp.cost;
            let _ = write!(
                csv,
                ",{},{},{},{},{},{},{},{}",
                PHASES[dominant(&phases)],
                c.update.source_calls,
                c.update.unloaded,
                c.tick_count,
                c.sync.batches,
                c.sync.quads,
                c.sync.light_sections,
                c.sync.removed_sections,
            );
            let ms = |d: Duration| d.as_secs_f32() * 1000.0;
            let l = &c.update.loader_detail;
            let p = &c.prepare_detail;
            let _ = writeln!(
                csv,
                ",{:.3},{:.3},{:.3},{:.3},{:.3},{},{},{},{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{}",
                ms(l.unload),
                ms(l.apply),
                ms(l.scan),
                ms(l.submit),
                ms(l.longest_submit),
                l.applied,
                l.candidates,
                l.light_jobs,
                l.mesh_jobs,
                l.meshes_dropped,
                ms(c.tick_input),
                ms(c.tick_physics),
                ms(c.tick_send),
                ms(p.visibility),
                ms(p.cull),
                ms(p.boxes),
                ms(p.terrain),
                p.visible,
            );
        }
        csv
    }

    /// The summary's spike section.
    fn causes(&self) -> String {
        causes(
            self.spikes.iter().map(|s| (s.ms, s.cost.phases(s.ms))),
            self.spikes_dropped,
        )
    }
}

fn route_name(r: Route) -> &'static str {
    match r {
        Route::Fly => "fly",
        Route::Walk => "walk",
    }
}

/// Jump when blocked on the ground (horizontal speed below 0.1 blocks per
/// tick, about a third of sprinting) or to swim up in water.
#[must_use]
fn walk_jump(on_ground: bool, in_fluid: bool, vx: f64, vz: f64) -> bool {
    in_fluid || (on_ground && vx.hypot(vz) < 0.1)
}

/// Index of the longest phase.
#[must_use]
fn dominant(phases: &[f32; 15]) -> usize {
    let mut best = 0;
    for (i, &v) in phases.iter().enumerate() {
        if v > phases[best] {
            best = i;
        }
    }
    best
}

/// "Spike causes": per dominant phase, how many spikes and their average
/// length, longest first by count; plus the mean of every phase over spikes.
#[must_use]
fn causes(spikes: impl Iterator<Item = (f32, [f32; 15])>, dropped: u32) -> String {
    let mut count = [0u32; 15];
    let mut length = [0f32; 15];
    let mut mean = [0f32; 15];
    let mut n = 0u32;
    for (ms, phases) in spikes {
        let d = dominant(&phases);
        count[d] += 1;
        length[d] += ms;
        for (m, v) in mean.iter_mut().zip(phases) {
            *m += v;
        }
        n += 1;
    }
    let mut out = format!("spikes attributed: {n}");
    if dropped > 0 {
        let _ = write!(out, " (+{dropped} counted, not recorded)");
    }
    out.push('\n');
    if n == 0 {
        return out;
    }
    let mut order: Vec<usize> = (0..15).filter(|&i| count[i] > 0).collect();
    order.sort_by(|&a, &b| count[b].cmp(&count[a]).then(a.cmp(&b)));
    out.push_str("spike causes (longest phase):");
    for i in order {
        let _ = write!(
            out,
            " {} {} (avg {:.1} ms);",
            PHASES[i],
            count[i],
            length[i] / count[i] as f32
        );
    }
    out.push_str("\nmean phase over spikes, ms:");
    for (i, m) in mean.iter().enumerate() {
        let _ = write!(out, " {} {:.2};", PHASES[i], m / n as f32);
    }
    out.push('\n');
    out
}

/// The exit numbers from frame times (ms) and memory samples (bytes).
#[must_use]
pub fn summarize(frames: &[f32], ram: &[u64], gpu: &str, profile: &str) -> String {
    let mut sorted = frames.to_vec();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len().max(1);
    let total: f32 = frames.iter().sum();
    let avg_fps = frames.len() as f32 * 1000.0 / total.max(1e-3);
    // "1% low": the average FPS of the slowest 1% of frames.
    let slow = &sorted[n - n.div_ceil(100).min(n)..];
    let low1 = slow.len() as f32 * 1000.0 / slow.iter().sum::<f32>().max(1e-3);
    let pct = |p: f32| {
        sorted
            .get(((n - 1) as f32 * p) as usize)
            .copied()
            .unwrap_or(0.0)
    };
    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    let ram_peak = ram.iter().copied().max().unwrap_or(0);
    let ram_avg = ram.iter().sum::<u64>() / (ram.len().max(1) as u64);
    let spikes = frames.iter().filter(|&&f| f > SPIKE_MS).count();
    format!(
        "stage 1 exit route: {} frames over {:.0} s, {gpu}, profile {profile}\n\
         average FPS {avg_fps:.1} (target 60)\n\
         1% low FPS {low1:.1} (target >= 45)\n\
         frame time p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms\n\
         frames > 33 ms: {spikes} (target 0)\n\
         process memory peak {:.0} MiB, average {:.0} MiB (target <= 1536 MiB; internal budget 1024 MiB)\n",
        frames.len(),
        total / 1000.0,
        pct(0.5),
        pct(0.99),
        sorted.last().copied().unwrap_or(0.0),
        mib(ram_peak),
        mib(ram_avg),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_numbers() {
        let mut frames = vec![16.0f32; 990];
        frames.extend([40.0f32; 10]);
        let s = summarize(&frames, &[100 << 20, 300 << 20], "test GPU", "Default");
        assert!(s.contains("frames > 33 ms: 10"), "{s}");
        assert!(s.contains("1% low FPS 25.0"), "{s}");
        assert!(s.contains("peak 300 MiB, average 200 MiB"), "{s}");
        assert!(s.contains("max 40.00 ms"), "{s}");
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn phases_split_update_and_leave_the_rest_outside() {
        let cost = FrameCost {
            update: UpdateCost {
                total: ms(60),
                loader: ms(50),
                source: ms(40),
                source_calls: 3,
                light: ms(5),
                saves: ms(1),
                unloaded: 0,
                autosave: ms(0),
                ..UpdateCost::default()
            },
            ticks: ms(2),
            present: ms(3),
            ..FrameCost::default()
        };
        let p = cost.phases(100.0);
        let at = |name: &str| p[PHASES.iter().position(|&n| n == name).expect("phase")];
        // Generation = loader without reads, plus the 4 ms of update no part covers.
        assert!((at("generation") - 14.0).abs() < 1e-3, "{p:?}");
        assert!((at("saved_reads") - 40.0).abs() < 1e-3);
        assert!((at("relight") - 5.0).abs() < 1e-3);
        // 100 − (60 + 2 + 3) = 35 ms outside the engine's phases.
        assert!((at("outside") - 35.0).abs() < 1e-3, "{p:?}");
        let total: f32 = p.iter().sum();
        assert!((total - 100.0).abs() < 1e-3);
        assert_eq!(PHASES[dominant(&p)], "saved_reads");
    }

    #[test]
    fn outside_never_negative() {
        let cost = FrameCost {
            acquire: ms(50),
            ..FrameCost::default()
        };
        let p = cost.phases(40.0);
        assert_eq!(p[14], 0.0);
        assert_eq!(PHASES[dominant(&p)], "acquire");
    }

    #[test]
    fn causes_count_dominant_phases() {
        let mut a = [0f32; 15];
        a[1] = 50.0;
        let mut b = [0f32; 15];
        b[14] = 80.0;
        let s = causes([(60.0, a), (40.0, a), (90.0, b)].into_iter(), 2);
        assert!(
            s.contains("spikes attributed: 3 (+2 counted, not recorded)"),
            "{s}"
        );
        assert!(
            s.contains("spike causes (longest phase): saved_reads 2 (avg 50.0 ms); outside 1 (avg 90.0 ms);"),
            "{s}"
        );
        assert_eq!(causes(std::iter::empty(), 0), "spikes attributed: 0\n");
    }

    #[test]
    fn spikes_are_recorded_with_the_cost() {
        let mut b = Bench::new(Route::Walk.scenario(1), std::env::temp_dir());
        let since = Instant::now().checked_sub(b.warmup() + Duration::from_secs(1));
        let cost = FrameCost {
            acquire: ms(30),
            ..FrameCost::default()
        };
        assert!(!b.frame(ms(16), &cost, since));
        assert!(!b.frame(ms(45), &cost, since));
        assert_eq!(b.frames.len(), 2);
        assert_eq!(b.spikes.len(), 1);
        assert_eq!(b.spikes[0].frame, 1);
        let csv = b.spikes_csv();
        let mut lines = csv.lines();
        let header = lines.next().expect("header");
        assert!(header.starts_with("frame,ms,generation_ms,"), "{header}");
        let row = lines.next().expect("row");
        assert!(row.starts_with("1,45.000,"), "{row}");
        // 45 − 30 ms acquire = 15 ms outside, so acquire dominates.
        assert!(row.contains(",acquire,"), "{row}");
        assert_eq!(header.split(',').count(), row.split(',').count());
    }

    #[test]
    fn a_run_without_its_world_is_aborted_and_says_why() {
        let dir = std::env::temp_dir().join(format!("bench-abort-{}", std::process::id()));
        let mut b = Bench::new(Route::Walk.scenario(1), dir.clone());
        assert!(b.watchdog(None, None));
        let (report, summary) = b.finish("test GPU", "Default").expect("written");
        assert!(
            std::fs::read_to_string(report)
                .expect("report")
                .contains("**RUN STOPPED EARLY:** the world closed")
        );
        for f in ["frames.csv", "spikes.csv", "chart.svg", "summary.txt"] {
            assert!(dir.join(f).exists(), "{f}");
        }
        assert!(
            summary.starts_with("RUN ABORTED: the world closed\n"),
            "{summary}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn walking_jumps_when_blocked_or_swimming() {
        assert!(walk_jump(true, false, 0.0, 0.02));
        assert!(!walk_jump(true, false, 0.2, 0.15));
        assert!(!walk_jump(false, false, 0.0, 0.0));
        assert!(walk_jump(false, true, 0.3, 0.0));
    }

    #[test]
    fn routes_use_their_profiles() {
        assert_eq!(Route::Walk.quality().settings().render_distance, 12);
        assert_eq!(Route::Fly.quality().settings().render_distance, 16);
    }

    #[test]
    fn screenshots_come_due_and_skip_their_frame() {
        let mut sc = Route::Fly.scenario(60);
        sc.screenshots = vec![0.0];
        sc.spike_screenshot_ms = 100.0;
        let mut b = Bench::new(sc, PathBuf::from("run"));
        assert_eq!(b.take_shot(), None, "not measuring yet");
        let since = Instant::now().checked_sub(b.warmup() + Duration::from_secs(1));
        let cost = FrameCost::default();
        assert!(!b.frame(ms(16), &cost, since));
        assert_eq!(b.take_shot(), Some(PathBuf::from("run/shot-0000s.png")));
        // The frame with the readback is not measured.
        assert!(!b.frame(ms(80), &cost, since));
        assert_eq!(b.frames.len(), 1);
        assert_eq!(b.skipped, 1);
        assert_eq!(b.take_shot(), None);
        assert!(!b.frame(ms(150), &cost, since));
        assert_eq!(b.take_shot(), Some(PathBuf::from("run/spike-01.png")));
        assert_eq!(b.shots.len(), 2);
        assert!(
            b.shots[1].1.starts_with("after a 150 ms frame"),
            "{:?}",
            b.shots
        );
    }

    #[test]
    fn frames_carry_the_world_counts_and_esc_keeps_the_run() {
        let dir = std::env::temp_dir().join(format!("bench-esc-{}", std::process::id()));
        let mut b = Bench::new(Route::Fly.scenario(60), dir.clone());
        let since = Instant::now().checked_sub(b.warmup() + Duration::from_secs(1));
        let cost = FrameCost::default();
        b.world_counts(WorldCounts {
            columns: 100,
            far_tiles: 7,
            far_squares: 2,
        });
        b.gpu_time(Some(4.0));
        assert!(!b.frame(ms(16), &cost, since));
        b.world_counts(WorldCounts {
            columns: 120,
            far_tiles: 5,
            far_squares: 3,
        });
        assert!(!b.frame(ms(17), &cost, since));
        b.stop();
        assert!(b.stopped, "Esc ends the run at the next check");
        b.finish("gpu", "profile")
            .expect("the run's folder is written");
        let csv = std::fs::read_to_string(dir.join("frames.csv")).expect("frames.csv");
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            lines[0],
            "frame,time_s,ms,columns,far_tiles,far_squares,gpu_ms"
        );
        assert_eq!(lines[1], "0,0.016,16.000,100,7,2,4.000");
        assert_eq!(lines[2], "1,0.033,17.000,120,5,3,", "no new GPU reading");
        let summary = std::fs::read_to_string(dir.join("summary.txt")).expect("summary.txt");
        assert!(summary.contains("stopped with Esc"), "{summary}");
        assert!(
            summary.contains("loaded columns 120 at the end (peak 120), far tiles on the GPU 5 at the end (peak 7), far squares from voxel sections 3 at the end (peak 3)"),
            "{summary}"
        );
        assert!(
            summary.contains(
                "GPU frame time p50 / p95 / longest: 4.00 / 4.00 / 4.00 ms (1 frames measured)"
            ),
            "{summary}"
        );
        let report = std::fs::read_to_string(dir.join("report.md")).expect("report.md");
        assert!(report.contains("| GPU frame time p50 / p95 / longest | 4.00 / 4.00 / 4.00 ms (1 frames measured) | |"), "{report}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
