//! T1-31 diagnostics: how fast a single-player world fills its render
//! distance through the embedded server (generation → stream → light →
//! mesh), without a GPU. Prints, every second, the columns received and the
//! columns ready (lit, meshable) within the radius, then the time until all
//! of them are ready.
//!
//! Then, with a fly speed multiplier given, flies straight on for 20 s
//! (sprinting, 12 blocks above the ground) and prints how many columns of
//! the radius are not ready, at worst and at the end.
//!
//! `cargo run --release -p client --example load_rate -- [radius] [threads] [build] [fly speed]`
//! (`FPS=n` sets the simulated frame rate, default 60: the loader works a
//! budget per frame, so loading follows the frame rate. `UPLOAD_MIB=x` sets
//! the GPU upload budget per frame (T1-50; 0 or unset = unlimited); the
//! bytes handed to the GPU per frame and the `render_updates` time are
//! printed at the end.)

use std::time::{Duration, Instant};

use client::session::{Session, SessionConfig};
use sim::physics::PlayerInput;
use world::ColumnPos;

fn main() {
    let mut args = std::env::args().skip(1);
    let radius: i32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(16);
    let threads: Option<usize> = args.next().and_then(|s| s.parse().ok());
    let build = args.next().unwrap_or_else(|| "classic_plus".into());
    let fly: Option<f64> = args.next().and_then(|s| s.parse().ok());
    let root = std::env::temp_dir().join(format!("load-rate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "Rate", 2026).expect("world");
    let mods = world::modset::source_build(&build).expect("build");
    let mut config = SessionConfig::new(mods);
    config.radius = radius;
    if let Some(t) = threads {
        config.threads = t;
    }
    let threads = config.threads;
    let start = Instant::now();
    let mut s = Session::open(&dir, config).expect("open");
    let mut up = Uploads::new(&mut s);
    let want = ((2 * radius + 1) * (2 * radius + 1)) as usize;
    println!("{build}, radius {radius} ({want} columns), {threads} worker threads per pool");
    let mut next = Instant::now() + Duration::from_secs(1);
    let mut done = None;
    // Main-thread time spent handing jobs to the workers (T1-34).
    let (mut submit_total, mut submit_max, mut ticks) = (Duration::ZERO, Duration::ZERO, 0u32);
    // Per kind: source, generate, light, mesh (T1-37).
    let mut by_kind = [Duration::ZERO; 4];
    let mut update_max = Duration::ZERO;
    while start.elapsed() < Duration::from_secs(120) {
        let f = Instant::now();
        s.update().expect("update");
        update_max = update_max.max(f.elapsed());
        let c = s.loader().last_cost();
        for (m, d) in by_kind.iter_mut().zip(c.longest_by_kind) {
            *m = (*m).max(d);
        }
        submit_total += c.submit;
        submit_max = submit_max.max(c.longest_submit);
        ticks += 1;
        up.frame(&mut s);
        let p = s.player().pos;
        let center = ColumnPos {
            x: (p.x / 16.0).floor() as i32,
            z: (p.z / 16.0).floor() as i32,
        };
        if Instant::now() >= next {
            next += Duration::from_secs(1);
            let mut ready = 0;
            let mut here = 0;
            for dz in -radius..=radius {
                for dx in -radius..=radius {
                    let c = ColumnPos {
                        x: center.x + dx,
                        z: center.z + dz,
                    };
                    here += usize::from(s.map().column(c).is_some());
                    ready += usize::from(s.loader().is_ready(s.map(), c));
                }
            }
            println!(
                "{:>3} s: received {here:>5}/{want}, ready {ready:>5}/{want}, meshes {}",
                start.elapsed().as_secs(),
                s.loader().meshes().len()
            );
            if ready == want && done.is_none() {
                done = Some(start.elapsed());
                break;
            }
        }
        std::thread::sleep(frame_time().saturating_sub(f.elapsed()));
    }
    if let (Some(_), Some(speed)) = (done, fly) {
        fly_phase(&mut s, &mut up, radius, speed);
    }
    match done {
        Some(t) => println!(
            "all {want} ready after {:.1} s ({:.0} columns/s)",
            t.as_secs_f64(),
            want as f64 / t.as_secs_f64()
        ),
        None => println!("not all ready after 120 s"),
    }
    println!(
        "job submission on the main thread: {:.1} ms in all over {ticks} updates, longest single job {:.3} ms",
        submit_total.as_secs_f64() * 1e3,
        submit_max.as_secs_f64() * 1e3
    );
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "longest single job by kind: source {:.3} ms, generate {:.3} ms, light {:.3} ms, mesh {:.3} ms; longest update {:.1} ms",
        ms(by_kind[0]),
        ms(by_kind[1]),
        ms(by_kind[2]),
        ms(by_kind[3]),
        ms(update_max)
    );
    up.report(&s);
    let _ = s.close();
    let _ = std::fs::remove_dir_all(root);
}

/// GPU upload per frame (T1-50): bytes the renderer would write (8 per
/// quad, 4096 per non-uniform light section) and `render_updates` time.
struct Uploads {
    bytes: Vec<usize>,
    times: Vec<Duration>,
}

impl Uploads {
    fn new(s: &mut Session) -> Self {
        let mib: f64 = std::env::var("UPLOAD_MIB")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        let budget = (mib > 0.0).then(|| (mib * f64::from(1u32 << 20)) as usize);
        s.set_upload_budget(budget);
        println!("upload budget per frame: {budget:?} bytes");
        Self {
            bytes: Vec::new(),
            times: Vec::new(),
        }
    }

    fn frame(&mut self, s: &mut Session) {
        let bytes = std::cell::Cell::new(0);
        let t = Instant::now();
        s.render_updates(
            |_| {},
            |_, b| bytes.set(bytes.get() + b.len() * client::edit::QUAD_BYTES),
            |_, l| {
                if !matches!(
                    (&l.block, &l.sky),
                    (light::Nibbles::Single(_), light::Nibbles::Single(_))
                ) {
                    bytes.set(bytes.get() + 4096);
                }
            },
        );
        self.times.push(t.elapsed());
        self.bytes.push(bytes.get());
    }

    fn report(&self, s: &Session) {
        let mut b = self.bytes.clone();
        b.sort_unstable();
        let mut t = self.times.clone();
        t.sort_unstable();
        let at = |q: f64| ((b.len() as f64 - 1.0) * q).round() as usize;
        let mib = |x: usize| x as f64 / f64::from(1u32 << 20);
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let busy = b.iter().filter(|&&x| x > 0).count();
        println!(
            "GPU upload per frame over {} frames ({busy} with uploads): p50 {:.2} MiB, p99 {:.2} MiB, max {:.2} MiB; render_updates p99 {:.2} ms, max {:.2} ms; still pending (batches, light) {:?}",
            b.len(),
            mib(b[at(0.5)]),
            mib(b[at(0.99)]),
            mib(b[b.len() - 1]),
            ms(t[at(0.99)]),
            ms(t[t.len() - 1]),
            s.pending_uploads(),
        );
    }
}

/// Not-ready columns within `r` of the player.
fn not_ready(s: &Session, r: i32) -> usize {
    let p = s.player().pos;
    let center = ColumnPos {
        x: (p.x / 16.0).floor() as i32,
        z: (p.z / 16.0).floor() as i32,
    };
    let mut n = 0;
    for dz in -r..=r {
        for dx in -r..=r {
            let c = ColumnPos {
                x: center.x + dx,
                z: center.z + dz,
            };
            n += usize::from(!s.loader().is_ready(s.map(), c));
        }
    }
    n
}

/// Flies straight on for 20 s at `speed` (fly speed multiplier, sprinting).
fn fly_phase(s: &mut Session, up: &mut Uploads, radius: i32, speed: f64) {
    let tick = Duration::from_millis(50);
    let start = Instant::now();
    let mut next_tick = Instant::now();
    let mut toggled = false;
    // Take off: jump, then double-tap.
    while !s.is_flying() && start.elapsed() < Duration::from_secs(5) {
        let input = PlayerInput {
            jump: !toggled,
            toggle_fly: toggled,
            ..PlayerInput::default()
        };
        toggled = true;
        s.update().expect("update");
        s.fixed_tick(&input);
        up.frame(s);
        std::thread::sleep(tick);
    }
    s.set_fly_speed(speed);
    let from = s.player().pos;
    let fly = Instant::now();
    let (mut worst_all, mut worst_half, mut worst_near) = (0, 0, 0);
    let mut next = Instant::now() + Duration::from_secs(2);
    while fly.elapsed() < Duration::from_secs(20) {
        let f = Instant::now();
        s.update().expect("update");
        while Instant::now() >= next_tick {
            next_tick += tick;
            let p = s.player().pos;
            let ground = f64::from(
                s.map()
                    .height(p.x.floor() as i32, p.z.floor() as i32)
                    .unwrap_or(64),
            );
            let target = ground.max(62.0) + 12.0;
            s.fixed_tick(&PlayerInput {
                forward: 1.0,
                sprint: true,
                jump: p.y < target,
                descend: p.y > target + 4.0,
                ..PlayerInput::default()
            });
        }
        up.frame(s);
        // Skip the first two seconds (speeding up).
        if fly.elapsed() > Duration::from_secs(2) {
            worst_all = worst_all.max(not_ready(s, radius));
            worst_half = worst_half.max(not_ready(s, radius / 2));
            worst_near = worst_near.max(not_ready(s, 2));
        }
        if Instant::now() >= next {
            next += Duration::from_secs(2);
            println!(
                "  flying {:>2} s: not ready {}/{} in the radius, {} within half of it",
                fly.elapsed().as_secs(),
                not_ready(s, radius),
                (2 * radius + 1).pow(2),
                not_ready(s, radius / 2),
            );
        }
        std::thread::sleep(frame_time().saturating_sub(f.elapsed()));
    }
    let to = s.player().pos;
    let dist = (to.x - from.x).hypot(to.z - from.z);
    println!(
        "flew {dist:.0} blocks in 20 s ({:.1} blocks/s, fly speed x{speed}, sprinting): worst not ready {worst_all} in the radius, {worst_half} within {}, {worst_near} within 2",
        dist / 20.0,
        radius / 2
    );
}

/// The simulated frame: `FPS` (default 60).
fn frame_time() -> Duration {
    let fps: f64 = std::env::var("FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60.0);
    Duration::from_secs_f64(1.0 / fps.max(1.0))
}
