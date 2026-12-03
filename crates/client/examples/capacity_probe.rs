//! How many quads and non-uniform light sections a world needs at a render
//! distance (sizes the GPU buffers of the quality profiles):
//! `capacity_probe [radius] [build] [seconds]`. Loads a fresh single-player
//! world without a GPU, standing still, and counts what the renderer would
//! hold once loading settles.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use client::session::{Session, SessionConfig};
use light::Nibbles;
use sim::physics::PlayerInput;

fn main() {
    let mut args = std::env::args().skip(1);
    let radius: i32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(16);
    let build = args.next().unwrap_or_else(|| "classic_plus".into());
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(90);
    let root = std::env::temp_dir().join(format!("capacity-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = client::worlds::create(&root, "Probe", 12_345).expect("world");
    let mut config = SessionConfig::new(world::modset::source_build(&build).expect("build"));
    config.radius = radius;
    config.threads = 4;
    let mut s = Session::open(&dir, config).expect("open");
    let mut quads: HashMap<glam::IVec3, usize> = HashMap::new();
    let mut lit: HashMap<world::coords::SectionPos, bool> = HashMap::new();
    let start = Instant::now();
    let mut last_change = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds) {
        s.update().expect("update");
        let mut changed = false;
        let mut removed = Vec::new();
        s.render_updates(
            |sp| removed.push(sp),
            |pos, b| {
                changed = true;
                let n: usize = b.quads.iter().map(Vec::len).sum();
                if n == 0 {
                    quads.remove(&pos);
                } else {
                    quads.insert(pos, n);
                }
            },
            |sp, l| {
                let uniform =
                    matches!((&l.block, &l.sky), (Nibbles::Single(_), Nibbles::Single(_)));
                lit.insert(sp, !uniform);
            },
        );
        for sp in removed {
            lit.remove(&sp);
        }
        s.fixed_tick(&PlayerInput::default());
        if changed {
            last_change = Instant::now();
        } else if last_change.elapsed() > Duration::from_secs(8) && s.is_playing() {
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    let total: usize = quads.values().sum();
    let bricks = lit.values().filter(|&&b| b).count();
    println!(
        "{build} radius {radius}: {} batches, {total} quads ({:.0} MiB at 8 B), {} lit sections, {bricks} non-uniform (atlas bricks) after {:?}",
        quads.len(),
        total as f64 * 8.0 / 1048576.0,
        lit.len(),
        start.elapsed()
    );
    let _ = s.close();
    let _ = std::fs::remove_dir_all(&root);
}
