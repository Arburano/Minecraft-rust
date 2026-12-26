//! T3-03: tick time with and without mods on a warm world.
//!
//! `cargo run -p server --release --example mod_tick -- [component.wasm ...]`
//! Each component becomes a server mod of the classic build. 64 players stand
//! in 8 regions; the world is warmed up, then 2,000 ticks are timed, without
//! the mods and with them, three times each, alternating.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec3;
use server::game::{World, WorldSetup};
use server::mods::ModRuntime;
use server::storage::Storage;
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::unbounded_channel;
use world::storage::WorldStore;
use world::{ModSet, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

const PLAYERS: usize = 64;
const REGIONS: usize = 8;
const TICKS: usize = 2000;

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        let target = to.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn build(root: &Path, components: &[PathBuf]) -> Result<ModSet, Box<dyn std::error::Error>> {
    copy_dir(&world::modset::source_tree().0, root)?;
    let mut ids: Vec<String> = ["core", "movement", "overworld"].map(String::from).to_vec();
    for (i, component) in components.iter().enumerate() {
        let id = format!("bench{i}");
        let dir = root.join(&id);
        std::fs::create_dir_all(dir.join("build"))?;
        std::fs::write(
            dir.join("mod.toml"),
            format!(
                "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\napi = \"^0.1\"\n\n\
                 [wasm]\nserver = \"build/server.wasm\"\n"
            ),
        )?;
        std::fs::copy(component, dir.join("build/server.wasm"))?;
        ids.push(id);
    }
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    Ok(ModSet::resolve("bench", &ids, root)?)
}

fn run(dir: &Path, mods: &ModSet, with_mods: bool) -> Result<(), Box<dyn std::error::Error>> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    let registry = Arc::new(mods.registry_builder()?.build()?);
    let source = mods.read("worldgen/overworld.toml")?;
    let context = Arc::new(GenContext::new(
        7,
        WorldgenConfig::from_toml(&source, &registry)?,
        WorldBounds::default(),
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml")?)?;
    let store = WorldStore::open(dir, &registry, WorldBounds::default())?;
    let storage = Storage::start(store, Arc::clone(&registry), 0)?;
    let region_threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    let mut world = World::new(
        WorldSetup {
            registry,
            context,
            physics,
            dir: dir.to_path_buf(),
            view_distance: 6,
            sim_distance: 4,
            threads: 2,
            region_threads,
            entity_limits: Default::default(),
            subsystems: Default::default(),
            dimension: (0, world::dimension::OVERWORLD.to_owned()),
        },
        storage,
    )?;
    if with_mods && let Some(runtime) = ModRuntime::load(mods, region_threads, None)? {
        world.set_mods(Arc::new(runtime));
    }
    let (_tx, inbox) = crossbeam_channel::unbounded();
    let mut outs = Vec::new();
    for i in 0..PLAYERS {
        let (out, receiver) = unbounded_channel();
        let x = (i % REGIONS) as f64 * 800.0 + 8.5 + (i / REGIONS) as f64;
        world.insert_player_for_test(&format!("p{i}"), DVec3::new(x, 220.0, 8.5), out);
        outs.push(receiver);
    }
    let mut tick = |world: &mut World| {
        let start = Instant::now();
        world.tick(&inbox);
        let time = start.elapsed();
        for receiver in &mut outs {
            while receiver.try_recv().is_ok() {}
        }
        time
    };
    for _ in 0..600 {
        tick(&mut world);
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut times: Vec<Duration> = (0..TICKS).map(|_| tick(&mut world)).collect();
    times.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "{}: regions {}, mean {:.3} ms, p50 {:.3}, p99 {:.3}, max {:.3}",
        if with_mods { "with mods" } else { "no mods  " },
        world.regions().len(),
        ms(times.iter().sum::<Duration>() / TICKS as u32),
        ms(times[TICKS / 2]),
        ms(times[TICKS * 99 / 100]),
        ms(times[TICKS - 1]),
    );
    if with_mods {
        for line in world.mod_profile().iter().take(4) {
            println!("  {line}");
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let components: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let temp = std::env::temp_dir().join(format!("mod-tick-{}", std::process::id()));
    let mods = build(&temp.join("mods"), &components)?;
    for _ in 0..3 {
        run(&temp.join("world"), &mods, false)?;
        run(&temp.join("world"), &mods, true)?;
    }
    std::fs::remove_dir_all(temp)?;
    Ok(())
}
