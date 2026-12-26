//! Starting the game, and going back when a new version does not start.
//!
//! The client is started with `--launched-by-updater` and the environment
//! variable [`READY_ENV`]; it creates that file when its menu is on screen.
//! A version that has not done so yet is watched: if it exits with an error
//! first, the previous version becomes current again and is started.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::install::Install;
use crate::{CLIENT_EXE, Context as _, Error, Result};

/// The environment variable naming the file the client creates once started.
pub const READY_ENV: &str = "VOXEL_UPDATER_READY_FILE";
/// The flag the client is started with.
pub const LAUNCHED_FLAG: &str = "--launched-by-updater";

/// How the game was started.
#[derive(Debug)]
pub enum Started {
    /// Running (or, for a first start, still unconfirmed after the timeout).
    Running(Child),
    /// It started, or closed cleanly before saying so.
    Exited,
}

/// Starts the current version with `args`, rolling back if a version that
/// never started exits with an error. `timeout` bounds the wait for the
/// ready file.
pub fn launch(
    install: &Install,
    args: &[OsString],
    timeout: Duration,
    log: &mut dyn FnMut(String),
) -> Result<Started> {
    loop {
        let mut state = install.state();
        let version = state
            .current
            .clone()
            .ok_or_else(|| Error::Other("no version is installed".into()))?;
        let exe = install.versions().join(&version).join(CLIENT_EXE);
        let ready = install.root.join("client.ready");
        let _ = std::fs::remove_file(&ready);
        let spawned = spawn(&exe, &ready, args);
        let failure = match spawned {
            Ok(mut child) => {
                if state.confirmed {
                    return Ok(Started::Running(child));
                }
                match watch(&mut child, &ready, timeout)? {
                    Watched::Ready => {
                        state.confirmed = true;
                        state.previous = None;
                        install.save(&state)?;
                        install.prune(&state);
                        return Ok(Started::Running(child));
                    }
                    Watched::Silent => return Ok(Started::Running(child)),
                    Watched::Closed => return Ok(Started::Exited),
                    Watched::Failed(status) => format!("it exited with {status}"),
                }
            }
            Err(e) if state.confirmed => return Err(e),
            Err(e) => e.to_string(),
        };
        let Some(previous) = state.previous.take() else {
            return Err(Error::Other(format!("{version} did not start: {failure}")));
        };
        log(format!(
            "{version} did not start ({failure}); going back to {previous}"
        ));
        state.failed.insert(version);
        state.current = Some(previous);
        state.confirmed = true;
        install.save(&state)?;
        install.prune(&state);
    }
}

fn spawn(exe: &Path, ready: &Path, args: &[OsString]) -> Result<Child> {
    let mut command = Command::new(exe);
    command.arg(LAUNCHED_FLAG).args(args).env(READY_ENV, ready);
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    // A file that was just written can be briefly busy (Linux: a concurrent
    // spawn still holds the write handle).
    for _ in 0..20 {
        match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other.context(|| format!("cannot start {}", exe.display())),
        }
    }
    command
        .spawn()
        .context(|| format!("cannot start {}", exe.display()))
}

enum Watched {
    Ready,
    Closed,
    Failed(std::process::ExitStatus),
    Silent,
}

fn watch(child: &mut Child, ready: &Path, timeout: Duration) -> Result<Watched> {
    let start = Instant::now();
    loop {
        let status = child
            .try_wait()
            .context(|| "cannot watch the game".into())?;
        if ready.exists() {
            return Ok(Watched::Ready);
        }
        match status {
            Some(s) if s.success() => return Ok(Watched::Closed),
            Some(s) => return Ok(Watched::Failed(s)),
            None if start.elapsed() >= timeout => return Ok(Watched::Silent),
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
