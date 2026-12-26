//! T3-07: a client downloads a server's mods, checks them and plays.
//!
//! The server does not run mod code yet (T3-03) and client components are
//! not run either (T3-06): the WASM mod is installed and verified.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use auth::AdmissionPolicy;
use client::mod_sync::{self, Control, SyncError, SyncRequest};
use client::remote::RemoteError;
use client::session::{Session, SessionConfig, SessionError};
use modsync::{PlanError, Repository, SigningKey, Source, sign_mod};
use net::messages::{read_header, read_message, write_header, write_message};
use protocol::{ClientControl, ModManifest, ServerControl};
use server::{Server, ServerConfig};
use sim::physics::PlayerInput;
use world::ModSet;

const BASE: [&str; 3] = ["core", "movement", "overworld"];

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("client-modsync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for e in std::fs::read_dir(from).expect("read").flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).expect("copy");
        }
    }
}

fn write(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, content).expect("write");
}

/// The test mod (`mods/examples/hello`, feature `probe`), built for the server.
fn server_component() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let target = root.join(target).join("guest-probe");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = std::process::Command::new(cargo)
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
        .args(["build", "--locked", "-p", "hello-mod", "--release"])
        .args(["--target", "wasm32-wasip2", "--features", "probe"])
        .status()
        .expect("cargo");
    assert!(status.success(), "guest build failed");
    target.join("wasm32-wasip2/release/hello_mod.wasm")
}

/// The server's mods: copies of the base game, a data mod and a WASM mod.
fn server_mods(root: &Path) -> Vec<&'static str> {
    let source = world::modset::source_tree().0;
    for id in BASE {
        copy_dir(&source.join(id), &root.join(id));
    }
    write(
        &root.join("test_blocks/mod.toml"),
        b"[mod]\nid = \"test_blocks\"\nversion = \"0.1.0\"\n\n[dependencies]\ncore = \"^0.1\"\n",
    );
    write(
        &root.join("test_blocks/data/blocks/marble.toml"),
        b"id = \"test_blocks:marble\"\nmodel = \"core:models/cube_all\"\n\
          textures = { all = \"minecraft:block/stone\" }\nhardness = 1.5\nopaque = true\n",
    );
    write(
        &root.join("test_code/mod.toml"),
        b"[mod]\nid = \"test_code\"\nversion = \"0.1.0\"\napi = \"^0.1\"\n\n\
          [wasm]\nserver = \"build/server.wasm\"\nclient = \"build/client.wasm\"\n",
    );
    // The client does not run mod code yet (T3-06), so an empty component will
    // do there. The server loads and runs its half.
    let empty = wat::parse_str("(component)").expect("component");
    write(&root.join("test_code/build/client.wasm"), &empty);
    let server = std::fs::read(server_component()).expect("component");
    write(&root.join("test_code/build/server.wasm"), &server);
    let mut ids = BASE.to_vec();
    ids.extend(["test_blocks", "test_code"]);
    ids
}

fn sign(root: &Path, ids: &[&str]) {
    let key = SigningKey::from_bytes(&[7; 32]);
    for id in ids {
        sign_mod(&root.join(id), &key).expect("sign");
    }
}

fn start(dir: &Path, mods: ModSet) -> Server {
    let mut config = ServerConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        AdmissionPolicy {
            allow_offline: true,
        },
        dir.join("world"),
        mods,
    );
    config.seed = Some(7);
    config.view_distance = 10;
    config.voxel_lod_ahead = 0;
    config.threads = 2;
    Server::start(config).expect("server")
}

/// A client with no installed mods.
fn empty_client(dir: &Path, addr: SocketAddr) -> SyncRequest {
    let mods_root = dir.join("client-mods");
    std::fs::create_dir_all(&mods_root).expect("mkdir");
    SyncRequest {
        addr,
        name: "Newcomer".into(),
        store: dir.join("modcache"),
        mods_root,
    }
}

fn join(addr: SocketAddr, mods: ModSet, hash: [u8; 32]) -> Result<Session, SessionError> {
    let mut config = SessionConfig::new(mods);
    config.radius = 8;
    config.threads = 2;
    config.server_mods = Some(hash);
    Session::connect(addr, "Newcomer", config)
}

/// Runs frames until the nearest columns are playable, then a few ticks.
fn play(s: &mut Session) {
    let start = Instant::now();
    let mut ticks = 0;
    while ticks < 10 {
        assert!(start.elapsed() < Duration::from_secs(90), "never playable");
        s.update().expect("update");
        if s.is_playing() {
            s.fixed_tick(&PlayerInput::default());
            ticks += 1;
            std::thread::sleep(Duration::from_millis(45));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_empty_client_installs_a_data_and_a_wasm_mod_and_plays() {
    let dir = temp("join");
    let root = dir.join("server-mods");
    let ids = server_mods(&root);
    sign(&root, &ids);
    let server = start(&dir, ModSet::resolve("test", &ids, &root).expect("set"));
    let request = empty_client(&dir, server.local_addr());

    let plan = mod_sync::check(&request, &Control::default()).expect("check");
    assert_eq!(plan.downloads().count(), ids.len());
    assert_eq!(plan.new_publishers.len(), 1, "one publisher to confirm");
    assert!(
        !request.store.exists(),
        "nothing is stored before the player agrees"
    );

    let control = Control::default();
    let synced = mod_sync::install(&request, &plan, &control).expect("install");
    assert_eq!(control.received(), plan.download_size());
    let code = synced
        .mods
        .mods()
        .iter()
        .find(|m| m.id == "test_code")
        .expect("the WASM mod");
    assert!(code.dir.join("build/client.wasm").is_file());
    assert!(!code.dir.join("build/server.wasm").exists());

    let mut session = join(server.local_addr(), synced.mods, synced.hash).expect("join");
    let names = session.registry().id_table().names;
    assert!(names.iter().any(|n| n == "test_blocks:marble"), "{names:?}");
    play(&mut session);
    session.close().expect("close");

    // The next time nothing is downloaded or asked.
    let again = mod_sync::check(&request, &Control::default()).expect("check");
    assert_eq!(again.downloads().count(), 0);
    assert!(again.new_publishers.is_empty());
    assert!(again.sources.iter().all(|s| *s == Source::Cached));
    mod_sync::install(&request, &again, &Control::default()).expect("cached");

    server.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn installed_mods_are_used_unsigned_and_changes_are_noticed() {
    let dir = temp("installed");
    let source = world::modset::source_tree().0;
    let classic = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let server = start(&dir, classic);
    let mut request = empty_client(&dir, server.local_addr());

    // A client without the mods cannot take unsigned ones.
    assert!(matches!(
        mod_sync::check(&request, &Control::default()),
        Err(SyncError::Refused(PlanError::Unsigned(_)))
    ));

    request.mods_root = source;
    let plan = mod_sync::check(&request, &Control::default()).expect("check");
    assert_eq!(plan.downloads().count(), 0);
    assert!(plan.new_publishers.is_empty());
    let synced = mod_sync::install(&request, &plan, &Control::default()).expect("install");

    let mut other = synced.hash;
    other[0] ^= 1;
    assert!(matches!(
        join(server.local_addr(), synced.mods.clone(), other),
        Err(SessionError::Join(RemoteError::ModsChanged))
    ));
    // The server takes a moment to see the refusing client leave.
    let start = Instant::now();
    let session = loop {
        match join(server.local_addr(), synced.mods.clone(), synced.hash) {
            Ok(s) => break s,
            Err(e) => assert!(start.elapsed() < Duration::from_secs(10), "{e}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    session.close().expect("close");

    server.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the hostile server sends for every package.
#[derive(Clone, Copy)]
enum Lie {
    /// More bytes than the manifest announces.
    TooMuch,
    /// Other bytes of the announced length.
    Garbage,
}

/// A server with an honest manifest and dishonest packages.
fn hostile(manifest: ModManifest, lie: Lie) -> (tokio::runtime::Runtime, SocketAddr) {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let certified =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("cert");
    let endpoint = {
        let _guard = runtime.enter();
        net::server_endpoint(
            "127.0.0.1:0".parse().expect("addr"),
            certified.cert.der().clone(),
            quinn::rustls::pki_types::PrivateKeyDer::Pkcs8(
                certified.signing_key.serialize_der().into(),
            ),
        )
        .expect("endpoint")
    };
    let addr = endpoint.local_addr().expect("addr");
    runtime.spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let manifest = manifest.clone();
            tokio::spawn(async move {
                let conn = incoming.await.expect("connect");
                let (mut send, mut recv) = conn.accept_bi().await.expect("control");
                read_header(&mut recv).await.expect("header");
                write_header(&mut send).await.expect("header");
                let _ = read_message::<ClientControl>(&mut recv).await;
                let sizes: BTreeMap<_, _> = manifest
                    .mods
                    .iter()
                    .map(|m| (m.sha256, m.packed_size as usize))
                    .collect();
                let _ = write_message(&mut send, &ServerControl::ModManifest(manifest)).await;
                while let Ok(Some(ClientControl::GetMod { sha256 })) =
                    read_message::<ClientControl>(&mut recv).await
                {
                    let extra = usize::from(matches!(lie, Lie::TooMuch));
                    let mut stream = conn.open_uni().await.expect("stream");
                    let _ = stream.write_all(&vec![0xab; sizes[&sha256] + extra]).await;
                    let _ = stream.finish();
                }
            });
        }
    });
    (runtime, addr)
}

#[test]
fn bad_packages_from_the_server_are_refused() {
    let dir = temp("hostile");
    let root = dir.join("server-mods");
    let ids = server_mods(&root);
    sign(&root, &ids);
    let set = ModSet::resolve("test", &ids, &root).expect("set");
    let manifest = Repository::build(&set)
        .expect("repository")
        .manifest()
        .clone();
    for (lie, expected) in [
        (Lie::TooMuch, "more than announced"),
        (Lie::Garbage, "bad compression"),
    ] {
        let (_runtime, addr) = hostile(manifest.clone(), lie);
        let request = empty_client(&dir, addr);
        let plan = mod_sync::check(&request, &Control::default()).expect("check");
        let error = mod_sync::install(&request, &plan, &Control::default())
            .expect_err("refused")
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!request.store.join("packages").exists());
        assert!(
            !request.store.join("trust.toml").exists(),
            "a failed install trusts nobody"
        );

        let cancelled = Control::default();
        cancelled.cancel();
        assert!(matches!(
            mod_sync::install(&request, &plan, &cancelled),
            Err(SyncError::Cancelled)
        ));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
