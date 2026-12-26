//! Mod/dev tooling: new, dev, test, bench, publish.
//!
//! Spec:
//! - `docs/modding/writing-mods.md`
//! - `docs/modding/mod-sync.md` (`keygen`, `sign`)
//!
//! Status: only publisher keys and signing (T3-07); the other commands are
//! T3-05.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use modsync::{SigningKey, fingerprint, from_hex, sign_mod, to_hex};

#[derive(Parser, Debug)]
#[command(about = "Tools for mod authors")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Make a publisher key. Keep the file secret: whoever has it can publish
    /// under your name.
    Keygen {
        /// The new key file (never overwritten).
        file: PathBuf,
    },
    /// Sign mods, so that clients can download them from a server. Sign again
    /// after any change.
    Sign {
        /// The publisher key file from `keygen`.
        #[arg(long, value_name = "FILE")]
        key: PathBuf,
        /// Mod folders (each holds a `mod.toml`).
        #[arg(required = true)]
        mods: Vec<PathBuf>,
    },
}

fn keygen(file: &Path) -> Result<String, String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("no random numbers: {e}"))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(file)
        .and_then(|mut f| writeln!(f, "{}", to_hex(&seed)))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    Ok(format!(
        "key written to {}; publisher fingerprint: {}",
        file.display(),
        fingerprint(&public)
    ))
}

fn read_key(file: &Path) -> Result<SigningKey, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    from_hex::<32>(text.trim())
        .map(|seed| SigningKey::from_bytes(&seed))
        .ok_or_else(|| format!("{}: not a publisher key", file.display()))
}

fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Keygen { file } => println!("{}", keygen(&file)?),
        Command::Sign { key, mods } => {
            let key = read_key(&key)?;
            for dir in mods {
                let publisher =
                    sign_mod(&dir, &key).map_err(|e| format!("{}: {e}", dir.display()))?;
                println!(
                    "signed {} as {}",
                    dir.display(),
                    fingerprint(&publisher.key)
                );
            }
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_key_signs_a_mod_and_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("engine-cli-sign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mod_dir = dir.join("m");
        std::fs::create_dir_all(&mod_dir).expect("mkdir");
        std::fs::write(
            mod_dir.join("mod.toml"),
            "[mod]\nid = \"m\"\nversion = \"0.1.0\"\n",
        )
        .expect("write");
        let key = dir.join("publisher.key");
        keygen(&key).expect("keygen");
        assert!(keygen(&key).is_err(), "an existing key is kept");
        run(Command::Sign {
            key,
            mods: vec![mod_dir.clone()],
        })
        .expect("sign");
        assert!(mod_dir.join(modsync::SIGNATURE_FILE).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
