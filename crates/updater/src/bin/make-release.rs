//! The release script: makes a signing key and builds signed release folders
//! (`updater::publish`). It uploads nothing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use updater::publish::{Release, publish, read_key};
use updater::{Error, Result, platform, to_hex};

#[derive(Parser)]
#[command(about = "Build signed releases for the updater")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Make a new signing key. Keep the file out of the repository.
    Keygen {
        /// The key file to create (never overwritten).
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Print the public key to build the updater with.
    PublicKey {
        #[arg(long, value_name = "FILE")]
        key: PathBuf,
    },
    /// Write the manifest, signature, files and deltas of a release.
    Publish {
        /// The version folder as installed (client, mods/, builds/).
        #[arg(long, value_name = "DIR")]
        input: PathBuf,
        /// An earlier release's version folder to make deltas from (repeat).
        #[arg(long, value_name = "DIR")]
        previous: Vec<PathBuf>,
        /// The updater binary shipped with this release.
        #[arg(long, value_name = "FILE")]
        updater: Option<PathBuf>,
        #[arg(long)]
        version: String,
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Default: this machine's, e.g. windows-x86_64.
        #[arg(long)]
        platform: Option<String>,
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
        #[arg(long, value_name = "FILE")]
        key: PathBuf,
    },
}

fn keygen(path: &Path) -> Result<()> {
    use std::io::Write as _;
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|e| Error::Other(format!("no randomness: {e}")))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut f| writeln!(f, "{}", to_hex(&seed)))
        .map_err(|source| Error::Io {
            context: format!("cannot create {}", path.display()),
            source,
        })
}

fn print_public_key(path: &Path) -> Result<()> {
    println!("{}", to_hex(read_key(path)?.verifying_key().as_bytes()));
    Ok(())
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Keygen { out } => {
            keygen(&out)?;
            print_public_key(&out)
        }
        Command::PublicKey { key } => print_public_key(&key),
        Command::Publish {
            input,
            previous,
            updater,
            version,
            channel,
            platform: target,
            out,
            key,
        } => {
            let manifest = publish(&Release {
                input: &input,
                previous: &previous,
                updater: updater.as_deref(),
                version: &version,
                channel: &channel,
                platform: &target.unwrap_or_else(platform),
                out: &out,
                key: &read_key(&key)?,
            })?;
            println!(
                "{} {} (serial {}) written to {}",
                manifest.channel,
                manifest.version,
                manifest.serial,
                out.display()
            );
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run(Args::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
