//! The `updater` binary: update the installation it sits in, then start the
//! game. See `docs/architecture/client-menu-and-updater.md`.
//!
//! The trusted public key and the release address are built in:
//! `UPDATER_PUBLIC_KEY=<hex> UPDATER_BASE_URL=<https url> cargo build`.
//! A build without a key never updates.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use serde::Deserialize;
use updater::install::{Install, Outcome, Request};
use updater::launch::launch;
use updater::{Result, manifest, platform, selfupdate, source};

const PUBLIC_KEY: Option<&str> = option_env!("UPDATER_PUBLIC_KEY");
const BASE_URL: Option<&str> = option_env!("UPDATER_BASE_URL");
/// How long a new version has to show its menu before the updater stops
/// watching it.
const START_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Parser)]
#[command(about = "Update the game and start it")]
struct Args {
    /// The installation folder (default: the updater's own).
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
    /// `stable` or `beta` (default: `updater.toml`, else `stable`).
    #[arg(long)]
    channel: Option<String>,
    /// Read releases from this address or directory. The signature is still
    /// checked against the built-in key.
    #[arg(long, value_name = "URL|DIR")]
    source: Option<String>,
    /// Start the installed version without looking for updates.
    #[arg(long)]
    no_update: bool,
    /// Arguments for the game, after `--`.
    #[arg(last = true)]
    game: Vec<OsString>,
}

/// `<root>/updater.toml`, all optional.
#[derive(Default, Deserialize)]
struct Config {
    channel: Option<String>,
    source: Option<String>,
}

fn update(install: &Install, args: &Args) -> Result<Option<Outcome>> {
    let config: Config = std::fs::read_to_string(install.root.join("updater.toml"))
        .ok()
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default();
    let Some(key) = PUBLIC_KEY else {
        println!("this updater was built without a release key; not looking for updates");
        return Ok(None);
    };
    let Some(location) = args
        .source
        .clone()
        .or(config.source)
        .or_else(|| BASE_URL.map(str::to_owned))
    else {
        println!("no release address is set; not looking for updates");
        return Ok(None);
    };
    let channel = args
        .channel
        .clone()
        .or(config.channel)
        .unwrap_or_else(|| "stable".into());
    let source = source::open(&location)?;
    let request = Request {
        source: source.as_ref(),
        key: &manifest::public_key(key)?,
        channel: &channel,
        platform: &platform(),
    };
    install
        .update(&request, &mut |line| println!("{line}"))
        .map(Some)
}

fn run(args: &Args) -> Result<()> {
    let root = match &args.root {
        Some(root) => root.clone(),
        None => std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .ok_or_else(|| updater::Error::Other("cannot find the installation folder".into()))?,
    };
    let install = Install::new(root);
    let _lock = install.lock()?;
    match selfupdate::apply_pending(&install) {
        Ok(true) => println!("the updater was updated; it is used from the next start"),
        Ok(false) => {}
        Err(e) => eprintln!("warning: {e}"),
    }
    if !args.no_update {
        match update(&install, args) {
            Ok(Some(Outcome::Installed(v))) => println!("installed {v}"),
            Ok(Some(Outcome::SkippedFailed(v))) => {
                println!("{v} did not start here before; waiting for a newer release");
            }
            Ok(_) => {}
            // The installed version still starts.
            Err(e) => eprintln!("warning: not updated: {e}"),
        }
    }
    // The game runs on by itself after the updater exits.
    launch(&install, &args.game, START_TIMEOUT, &mut |line| {
        println!("{line}");
    })?;
    Ok(())
}

fn main() -> ExitCode {
    match run(&Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
