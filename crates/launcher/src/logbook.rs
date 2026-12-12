//! The launcher's action log (T1-65): one line per action and result, with a
//! UTC time, in `<home>/logs/launcher-<date>.log`. Reports carry these files
//! to the repository (`reports`), so a cloud session sees what happened on
//! the owner's PC.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970 (UTC).
#[must_use]
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The UTC date and time of `secs` since 1970: (year, month, day, hour,
/// minute, second). The civil-from-days algorithm, so no time crate.
#[must_use]
pub fn utc(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem / 60) % 60) as u32,
        (rem % 60) as u32,
    )
}

/// `2026-12-11 19:43:05Z`.
#[must_use]
pub fn iso(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = utc(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}Z")
}

/// `20261211-194305Z`: for file and folder names (sorts by time).
#[must_use]
pub fn stamp(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = utc(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}Z")
}

/// `<home>/logs`.
#[must_use]
pub fn logs_dir(home: &Path) -> PathBuf {
    home.join("logs")
}

/// What a line is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An action started (check, update, build, test, play, push).
    Action,
    /// An action ended well.
    Ok,
    /// An action failed; the line holds the error.
    Error,
    /// Anything else worth keeping.
    Info,
}

impl Kind {
    fn tag(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::Ok => "ok",
            Self::Error => "ERROR",
            Self::Info => "info",
        }
    }
}

/// The log of one launcher home.
#[derive(Clone, Debug)]
pub struct Logbook {
    dir: PathBuf,
}

impl Logbook {
    /// The log in `<home>/logs`.
    #[must_use]
    pub fn new(home: &Path) -> Self {
        Self {
            dir: logs_dir(home),
        }
    }

    /// Today's file.
    #[must_use]
    pub fn today(&self) -> PathBuf {
        let (y, m, d, ..) = utc(now());
        self.dir.join(format!("launcher-{y:04}-{m:02}-{d:02}.log"))
    }

    /// Appends one line. A log that cannot be written is not an error for
    /// the action itself: the line is dropped.
    pub fn line(&self, kind: Kind, text: &str) {
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.today())
        {
            // One line per entry: newlines inside become " ⏎ ".
            let one = text.replace('\n', " ⏎ ");
            let _ = writeln!(f, "{} {:6} {one}", iso(now()), kind.tag());
        }
    }

    /// Deletes all but the newest `keep` action logs (one per day), game
    /// logs (one per run) and build logs (one per build).
    pub fn prune(&self, keep: usize) {
        for prefix in ["launcher-", "game-", "build-"] {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&self.dir)
                .map(|r| {
                    r.flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".log"))
                        })
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            for old in &v[..v.len().saturating_sub(keep)] {
                let _ = std::fs::remove_file(old);
            }
        }
    }

    /// The log files, oldest first.
    #[must_use]
    pub fn files(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .map(|r| {
                r.flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("launcher-") && n.ends_with(".log"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_matches_known_dates() {
        assert_eq!(utc(0), (1970, 1, 1, 0, 0, 0));
        // 2000-02-29 12:34:56 (a leap day).
        assert_eq!(utc(951_827_696), (2000, 2, 29, 12, 34, 56));
        // 2026-12-11 19:43:05.
        assert_eq!(utc(1_797_018_185), (2026, 12, 11, 19, 43, 5));
        assert_eq!(iso(1_797_018_185), "2026-12-11 19:43:05Z");
        assert_eq!(stamp(1_797_018_185), "20261211-194305Z");
    }

    #[test]
    fn lines_append_one_per_entry() {
        let home = std::env::temp_dir().join(format!("logbook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let log = Logbook::new(&home);
        log.line(Kind::Action, "build");
        log.line(Kind::Error, "cargo build failed\nsecond line");
        let text = std::fs::read_to_string(log.today()).expect("log");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("action build"));
        assert!(lines[1].contains("ERROR  cargo build failed ⏎ second line"));
        assert_eq!(log.files(), vec![log.today()]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn prune_keeps_the_newest() {
        let home = std::env::temp_dir().join(format!("logbook-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let log = Logbook::new(&home);
        let dir = logs_dir(&home);
        std::fs::create_dir_all(&dir).expect("mkdir");
        for d in 1..=5 {
            std::fs::write(dir.join(format!("launcher-2026-12-0{d}.log")), "x").expect("write");
            std::fs::write(dir.join(format!("game-2026120{d}-000000Z.log")), "x").expect("write");
        }
        std::fs::write(dir.join("other.txt"), "x").expect("write");
        log.prune(2);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .expect("read")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "game-20261204-000000Z.log",
                "game-20261205-000000Z.log",
                "launcher-2026-12-04.log",
                "launcher-2026-12-05.log",
                "other.txt"
            ]
        );
        let _ = std::fs::remove_dir_all(home);
    }
}
