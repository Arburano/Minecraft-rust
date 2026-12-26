//! Releases published into a temporary folder with a generated test key,
//! installed from it directly or over a local HTTP server.

use std::cell::RefCell;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ed25519_dalek::SigningKey;
use updater::install::{Install, Outcome, Request};
use updater::manifest::{self, Manifest};
use updater::publish::{Release, publish};
use updater::source::{DirSource, HttpSource, Source};
use updater::{CLIENT_EXE, Error, Result, platform, selfupdate};

/// A folder that is deleted when the test ends.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "updater-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, data: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(path, data).expect("write");
}

/// Data zstd cannot shrink much by itself, so a delta is clearly smaller.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

fn test_key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

/// A project: test key, release root and installation.
struct World {
    temp: Temp,
    key: SigningKey,
}

impl World {
    fn new() -> Self {
        Self {
            temp: Temp::new(),
            key: test_key(7),
        }
    }

    fn out(&self) -> PathBuf {
        self.temp.path("release")
    }

    fn input(&self, version: &str) -> PathBuf {
        self.temp.path("inputs").join(version)
    }

    fn install(&self) -> Install {
        Install::new(self.temp.path("game"))
    }

    /// Publishes a version whose client is `script` followed by a comment
    /// block of mostly unchanged bytes.
    fn publish(&self, version: &str, script: &str, previous: &[&str]) -> Manifest {
        let input = self.input(version);
        let mut client = format!("#!/bin/sh\n{script}\nexit 0\n").into_bytes();
        client.extend(noise(60_000, 1));
        write(&input.join(CLIENT_EXE), &client);
        write(
            &input.join("mods/core/mod.toml"),
            b"same in every version\n",
        );
        write(
            &input.join("builds/base.toml"),
            format!("version {version}").as_bytes(),
        );
        self.publish_input(version, previous, None)
    }

    fn publish_input(&self, version: &str, previous: &[&str], updater: Option<&Path>) -> Manifest {
        let previous: Vec<PathBuf> = previous.iter().map(|v| self.input(v)).collect();
        publish(&Release {
            input: &self.input(version),
            previous: &previous,
            updater,
            version,
            channel: "stable",
            platform: &platform(),
            out: &self.out(),
            key: &self.key,
        })
        .expect("publish")
    }

    fn update_from(&self, source: &dyn Source) -> Result<Outcome> {
        self.install().update(
            &Request {
                source,
                key: &self.key.verifying_key(),
                channel: "stable",
                platform: &platform(),
            },
            &mut |_| {},
        )
    }

    fn update(&self) -> Result<Outcome> {
        self.update_from(&DirSource(self.out()))
    }

    fn installed_file(&self, path: &str) -> Vec<u8> {
        let current = self.install().state().current.expect("current");
        std::fs::read(self.install().versions().join(current).join(path)).expect("installed")
    }

    fn manifest_path(&self) -> PathBuf {
        self.out().join("stable/manifest.json")
    }

    /// Replaces the manifest and signs it with `key`.
    fn resign(&self, manifest: &Manifest, key: &SigningKey) {
        let data = serde_json::to_vec(manifest).expect("json");
        write(&self.manifest_path(), &data);
        write(
            &self.out().join("stable/manifest.json.sig"),
            manifest::sign(&data, key).as_bytes(),
        );
    }
}

/// Records what is asked of a directory.
struct Recording {
    inner: DirSource,
    asked: RefCell<Vec<String>>,
}

impl Source for Recording {
    fn fetch(&self, path: &str, max: u64) -> Result<Vec<u8>> {
        self.asked.borrow_mut().push(path.to_owned());
        self.inner.fetch(path, max)
    }
}

fn recording(world: &World) -> Recording {
    Recording {
        inner: DirSource(world.out()),
        asked: RefCell::default(),
    }
}

#[test]
fn installs_then_updates_with_a_delta_and_keeps_unchanged_files() {
    let world = World::new();
    world.publish("1.0", "true", &[]);
    assert_eq!(
        world.update().expect("install"),
        Outcome::Installed("1.0".into())
    );
    assert_eq!(world.update().expect("again"), Outcome::UpToDate);

    world.publish("1.1", "echo new", &["1.0"]);
    let source = recording(&world);
    assert_eq!(
        world.update_from(&source).expect("update"),
        Outcome::Installed("1.1".into())
    );
    let asked = source.asked.borrow();
    assert!(asked.iter().any(|p| p.starts_with("deltas/")), "{asked:?}");
    // Only builds/base.toml (too small for a delta) may be downloaded whole.
    assert!(
        asked.iter().filter(|p| p.starts_with("files/")).count() <= 1,
        "{asked:?}"
    );
    assert_eq!(
        world.installed_file(CLIENT_EXE),
        std::fs::read(world.input("1.1").join(CLIENT_EXE)).expect("input")
    );
    assert_eq!(
        world.installed_file("mods/core/mod.toml"),
        b"same in every version\n"
    );
    let state = world.install().state();
    assert_eq!(state.current.as_deref(), Some("1.1"));
    assert!(!state.confirmed);
}

#[test]
fn a_changed_local_file_or_a_bad_delta_falls_back_to_the_full_file() {
    for break_delta in [false, true] {
        let world = World::new();
        world.publish("1.0", "true", &[]);
        world.update().expect("install");
        let manifest = world.publish("1.1", "echo new", &["1.0"]);
        if break_delta {
            let delta = manifest.platforms[&platform()]
                .files
                .iter()
                .flat_map(|f| &f.deltas)
                .next()
                .expect("a delta");
            write(&world.out().join(&delta.artifact.url), b"not the delta");
        } else {
            write(
                &world.install().versions().join("1.0").join(CLIENT_EXE),
                b"damaged",
            );
        }
        assert_eq!(
            world.update().expect("update"),
            Outcome::Installed("1.1".into())
        );
        assert_eq!(
            world.installed_file(CLIENT_EXE),
            std::fs::read(world.input("1.1").join(CLIENT_EXE)).expect("input")
        );
    }
}

fn assert_still_on_1_0(world: &World) {
    let state = world.install().state();
    assert_eq!(state.current.as_deref(), Some("1.0"));
    assert_eq!(
        world.installed_file(CLIENT_EXE),
        std::fs::read(world.input("1.0").join(CLIENT_EXE)).expect("input")
    );
}

#[test]
fn forged_manifests_are_refused() {
    let world = World::new();
    world.publish("1.0", "true", &[]);
    world.update().expect("install");
    let good = world.publish("1.1", "echo new", &["1.0"]);

    // Signed with another key.
    world.resign(&good, &test_key(9));
    assert!(matches!(world.update(), Err(Error::Signature)));

    // Changed after signing.
    world.resign(&good, &world.key);
    let text = std::fs::read_to_string(world.manifest_path()).expect("read");
    write(
        &world.manifest_path(),
        text.replace("\"1.1\"", "\"6.6\"").as_bytes(),
    );
    assert!(matches!(world.update(), Err(Error::Signature)));

    // No or garbage signature.
    write(&world.out().join("stable/manifest.json.sig"), b"00");
    assert!(matches!(world.update(), Err(Error::Signature)));

    // Signed, but for another channel, with a path out of the folder, or with
    // a version that is a path.
    let mut beta = good.clone();
    beta.channel = "beta".into();
    let mut escape = good.clone();
    escape
        .platforms
        .get_mut(&platform())
        .expect("platform")
        .files[0]
        .path = "../../evil".into();
    let mut version = good.clone();
    version.version = "..".into();
    for bad in [beta, escape, version] {
        world.resign(&bad, &world.key);
        assert!(matches!(world.update(), Err(Error::Manifest(_))), "{bad:?}");
    }
    assert_still_on_1_0(&world);
}

#[test]
fn an_older_manifest_is_refused_even_though_it_is_signed() {
    let world = World::new();
    let old = world.publish("1.0", "true", &[]);
    world.update().expect("install");
    world.publish("1.1", "echo new", &["1.0"]);
    world.update().expect("update");
    world.resign(&old, &world.key);
    assert!(matches!(world.update(), Err(Error::Manifest(_))));
    assert_eq!(world.install().state().current.as_deref(), Some("1.1"));
}

#[test]
fn damaged_downloads_change_nothing() {
    let world = World::new();
    world.publish("1.0", "true", &[]);
    world.update().expect("install");
    world.publish("1.1", "echo new", &[]);
    for entry in std::fs::read_dir(world.out().join("files")).expect("files") {
        let path = entry.expect("entry").path();
        let mut data = std::fs::read(&path).expect("read");
        data[0] ^= 0xff;
        write(&path, &data);
    }
    assert!(matches!(world.update(), Err(Error::Mismatch(_))));
    assert_still_on_1_0(&world);
}

/// Serves a directory; while `drop_network` is set, every download under
/// `files/` or `deltas/` stops halfway.
fn serve(root: PathBuf, drop_network: Arc<AtomicBool>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request = String::new();
            let mut line = String::new();
            let _ = reader.read_line(&mut request);
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let path = request
                .split(' ')
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/');
            let Ok(data) = std::fs::read(root.join(path)) else {
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                continue;
            };
            let cut = drop_network.load(Ordering::SeqCst) && !path.starts_with("stable/");
            let send = if cut { data.len() / 2 } else { data.len() };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                data.len()
            );
            let _ = stream.write_all(&data[..send]);
        }
    });
    address
}

#[test]
fn a_network_drop_leaves_the_old_version_and_the_next_run_finishes() {
    let world = World::new();
    world.publish("1.0", "true", &[]);
    let drop_network = Arc::new(AtomicBool::new(false));
    let source = HttpSource::new(&serve(world.out(), drop_network.clone())).expect("source");
    world.update_from(&source).expect("install over http");

    world.publish("1.1", "echo new", &["1.0"]);
    drop_network.store(true, Ordering::SeqCst);
    assert!(world.update_from(&source).is_err());
    assert_still_on_1_0(&world);

    drop_network.store(false, Ordering::SeqCst);
    assert_eq!(
        world.update_from(&source).expect("retry"),
        Outcome::Installed("1.1".into())
    );
    assert!(!world.install().versions().join("1.1.partial").exists());
}

#[test]
fn plain_http_is_only_for_this_machine() {
    assert!(HttpSource::new("http://example.org/releases").is_err());
    assert!(HttpSource::new("http://localhost:8000").is_ok());
    assert!(HttpSource::new("https://example.org/releases").is_ok());
}

#[test]
fn a_new_updater_is_downloaded_beside_and_swapped_in_next_time() {
    let world = World::new();
    let install = world.install();
    let installed = install.root.join(selfupdate::UPDATER_EXE);
    write(&installed, b"old updater");
    let new = world.temp.path("new-updater");
    write(&new, b"new updater");
    world.publish("1.0", "true", &[]);
    world.publish_input("1.0", &[], Some(&new));

    world.update().expect("update");
    assert_eq!(std::fs::read(&installed).expect("read"), b"old updater");
    assert!(selfupdate::apply_pending(&install).expect("swap"));
    assert_eq!(std::fs::read(&installed).expect("read"), b"new updater");
    assert!(!selfupdate::apply_pending(&install).expect("nothing left"));
}

#[test]
fn a_tampered_pending_updater_is_thrown_away() {
    let world = World::new();
    let install = world.install();
    let installed = install.root.join(selfupdate::UPDATER_EXE);
    write(&installed, b"old updater");
    let new = world.temp.path("new-updater");
    write(&new, b"new updater");
    world.publish("1.0", "true", &[]);
    world.publish_input("1.0", &[], Some(&new));
    world.update().expect("update");
    write(
        &install
            .root
            .join(format!("{}.new", selfupdate::UPDATER_EXE)),
        b"evil",
    );
    assert!(!selfupdate::apply_pending(&install).expect("swap"));
    assert_eq!(std::fs::read(&installed).expect("read"), b"old updater");
}

/// The game here is a shell script.
#[cfg(unix)]
mod starting {
    use std::time::Duration;

    use updater::launch::{Started, launch};

    use super::*;

    const GOOD: &str = r#"[ "$1" = --launched-by-updater ] && : > "$VOXEL_UPDATER_READY_FILE""#;

    fn start(world: &World) -> Result<Started> {
        let mut started = launch(&world.install(), &[], Duration::from_secs(20), &mut |_| {})?;
        // Let the script finish before the folder is deleted.
        if let Started::Running(child) = &mut started {
            let _ = child.wait();
        }
        Ok(started)
    }

    #[test]
    fn a_version_that_starts_is_confirmed_and_the_old_one_removed() {
        let world = World::new();
        world.publish("1.0", GOOD, &[]);
        world.update().expect("install");
        start(&world).expect("start");
        world.publish("1.1", GOOD, &["1.0"]);
        world.update().expect("update");
        assert!(world.install().versions().join("1.0").exists());
        start(&world).expect("start");
        let state = world.install().state();
        assert!(state.confirmed);
        assert_eq!(state.previous, None);
        assert!(!world.install().versions().join("1.0").exists());
    }

    #[test]
    fn a_version_that_does_not_start_is_rolled_back_and_not_installed_again() {
        let world = World::new();
        world.publish("1.0", GOOD, &[]);
        world.update().expect("install");
        start(&world).expect("start");
        world.publish("1.1", "exit 3", &["1.0"]);
        world.update().expect("update");

        start(&world).expect("rollback");
        let state = world.install().state();
        assert_eq!(state.current.as_deref(), Some("1.0"));
        assert!(state.confirmed);
        assert!(state.failed.contains("1.1"));
        assert!(!world.install().versions().join("1.1").exists());
        assert_eq!(
            world.update().expect("again"),
            Outcome::SkippedFailed("1.1".into())
        );

        world.publish("1.2", GOOD, &["1.0"]);
        assert_eq!(
            world.update().expect("fixed"),
            Outcome::Installed("1.2".into())
        );
    }

    #[test]
    fn the_fallback_is_the_last_version_that_started() {
        let world = World::new();
        world.publish("1.0", GOOD, &[]);
        world.update().expect("install");
        start(&world).expect("start");
        // Two updates without a start in between.
        world.publish("1.1", "exit 3", &[]);
        world.update().expect("update");
        world.publish("1.2", "exit 3", &[]);
        world.update().expect("update");
        assert_eq!(world.install().state().previous.as_deref(), Some("1.0"));
        start(&world).expect("rollback");
        assert_eq!(world.install().state().current.as_deref(), Some("1.0"));
    }

    #[test]
    fn a_first_install_that_fails_is_reported() {
        let world = World::new();
        world.publish("1.0", "exit 3", &[]);
        world.update().expect("install");
        assert!(start(&world).is_err());
    }
}

#[test]
fn make_release_makes_a_key_once_and_publishes_with_it() {
    let temp = Temp::new();
    let key = temp.path("test.key");
    let tool = env!("CARGO_BIN_EXE_make-release");
    let run = |args: &[&str]| {
        std::process::Command::new(tool)
            .args(args)
            .output()
            .expect("make-release")
    };
    let key_arg = key.to_str().expect("utf-8");
    let made = run(&["keygen", "--out", key_arg]);
    assert!(made.status.success());
    assert!(!run(&["keygen", "--out", key_arg]).status.success());
    let public = String::from_utf8(made.stdout).expect("utf-8");

    let input = temp.path("input");
    write(&input.join(CLIENT_EXE), b"game");
    let out = temp.path("out");
    let published = run(&[
        "publish",
        "--version",
        "0.1.0",
        "--input",
        input.to_str().expect("utf-8"),
        "--out",
        out.to_str().expect("utf-8"),
        "--key",
        key_arg,
    ]);
    assert!(published.status.success(), "{published:?}");
    let parsed = manifest::verify(
        &std::fs::read(out.join("stable/manifest.json")).expect("manifest"),
        &std::fs::read(out.join("stable/manifest.json.sig")).expect("signature"),
        &manifest::public_key(&public).expect("public key"),
    )
    .expect("verify");
    assert_eq!((parsed.version.as_str(), parsed.serial), ("0.1.0", 1));
}
