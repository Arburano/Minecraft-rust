//! T1-60: main-thread time of the far view while it meshes a full set of
//! tiles, inline (the T1-28 path, no job pool) versus on background workers.
//!
//! `cargo run --release -p client --example far_mesh_main_thread [chunks] [threads]`
//!
//! Every needed tile of a far view of `chunks` (default 256) is answered at
//! once with hilly samples, then `FarView::update` is called like a frame
//! until all tiles are shown. Prints frames, total and per-frame main-thread
//! time (p50, p99, max) for both paths.

use std::time::{Duration, Instant};

use client::far::{FarView, LodChange};
use engine_core::jobs::JobPool;
use lod::LodTile;

fn hills(x: i32, z: i32) -> (i16, u16) {
    let h = 64.0 + 24.0 * ((x as f64) / 97.0).sin() * ((z as f64) / 131.0).cos();
    (h as i16, 1 + ((x ^ z) & 3) as u16)
}

fn run(chunks: u32, pool: Option<&JobPool>) -> (usize, Vec<Duration>, Duration) {
    let mut far = FarView::new(8);
    far.set_distance(chunks);
    let mut asked = Vec::new();
    let mut frames = Vec::new();
    let mut shown = 0usize;
    let start = Instant::now();
    loop {
        asked.clear();
        let t = Instant::now();
        far.update([0.0, 0.0], None, pool, |k| asked.extend_from_slice(k));
        far.take_changes(|c| {
            if let LodChange::Mesh(..) = c {
                shown += 1;
            }
        });
        frames.push(t.elapsed());
        // The server answers between frames (not counted).
        for k in &asked {
            far.receive(LodTile::sample(*k, hills));
        }
        let (s, needed, _) = far.counts();
        if needed > 0 && s == needed {
            return (needed, frames, start.elapsed());
        }
        assert!(start.elapsed() < Duration::from_secs(120), "timed out");
        // A 60 FPS frame: the workers get the rest of it.
        std::thread::sleep(Duration::from_micros(16_667).saturating_sub(t.elapsed()));
    }
}

fn report(name: &str, (tiles, mut frames, wall): (usize, Vec<Duration>, Duration)) {
    let total: Duration = frames.iter().sum();
    frames.sort();
    let at = |q: f64| frames[((frames.len() - 1) as f64 * q) as usize];
    println!(
        "{name:8} tiles {tiles:4}  frames {:4}  all shown after {:7.1} ms  main thread: total {:7.1} ms, p50 {:6.3} ms, p99 {:6.3} ms, max {:6.3} ms",
        frames.len(),
        wall.as_secs_f64() * 1e3,
        total.as_secs_f64() * 1e3,
        at(0.5).as_secs_f64() * 1e3,
        at(0.99).as_secs_f64() * 1e3,
        frames.last().map_or(0.0, |d| d.as_secs_f64() * 1e3),
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let chunks: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(256);
    let threads: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(3);
    println!("far view {chunks} chunks, {threads} worker threads");
    report("inline", run(chunks, None));
    let pool = JobPool::with_low_priority_workers(threads).expect("pool");
    report("workers", run(chunks, Some(&pool)));
}
