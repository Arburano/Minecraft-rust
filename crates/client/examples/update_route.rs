//! T1-26: the bench route without a GPU. A single-player world (the bench
//! seed) is flown like `client --bench-route` (12 blocks above the ground,
//! ≈ 5.5 blocks/s, a 90° turn every 1,000 blocks) at 60 frames per second,
//! with ticks at 20 TPS and the renderer's hand-off drained every frame.
//! It prints the distribution of `Session::update` and tick times and every
//! frame whose main-thread work went over the threshold, split by the T1-26
//! counters, so the loader's and the tick's own spikes show on any machine.
//!
//! `cargo run --release -p client --example update_route -- [seconds] [radius] [threshold_ms] [fly|walk]`
//!
//! `walk` sprints on the ground like the bench's walk route (jump when
//! blocked, turn 90° when stuck) and prints a line every 30 s with whether
//! the player is playing, to look for runs that stop making progress.

use std::time::{Duration, Instant};

use client::session::{Session, SessionConfig};
use sim::physics::PlayerInput;

const SEED: u64 = 12_345;
const SIDE: f64 = 1000.0;
const WARMUP: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(50);
const FRAME: Duration = Duration::from_micros(16_667);

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn main() {
    let mut args = std::env::args().skip(1);
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(120);
    let radius: i32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(16);
    let threshold: f64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(8.0);
    let walk = args.next().as_deref() == Some("walk");
    let mut stuck = Stuck::default();
    let mut last_line = Instant::now();
    let mut not_playing = Duration::ZERO;

    let root = std::env::temp_dir().join(format!("update-route-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "Route", SEED).expect("world");
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let mut config = SessionConfig::new(mods);
    config.radius = radius;
    let threads = config.threads;
    let mut s = Session::open(&dir, config).expect("open");
    println!("radius {radius}, {threads} worker threads, {seconds} s after a {WARMUP:?} warm-up");

    let start = Instant::now();
    let mut playing: Option<Instant> = None;
    let mut fly_requested = false;
    let mut segment: Option<[f64; 2]> = None;
    let mut next_tick = Instant::now();
    let (mut updates, mut ticks) = (Vec::new(), Vec::new());
    let mut over = 0;
    let mut frame = 0u32;
    loop {
        let f0 = Instant::now();
        s.update().expect("update");
        let update = f0.elapsed();
        s.render_updates(|_| {}, |_, _| {}, |_, _| {});
        if playing.is_none() && s.is_playing() {
            playing = Some(Instant::now());
        }
        let Some(since) = playing else {
            assert!(start.elapsed() < Duration::from_secs(120), "never played");
            std::thread::sleep(FRAME.saturating_sub(f0.elapsed()));
            continue;
        };
        let mut tick_time = Duration::ZERO;
        while Instant::now() >= next_tick {
            let input = if walk {
                walk_input(&mut s, since, &mut stuck)
            } else {
                route_input(&mut s, since, &mut fly_requested, &mut segment)
            };
            let t = Instant::now();
            s.fixed_tick(&input);
            tick_time += t.elapsed();
            next_tick += TICK;
        }
        if !s.is_playing() {
            not_playing += FRAME;
        }
        if walk && last_line.elapsed() >= Duration::from_secs(30) {
            last_line = Instant::now();
            let p = s.player().pos;
            println!(
                "{:>4} s: playing {}, terrain loading {}, at {:.0} {:.0} {:.0}, not playing so far ≈ {:.1} s",
                since.elapsed().as_secs(),
                s.is_playing(),
                s.terrain_loading(),
                p.x,
                p.y,
                p.z,
                not_playing.as_secs_f64()
            );
        }
        let measuring = since.elapsed() >= WARMUP;
        if measuring {
            frame += 1;
            updates.push(ms(update));
            ticks.push(ms(tick_time));
            let total = ms(update + tick_time);
            if total > threshold {
                over += 1;
                let u = s.last_update_cost();
                let l = &u.loader_detail;
                let t = s.last_tick_cost();
                println!(
                    "frame {frame}: {total:.1} ms = update {:.1} (receive {:.1}, loader {:.1}: unload {:.1} [{} columns, {} meshes], apply {:.1} [{}], scan {:.1} [{}], submit {:.1} [{} light, {} mesh, {} sourced, longest {:.1}]; relight {:.1}, saves {:.1}) + ticks {:.1} (last: physics {:.2}, send {:.2})",
                    ms(update),
                    ms(u.source),
                    ms(u.loader.saturating_sub(u.source)),
                    ms(l.unload),
                    l.unloaded,
                    l.meshes_dropped,
                    ms(l.apply),
                    l.applied,
                    ms(l.scan),
                    l.candidates,
                    ms(l.submit),
                    l.light_jobs,
                    l.mesh_jobs,
                    l.sourced,
                    ms(l.longest_submit),
                    ms(u.light),
                    ms(u.saves),
                    ms(tick_time),
                    ms(t.physics),
                    ms(t.send),
                );
            }
            if since.elapsed() >= WARMUP + Duration::from_secs(seconds) {
                break;
            }
        }
        std::thread::sleep(FRAME.saturating_sub(f0.elapsed()));
    }
    let pos = s.player().pos;
    s.close().expect("close");
    let _ = std::fs::remove_dir_all(&root);
    for (name, v) in [("update", &mut updates), ("ticks", &mut ticks)] {
        v.sort_by(f64::total_cmp);
        let at = |q: f64| v[((v.len() - 1) as f64 * q) as usize];
        println!(
            "{name}: p50 {:.2} ms, p99 {:.2} ms, p99.9 {:.2} ms, max {:.2} ms over {} frames",
            at(0.5),
            at(0.99),
            at(0.999),
            v.last().copied().unwrap_or(0.0),
            v.len()
        );
    }
    println!(
        "frames over {threshold} ms: {over}; ended at x {:.0}, z {:.0}",
        pos.x, pos.z
    );
}

/// The bench's fly route: take off, then fly forward 12 blocks above the
/// ground and turn 90° every [`SIDE`] blocks.
fn route_input(
    s: &mut Session,
    since: Instant,
    fly_requested: &mut bool,
    segment: &mut Option<[f64; 2]>,
) -> PlayerInput {
    if !s.is_flying() {
        let toggle = *fly_requested;
        *fly_requested = true;
        return PlayerInput {
            jump: !toggle,
            toggle_fly: toggle,
            ..PlayerInput::default()
        };
    }
    s.set_fly_speed(0.5);
    if since.elapsed() < Duration::from_secs(5) {
        return PlayerInput::default();
    }
    let p = s.player().pos;
    let here = [p.x, p.z];
    let from = *segment.get_or_insert(here);
    if (here[0] - from[0]).hypot(here[1] - from[1]) >= SIDE {
        s.look(std::f64::consts::FRAC_PI_2, 0.0);
        *segment = Some(here);
    }
    let ground = f64::from(
        s.map()
            .height(p.x.floor() as i32, p.z.floor() as i32)
            .unwrap_or(64),
    );
    let target = ground.max(62.0) + 12.0;
    PlayerInput {
        forward: 1.0,
        jump: p.y < target,
        descend: p.y > target + 4.0,
        ..PlayerInput::default()
    }
}

#[derive(Default)]
struct Stuck {
    ticks: u32,
    from: Option<[f64; 2]>,
}

/// The bench's walk route: sprint forward, jump when blocked or in water,
/// turn 90° after 3 s with less than 2 blocks of progress.
fn walk_input(s: &mut Session, since: Instant, stuck: &mut Stuck) -> PlayerInput {
    if since.elapsed() < Duration::from_secs(5) {
        return PlayerInput::default();
    }
    let body = *s.player();
    let p = [body.pos.x, body.pos.z];
    let from = *stuck.from.get_or_insert(p);
    stuck.ticks += 1;
    if stuck.ticks >= 60 {
        if (p[0] - from[0]).hypot(p[1] - from[1]) < 2.0 {
            s.look(std::f64::consts::FRAC_PI_2, 0.0);
        }
        stuck.ticks = 0;
        stuck.from = Some(p);
    }
    let blocked = body.on_ground && body.vel.x.hypot(body.vel.z) < 0.1;
    PlayerInput {
        forward: 1.0,
        sprint: true,
        jump: body.in_fluid || blocked,
        ..PlayerInput::default()
    }
}
