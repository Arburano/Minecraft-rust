//! End-to-end hook, typed-event and transactional block-batch benchmarks.

#[path = "../tests/support/mod.rs"]
mod support;

use std::fmt::Write;
use std::hint::black_box;
use std::path::Path;
use std::time::Duration;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use modhost::{BlockPos, Event, HostConfig, MessageBatch, ModHost, ModSpec, Region};
use wasmtime::component::Component;
use wasmtime::{Cache, CacheConfig, Config, Engine};
use world::{BlockStateId, ModSet};

fn fill(batch: &mut MessageBatch) {
    for _ in 0..1_000 {
        batch
            .push(black_box("hello:message"), black_box(&[1, 2, 3, 4]))
            .expect("small batch");
    }
}

fn hooks(criterion: &mut Criterion) {
    let host = ModHost::new().expect("pooled engine");
    let prepared = host
        .load(support::hello_component().expect("hello component"))
        .expect("linked component");
    let region = Region::new(
        BlockPos { x: 0, y: 0, z: 0 },
        [
            ("hello:example".into(), BlockStateId(1)),
            ("hello:alternate".into(), BlockStateId(2)),
        ],
    );
    let mut worker = prepared
        .instantiate(region, Duration::from_secs(1))
        .expect("worker instance");
    worker.init(Duration::from_secs(1)).expect("guest init");
    let mut group = criterion.benchmark_group("modhost");
    group.bench_function("empty_run_system", |b| {
        b.iter(|| {
            worker
                .run_system(black_box(0), Duration::from_secs(1))
                .expect("empty hook");
        })
    });
    let events = vec![Event::Message(("hello:message".into(), vec![1, 2, 3, 4])); 1_000];
    {
        // T3-01: one priority elevation for the whole run of hooks.
        let _scope = host.hook_scope();
        group.bench_function("empty_run_system_in_scope", |b| {
            b.iter(|| {
                worker
                    .run_system(black_box(0), Duration::from_secs(1))
                    .expect("empty hook");
            })
        });
    }
    group.throughput(Throughput::Elements(1_000));
    // The same 1,000 messages as `on_events_1000_strings`, packed (T3-01):
    // delivery of a prebuilt batch, like the events benchmark, and then with
    // the host filling the batch each time.
    let mut batch = MessageBatch::new();
    fill(&mut batch);
    group.bench_function("on_messages_1000", |b| {
        b.iter(|| {
            worker
                .on_messages(black_box(&batch), Duration::from_secs(1))
                .expect("messages hook");
        })
    });
    group.bench_function("push_and_on_messages_1000", |b| {
        b.iter(|| {
            batch.clear();
            fill(&mut batch);
            worker
                .on_messages(&batch, Duration::from_secs(1))
                .expect("messages hook");
        })
    });
    group.bench_function("on_events_1000_strings", |b| {
        b.iter(|| {
            worker
                .on_events(black_box(&events), Duration::from_secs(1))
                .expect("events hook");
        })
    });
    group.throughput(Throughput::Elements(4_000));
    let mut alternate = false;
    group.bench_function("set_blocks_4000", |b| {
        b.iter(|| {
            alternate = !alternate;
            worker
                .run_system(
                    black_box(if alternate { 1 } else { 5 }),
                    Duration::from_secs(1),
                )
                .expect("block hook");
        })
    });
    group.finish();
}

/// A mod folder holding the hello component, resolved as a server would.
fn hello_specs(dir: &Path) -> Vec<ModSpec> {
    let build = dir.join("mods/hello/build");
    std::fs::create_dir_all(&build).expect("mod folder");
    std::fs::write(
        dir.join("mods/hello/mod.toml"),
        "[mod]\nid = \"hello\"\nversion = \"0.1.0\"\napi = \"^0.1\"\n\
         [wasm]\nserver = \"build/server.wasm\"\n",
    )
    .expect("manifest");
    std::fs::copy(
        support::hello_component().expect("hello component"),
        build.join("server.wasm"),
    )
    .expect("copy");
    let set = ModSet::resolve("bench", &["hello"], &dir.join("mods")).expect("mod set");
    ModSpec::server_mods(&set)
}

/// Load, instantiate and `init`: what a mod costs at server start.
fn start_mod(host: &ModHost, specs: &[ModSpec]) {
    let loaded = host.load_mods(specs).expect("loaded");
    let mut worker = loaded.worker();
    assert!(worker.instantiate_all().is_empty());
    black_box(worker.declaration(0));
}

/// A component with `functions` distinct functions of about 0.5 KB each.
fn synthetic_component(functions: usize) -> Vec<u8> {
    let mut text = String::from("(component (core module $m");
    for f in 0..functions {
        write!(
            text,
            "(func (export \"f{f}\") (param i32) (result i32) local.get 0"
        )
        .expect("string");
        for i in 0..60 {
            write!(
                text,
                " i32.const {} i32.mul local.get 0 i32.xor",
                f * 61 + i
            )
            .expect("string");
        }
        text.push(')');
    }
    text.push_str(") (core instance (instantiate $m)))");
    wat::parse_str(&text).expect("valid text")
}

/// Budget row "Cold start of a mod with cache ≤ 50 ms" (T3-02). "Warm cache"
/// means the compiled component is on disk; the files are also in the OS page
/// cache.
fn cold_start(criterion: &mut Criterion) {
    let dir = std::env::temp_dir().join(format!("modhost-bench-{}", std::process::id()));
    let specs = hello_specs(&dir);
    let cached = || {
        ModHost::with_config(HostConfig {
            cache_dir: Some(dir.join("cache")),
            ..HostConfig::default()
        })
        .expect("host")
    };
    let uncached = ModHost::new().expect("host");
    let host = cached();
    start_mod(&host, &specs);

    let mut group = criterion.benchmark_group("modhost_cold_start");
    group.sample_size(20);
    group.bench_function("no_cache", |b| b.iter(|| start_mod(&uncached, &specs)));
    group.bench_function("warm_cache", |b| b.iter(|| start_mod(&host, &specs)));
    // As the first mod after a server restart: with the engine, its instance
    // pool and the watchdog thread.
    group.bench_function("warm_cache_new_host", |b| {
        b.iter(|| start_mod(&cached(), &specs))
    });
    assert!(host.cache_stats().is_some_and(|(hits, _)| hits > 0));

    // A larger mod than hello: compile time and cache reads grow with code.
    let binary = synthetic_component(2_000);
    let engine = |cache: bool| {
        let mut config = Config::new();
        if cache {
            let mut cache_config = CacheConfig::new();
            cache_config.with_directory(dir.join("synthetic-cache"));
            config.cache(Some(Cache::new(cache_config).expect("cache")));
        }
        Engine::new(&config).expect("engine")
    };
    let (plain, with_cache) = (engine(false), engine(true));
    Component::new(&with_cache, &binary).expect("fills the cache");
    println!("synthetic component: {} bytes", binary.len());
    group.bench_function("synthetic_compile_no_cache", |b| {
        b.iter(|| black_box(Component::new(&plain, &binary).expect("compiles")))
    });
    group.bench_function("synthetic_compile_warm_cache", |b| {
        b.iter(|| black_box(Component::new(&with_cache, &binary).expect("cached")))
    });
    group.finish();
    drop(std::fs::remove_dir_all(&dir));
}

criterion_group!(benches, hooks, cold_start);
criterion_main!(benches);
