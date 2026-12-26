//! The host a server loads mods with (T3-02): manifests, permissions, budgets,
//! disabling, instances per worker and the compile cache.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_core::Tick;
use modhost::{
    BlockPos, Error, Event, Hook, HookOutcome, HostConfig, LoadedMods, ModHost, ModSpec, Region,
    WorkerMods,
};
use world::{BlockStateId, ModSet};

// Systems of the hello mod.
const SET_BLOCKS: u32 = 1;
const LOOP: u32 = 2;
const TRAP: u32 = 3;
const SET_ALTERNATE: u32 = 5;
const HOG_MEMORY: u32 = 6;

fn temp(name: &str) -> anyhow::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("modhost-{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// A mod folder whose server code is `component`.
fn write_mod(root: &Path, id: &str, tables: &str, component: &Path) -> anyhow::Result<()> {
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("build"))?;
    std::fs::write(
        dir.join("mod.toml"),
        format!(
            "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\napi = \"^0.1\"\n\
             [wasm]\nserver = \"build/server.wasm\"\n{tables}\n"
        ),
    )?;
    std::fs::copy(component, dir.join("build/server.wasm"))?;
    Ok(())
}

/// A build of hello mods, one per `(id, manifest tables)`, in id order.
fn specs(name: &str, mods: &[(&str, &str)]) -> anyhow::Result<Vec<ModSpec>> {
    let root = temp(name)?;
    for (id, tables) in mods {
        write_mod(&root, id, tables, support::hello_component()?)?;
    }
    let ids: Vec<&str> = mods.iter().map(|(id, _)| *id).collect();
    Ok(ModSpec::server_mods(&ModSet::resolve(name, &ids, &root)?))
}

/// Generous limits, so that only the intended mod runs out of time.
fn config() -> HostConfig {
    HostConfig {
        tick_limit: Duration::from_secs(5),
        init_limit: Duration::from_secs(5),
        ..HostConfig::default()
    }
}

const GENEROUS: &str = "[budget]\ntick_ms = 500.0";

fn load(name: &str, config: HostConfig, mods: &[(&str, &str)]) -> anyhow::Result<LoadedMods> {
    Ok(ModHost::with_config(config)?.load_mods(&specs(name, mods)?)?)
}

fn region() -> Region {
    Region::new(
        BlockPos { x: 0, y: 0, z: 0 },
        [
            ("hello:example".into(), BlockStateId(1)),
            ("hello:alternate".into(), BlockStateId(2)),
        ],
    )
}

fn ran(outcome: HookOutcome) {
    assert!(matches!(outcome, HookOutcome::Ran { .. }), "{outcome:?}");
}

/// The error and the disable message of a failed hook.
fn failed(outcome: HookOutcome) -> (Error, Option<String>) {
    match outcome {
        HookOutcome::Failed { error, disabled } => (error, disabled),
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn failing_mods_are_disabled_and_the_others_keep_working() -> anyhow::Result<()> {
    let loaded = load(
        "failing",
        config(),
        &[
            ("good", GENEROUS),
            ("hog", GENEROUS),
            ("looper", "[budget]\ntick_ms = 2.5"),
            ("trapper", GENEROUS),
        ],
    )?;
    let mut worker = loaded.worker();
    assert!(worker.instantiate_all().is_empty());
    let mut region = region();
    let bad = [(1, HOG_MEMORY), (2, LOOP), (3, TRAP)];
    for tick in 0..5u64 {
        worker.begin_region_tick(Tick(tick));
        for (index, system) in bad {
            let outcome = worker.call(index, &mut region, Hook::System(system));
            if tick >= 3 {
                assert!(matches!(outcome, HookOutcome::Disabled), "{outcome:?}");
                continue;
            }
            let (error, disabled) = failed(outcome);
            match index {
                1 => assert!(matches!(error, Error::MemoryLimit { memory_mb: 32, .. })),
                2 => assert!(matches!(error, Error::Deadline { .. }), "{error}"),
                _ => assert!(matches!(error, Error::Runtime(_)), "{error}"),
            }
            assert_eq!(disabled.is_some(), tick == 2, "tick {tick}");
            if let Some(message) = disabled {
                let id = loaded.id(index).expect("loaded");
                assert!(
                    message.starts_with(&format!("mod {id} disabled after 3 failures")),
                    "{message}"
                );
            }
        }
        // Nothing the failed hooks staged (state 1) was applied.
        assert_eq!(
            region.section().non_air(),
            if tick == 0 { 0 } else { 4_000 }
        );
        ran(worker.call(0, &mut region, Hook::System(SET_ALTERNATE)));
        for index in 0..4_000 {
            assert_eq!(region.section().get(index), BlockStateId(2));
        }
    }
    assert!(!loaded.is_disabled(0));
    for (index, _) in bad {
        assert!(loaded.is_disabled(index));
        assert_eq!(loaded.failures(index), 3);
    }
    Ok(())
}

#[test]
fn memory_budget_is_the_manifests() -> anyhow::Result<()> {
    let loaded = load(
        "memory",
        config(),
        &[("roomy", "[budget]\ntick_ms = 500.0\nmemory_mb = 64")],
    )?;
    let mut worker = loaded.worker();
    let mut region = region();
    ran(worker.call(0, &mut region, Hook::System(HOG_MEMORY)));
    assert_eq!(region.section().non_air(), 4_000);
    Ok(())
}

#[test]
fn failures_far_apart_do_not_disable() -> anyhow::Result<()> {
    let loaded = load(
        "window",
        HostConfig {
            failure_window: 10,
            ..config()
        },
        &[("rare", GENEROUS)],
    )?;
    let mut worker = loaded.worker();
    let mut region = region();
    for tick in 0..6u64 {
        worker.begin_region_tick(Tick(tick * 5));
        let (_, disabled) = failed(worker.call(0, &mut region, Hook::System(TRAP)));
        assert_eq!(disabled, None);
    }
    Ok(())
}

#[test]
fn workers_have_their_own_instances_and_share_the_disabling() -> anyhow::Result<()> {
    let loaded = load("workers", config(), &[("a", GENEROUS), ("b", GENEROUS)])?;
    let run = |worker: &mut WorkerMods, index, system| {
        let mut region = region();
        worker.begin_region_tick(Tick(1));
        worker.call(index, &mut region, Hook::System(system))
    };
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                let mut worker = loaded.worker();
                ran(run(&mut worker, 1, SET_BLOCKS));
                failed(run(&mut worker, 0, TRAP));
            });
        }
    });
    assert!(loaded.is_disabled(0));
    let mut worker = loaded.worker();
    assert!(matches!(
        run(&mut worker, 0, SET_BLOCKS),
        HookOutcome::Disabled
    ));
    ran(run(&mut worker, 1, SET_BLOCKS));
    assert!(matches!(
        run(&mut worker, 2, SET_BLOCKS),
        HookOutcome::NoSuchMod
    ));
    Ok(())
}

#[test]
fn state_is_per_mod_and_outlives_instances_and_regions() -> anyhow::Result<()> {
    let loaded = load("state", config(), &[("a", GENEROUS), ("b", GENEROUS)])?;
    let mut worker = loaded.worker();
    let (mut first, mut second) = (region(), region());
    let message = Event::Message(("hello:message".into(), vec![1, 2, 3, 4]));
    let one = [message.clone()];
    let two = [message.clone(), message];
    ran(worker.call(0, &mut first, Hook::Events(&one)));
    ran(worker.call(1, &mut first, Hook::Events(&two)));
    // The same instances serve another region.
    ran(worker.call(0, &mut second, Hook::Events(&two)));
    failed(worker.call(0, &mut first, Hook::System(TRAP)));
    ran(worker.call(0, &mut first, Hook::System(SET_BLOCKS)));
    let value = |region: &Region, index: usize| {
        region
            .data()
            .get(["a", "b"][index], "hello:events", 0)
            .map(<[u8]>::to_vec)
    };
    assert_eq!(value(&first, 0), Some(17u64.to_le_bytes().to_vec()));
    assert_eq!(value(&first, 1), Some(34u64.to_le_bytes().to_vec()));
    assert_eq!(value(&second, 0), Some(34u64.to_le_bytes().to_vec()));
    assert_eq!(value(&second, 1), None);
    Ok(())
}

#[test]
fn going_over_the_soft_budget_warns_once_per_region_tick() -> anyhow::Result<()> {
    let loaded = load("soft", config(), &[("slow", "[budget]\ntick_ms = 20.0")])?;
    let mut worker = loaded.worker();
    let mut region = region();
    for tick in 0..2 {
        worker.begin_region_tick(Tick(tick));
        let mut warnings = 0;
        let mut spent = Duration::ZERO;
        let mut after = 0;
        while after < 3 {
            match worker.call(0, &mut region, Hook::System(SET_BLOCKS)) {
                HookOutcome::Ran {
                    elapsed,
                    over_budget,
                } => {
                    spent += elapsed;
                    warnings += usize::from(over_budget.is_some());
                }
                other => panic!("{other:?}"),
            }
            after += usize::from(spent > Duration::from_millis(20));
        }
        assert_eq!(warnings, 1);
    }
    assert_eq!(loaded.soft_overruns(0), 2);
    assert!(!loaded.is_disabled(0));
    Ok(())
}

/// A component that only imports `interface`.
fn importing(dir: &Path, interface: &str) -> anyhow::Result<PathBuf> {
    let path = dir.join("import.wat");
    std::fs::write(
        &path,
        format!("(component (import \"{interface}\" (instance)))"),
    )?;
    Ok(path)
}

fn link_error(name: &str, interface: &str, tables: &str) -> anyhow::Result<String> {
    let root = temp(name)?;
    let component = importing(&root, interface)?;
    let mods = root.join("mods");
    write_mod(&mods, "sneaky", tables, &component)?;
    // The copy keeps the `.wasm` name; wasmtime accepts the text form.
    let set = ModSet::resolve(name, &["sneaky"], &mods)?;
    let host = ModHost::new()?;
    match host.load_mods(&ModSpec::server_mods(&set)) {
        Ok(_) => anyhow::bail!("{interface} linked"),
        Err(error) => Ok(error.to_string()),
    }
}

#[test]
fn a_missing_permission_fails_at_link_time() -> anyhow::Result<()> {
    for (name, interface, tables, expected) in [
        (
            "fs",
            "wasi:filesystem/types@0.2.0",
            "",
            "needs [permissions] filesystem = \"mod_data\"",
        ),
        (
            "net",
            "wasi:sockets/tcp@0.2.0",
            "[permissions]\nfilesystem = \"mod_data\"",
            "needs [permissions] network = true",
        ),
        (
            "granted",
            "wasi:sockets/tcp@0.2.0",
            "[permissions]\nnetwork = true",
            "this host does not provide the interface yet",
        ),
        (
            "grids",
            "engine:api/grids@0.1.1",
            "",
            "needs capability moving_grids",
        ),
        (
            "clock",
            "wasi:clocks/wall-clock@0.2.0",
            "",
            "no permission grants it",
        ),
    ] {
        let error = link_error(name, interface, tables)?;
        assert!(
            error.starts_with("mod sneaky: cannot link:") && error.contains(expected),
            "{name}: {error}"
        );
    }
    Ok(())
}

#[test]
fn limits_of_the_server_are_checked_at_load() -> anyhow::Result<()> {
    let greedy = specs("greedy", &[("greedy", "[budget]\nmemory_mb = 512")])?;
    let error = ModHost::new()?
        .load_mods(&greedy)
        .err()
        .expect("over the server limit");
    assert_eq!(
        error.to_string(),
        "mod greedy: asks for 512 MiB of memory, the server limit is 256 MiB"
    );
    let two = specs("many", &[("a", ""), ("b", "")])?;
    let host = ModHost::with_config(HostConfig {
        max_mods: 1,
        ..HostConfig::default()
    })?;
    assert!(matches!(
        host.load_mods(&two),
        Err(Error::TooManyMods { count: 2, limit: 1 })
    ));
    let mut missing = two;
    missing[0].component.set_file_name("absent.wasm");
    assert!(matches!(
        ModHost::new()?.load_mods(&missing),
        Err(Error::Load { .. })
    ));
    Ok(())
}

#[test]
fn compiled_components_are_cached_on_disk_by_content() -> anyhow::Result<()> {
    let dir = temp("cache")?;
    let cached = || {
        ModHost::with_config(HostConfig {
            cache_dir: Some(dir.join("compiled")),
            ..config()
        })
    };
    let spec = specs("cache-mods", &[("a", GENEROUS)])?;

    let first = cached()?;
    first.load_mods(&spec)?;
    assert_eq!(first.cache_stats(), Some((0, 1)));

    // As after a server restart.
    let second = cached()?;
    let loaded = second.load_mods(&spec)?;
    assert_eq!(second.cache_stats(), Some((1, 0)));
    let mut region = region();
    ran(loaded
        .worker()
        .call(0, &mut region, Hook::System(SET_BLOCKS)));
    assert_eq!(region.section().non_air(), 4_000);

    // Other bytes are another entry.
    std::fs::write(&spec[0].component, "(component)")?;
    let third = cached()?;
    assert!(third.load_mods(&spec).is_err(), "it exports no guest");
    assert_eq!(third.cache_stats(), Some((0, 1)));
    // The folder names the Wasmtime version.
    let versions: Vec<String> = std::fs::read_dir(dir.join("compiled/modules"))?
        .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    assert!(
        versions.iter().all(|v| v.starts_with("wasmtime-50.")),
        "{versions:?}"
    );
    assert_eq!(ModHost::new()?.cache_stats(), None);
    Ok(())
}

#[test]
fn a_reload_keeps_state_and_enables_the_mod_again() -> anyhow::Result<()> {
    let specs = specs("reload", &[("a", GENEROUS), ("b", GENEROUS)])?;
    let loaded = ModHost::with_config(config())?.load_mods(&specs)?;
    let mut worker = loaded.worker();
    let mut region = region();
    let message = [Event::Message(("hello:message".into(), vec![1, 2, 3, 4]))];
    ran(worker.call(0, &mut region, Hook::Events(&message)));
    for _ in 0..3 {
        failed(worker.call(0, &mut region, Hook::System(TRAP)));
    }
    assert!(loaded.is_disabled(0));
    let reloaded = loaded.reload(&specs[0])?;
    assert!(!reloaded.is_disabled(0));
    worker.replace(reloaded.clone());
    assert!(worker.declaration(0).is_none());
    // The value written before the reload is still there, and the new
    // instance adds to the same region.
    assert_eq!(
        region.data().get("a", "hello:events", 0),
        Some(17u64.to_le_bytes().as_slice())
    );
    ran(worker.call(0, &mut region, Hook::System(SET_BLOCKS)));
    assert_eq!(region.section().non_air(), 4_000);
    assert!(worker.declaration(0).is_some());
    let mut unknown = specs[0].clone();
    unknown.id = "nope".into();
    assert!(reloaded.reload(&unknown).is_err());
    Ok(())
}

#[test]
fn a_mod_built_against_0_1_still_loads_and_runs() -> anyhow::Result<()> {
    // Built from the hello mod before the contract became 0.2: it imports and
    // exports `engine:api/...@0.1.1`.
    let component =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-api-0.1.wasm");
    let host = modhost::ModHost::new()?;
    let region = modhost::Region::new(
        modhost::BlockPos { x: 0, y: 0, z: 0 },
        [("hello:example".into(), world::BlockStateId(1))],
    );
    let budget = std::time::Duration::from_secs(1);
    let mut worker = host.load(component)?.instantiate(region, budget)?;
    assert_eq!(worker.init(budget)?.systems.len(), 7);
    worker.run_system(1, budget)?;
    assert_eq!(worker.region().section().non_air(), 4_000);
    let mut batch = modhost::MessageBatch::default();
    batch.push("a:b", &[1, 2])?;
    worker.on_messages(&batch, budget)?;
    assert_eq!(
        worker.region().data().get("", "hello:events", 0),
        Some(5u64.to_le_bytes().as_slice())
    );
    Ok(())
}
