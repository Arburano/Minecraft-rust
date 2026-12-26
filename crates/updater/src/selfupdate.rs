//! The updater's own update: the new binary is downloaded next to it as
//! `updater.new` and swapped in when the updater next starts.

use std::path::{Path, PathBuf};

use crate::install::{Install, obtain, set_executable};
use crate::manifest::FileEntry;
use crate::source::Source;
use crate::{Context as _, Result, sha256_file, write_atomic};

/// The updater's file name in the installation folder.
pub const UPDATER_EXE: &str = if cfg!(windows) {
    "updater.exe"
} else {
    "updater"
};

fn paths(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    (
        root.join(UPDATER_EXE),
        root.join(format!("{UPDATER_EXE}.new")),
        root.join(format!("{UPDATER_EXE}.old")),
    )
}

/// Downloads the released updater if it differs from the installed one. Does
/// nothing when the folder has no updater (run from elsewhere).
pub(crate) fn download(install: &Install, source: &dyn Source, entry: &FileEntry) -> Result<()> {
    let (exe, new, _) = paths(&install.root);
    if !exe.exists() || sha256_file(&exe)? == entry.sha256 {
        return Ok(());
    }
    let data = obtain(source, entry, Some(&exe), &mut |_| {})?;
    write_atomic(&new, &data)?;
    set_executable(&new)?;
    let mut state = install.state();
    state.pending_updater = Some(entry.sha256.clone());
    install.save(&state)
}

/// Swaps in a downloaded updater. Returns whether it did. Windows lets a
/// running binary be renamed but not replaced, hence the two renames.
pub fn apply_pending(install: &Install) -> Result<bool> {
    let (exe, new, old) = paths(&install.root);
    let _ = std::fs::remove_file(&old);
    let mut state = install.state();
    let Some(expected) = state.pending_updater.take() else {
        return Ok(false);
    };
    let good = sha256_file(&new).is_ok_and(|sum| sum == expected);
    if good {
        let what = || "cannot replace the updater".to_owned();
        if cfg!(windows) && exe.exists() {
            std::fs::rename(&exe, &old).context(what)?;
            if let Err(e) = std::fs::rename(&new, &exe) {
                let _ = std::fs::rename(&old, &exe);
                return Err(e).context(what);
            }
        } else {
            std::fs::rename(&new, &exe).context(what)?;
        }
    } else {
        let _ = std::fs::remove_file(&new);
    }
    install.save(&state)?;
    Ok(good)
}
