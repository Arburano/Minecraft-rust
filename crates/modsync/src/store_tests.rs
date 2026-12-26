use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use protocol::{ModEntry, ModManifest, Publisher};
use world::ModSet;

use crate::{
    Error, ModStore, Package, PackageError, PlanError, Repository, SigningKey, Source, sign_mod,
};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("modsync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

/// A `both` mod with data, a client and a server component.
fn write_mod(root: &Path, id: &str) -> PathBuf {
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("data")).expect("mkdir");
    std::fs::create_dir_all(dir.join("build")).expect("mkdir");
    let manifest = format!(
        "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\napi = \"^0.1\"\n\n\
         [wasm]\nserver = \"build/server.wasm\"\nclient = \"build/client.wasm\"\n"
    );
    std::fs::write(dir.join("mod.toml"), manifest).expect("write");
    std::fs::write(dir.join("data/a.toml"), "a = 1\n").expect("write");
    std::fs::write(dir.join("build/server.wasm"), "server secret").expect("write");
    std::fs::write(dir.join("build/client.wasm"), "client code").expect("write");
    dir
}

/// A server with one signed mod, and a client store.
fn served(name: &str) -> (Repository, ModStore, PathBuf) {
    let root = temp(name);
    let dir = write_mod(&root.join("server"), "pipes");
    sign_mod(&dir, &key(1)).expect("sign");
    let set = ModSet::resolve("t", &["pipes"], &root.join("server")).expect("set");
    let repo = Repository::build(&set).expect("repository");
    (repo, ModStore::new(root.join("cache")), root)
}

fn entry(repo: &Repository) -> (ModEntry, Vec<u8>) {
    let e = repo.manifest().mods[0].clone();
    let bytes = repo.package(&e.sha256).expect("package").to_vec();
    (e, bytes)
}

#[test]
fn install_confirm_resolve_and_reuse() {
    let (repo, store, root) = served("flow");
    let none = BTreeMap::new();
    let plan = store.plan(repo.manifest().clone(), &none).expect("plan");
    assert_eq!(plan.sources, [Source::Download]);
    assert_eq!(plan.new_publishers, [key(1).verifying_key().to_bytes()]);
    let (e, bytes) = entry(&repo);
    store.install(&e, &bytes).expect("install");
    assert!(store.resolve(&plan).is_err(), "not accepted by the player");
    store.accept(&plan).expect("accept");
    let set = store.resolve(&plan).expect("resolve");
    assert_eq!(set.mods()[0].id, "pipes");
    let dir = &set.mods()[0].dir;
    assert!(dir.join("build/client.wasm").is_file());
    assert!(!dir.join("build/server.wasm").exists(), "server code stays");
    assert!(!dir.join("mod.sig").exists());

    let again = store.plan(repo.manifest().clone(), &none).expect("plan");
    assert_eq!(again.sources, [Source::Cached]);
    assert!(again.new_publishers.is_empty());

    // A file changed in the cache is not loaded and is fetched again.
    std::fs::write(dir.join("build/client.wasm"), "other code").expect("write");
    assert!(store.resolve(&again).is_err());
    let after = store.plan(repo.manifest().clone(), &none).expect("plan");
    assert_eq!(after.sources, [Source::Download]);
    store.install(&e, &bytes).expect("install again");
    store.resolve(&after).expect("resolve");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn identical_installed_mods_need_no_download_or_signature() {
    let (repo, store, root) = served("installed");
    let local = root.join("local");
    write_mod(&local, "pipes");
    let installed = world::modset::installed(&local).expect("installed");
    let mut manifest = repo.manifest().clone();
    manifest.mods[0].publisher = None;
    let plan = store.plan(manifest, &installed).expect("plan");
    assert!(matches!(plan.sources[..], [Source::Installed(_)]));
    store.resolve(&plan).expect("resolve");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn wrong_hash_signature_or_publisher_is_refused() {
    let (repo, store, root) = served("refused");
    let none = BTreeMap::new();
    let (e, bytes) = entry(&repo);

    // Other bytes than announced.
    let other = Package::new([("mod.toml".to_owned(), b"x".to_vec())].into())
        .expect("package")
        .pack()
        .expect("pack");
    assert!(matches!(
        store.install(&e, &other),
        Err(Error::Package(PackageError::Hash))
    ));

    // A signature that does not cover this package.
    let mut forged = repo.manifest().clone();
    forged.mods[0].sha256[0] ^= 1;
    assert!(matches!(
        store.plan(forged.clone(), &none),
        Err(PlanError::Other(Error::Signature(_)))
    ));
    assert!(matches!(
        store.install(&forged.mods[0], &bytes),
        Err(Error::Signature(_))
    ));
    let mut wrong_key = e.clone();
    wrong_key.publisher = Some(Publisher {
        key: key(2).verifying_key().to_bytes(),
        signature: e.publisher.as_ref().expect("signed").signature.clone(),
    });
    assert!(matches!(
        store.install(&wrong_key, &bytes),
        Err(Error::Signature(_))
    ));
    let mut unsigned = repo.manifest().clone();
    unsigned.mods[0].publisher = None;
    assert!(matches!(
        store.plan(unsigned, &none),
        Err(PlanError::Unsigned(_))
    ));
    assert!(!root.join("cache/packages").exists(), "nothing was written");

    // Once a mod's key is accepted, another key is refused.
    let plan = store.plan(repo.manifest().clone(), &none).expect("plan");
    store.accept(&plan).expect("accept");
    sign_mod(&root.join("server/pipes"), &key(2)).expect("sign");
    let set = ModSet::resolve("t", &["pipes"], &root.join("server")).expect("set");
    let changed = Repository::build(&set).expect("repository");
    assert!(matches!(
        store.plan(changed.manifest().clone(), &none),
        Err(PlanError::PublisherChanged { .. })
    ));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_package_with_extra_files_is_refused() {
    let (repo, store, root) = served("extra");
    let (e, bytes) = entry(&repo);
    let original = Package::unpack(&bytes, &e.sha256, e.raw_size).expect("unpack");
    for extra in ["build/server.wasm", "data/evil.wasm", "run.sh"] {
        let mut files = original.files().clone();
        files.insert(extra.into(), b"x".to_vec());
        let bad = Package::new(files).expect("package");
        let mut e = e.clone();
        e.sha256 = bad.sha256();
        e.raw_size = bad.raw_size();
        // Signed by the publisher: the content rule still holds.
        e.publisher = Some(crate::sign::sign_entry(&e, &key(1)));
        assert!(
            matches!(
                store.install(&e, &bad.pack().expect("pack")),
                Err(Error::Package(PackageError::Content(_)))
            ),
            "{extra}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_server_refuses_a_stale_signature() {
    let (_, _, root) = served("stale");
    std::fs::write(root.join("server/pipes/data/a.toml"), "a = 2\n").expect("write");
    let set = ModSet::resolve("t", &["pipes"], &root.join("server")).expect("set");
    assert!(matches!(Repository::build(&set), Err(Error::Signature(_))));
    let manifest = ModManifest {
        build: "t".into(),
        mods: Vec::new(),
    };
    assert!(manifest.validate().is_ok());
    let _ = std::fs::remove_dir_all(&root);
}
