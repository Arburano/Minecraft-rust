//! Client settings, persisted as `settings.toml` in the data directory.

use std::path::{Path, PathBuf};

use render::selection::GpuPreference;
use render::terrain::profiles::{
    MAX_RENDER_DISTANCE, MIN_RENDER_DISTANCE, QualityProfile, RenderSettings,
};
use serde::{Deserialize, Serialize};

/// Everything the settings screen changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Name for offline play (development and private tests only).
    pub offline_name: Option<String>,
    /// Quality profile (fog, mipmaps and its own render distance: 8 / 12 /
    /// 16 / 24 chunks).
    pub quality: QualityProfile,
    /// Render distance in chunks chosen with the slider, `8..=32`; `None` =
    /// the quality profile's own.
    pub render_distance: Option<u32>,
    /// Far view (T1-28): how far height-tile LOD reaches, in chunks (0:
    /// off; up to 1024 in steps of 32, T1-31).
    pub far_view: u32,
    /// GPU and backend override (T1-05).
    pub gpu: GpuPreference,
    /// Frame rate cap (T1-30); 0 = unlimited.
    pub max_fps: u32,
    /// Wait for the display's refresh (no tearing; caps the frame rate at
    /// the refresh rate).
    pub vsync: bool,
    /// Frames per second in the corner of the screen.
    pub show_fps: bool,
    /// Smooth light and ambient occlusion (T1-36); `None` = the quality
    /// profile's (off on Low).
    pub smooth_lighting: Option<bool>,
    /// Mouse look speed, radians per pixel × 1000.
    pub mouse_sensitivity: f32,
    /// Vertical field of view in degrees.
    pub fov_degrees: f32,
    /// Autosave interval in seconds.
    pub autosave_seconds: u32,
    /// Worker threads for world jobs, per pool (0 = [`default_threads`]).
    pub worker_threads: usize,
    /// Textures from the player's own installation (T1-14).
    pub own_assets: OwnAssets,
    /// Enabled resource packs (ids = folder or zip names), top first (ADR-0014).
    pub resource_packs: Vec<String>,
    /// The shader pack in use (`None` = the built-in look).
    pub shader_pack: Option<String>,
    /// Shader pack option values: pack id → option id → value.
    pub shader_options: std::collections::BTreeMap<String, std::collections::BTreeMap<String, f32>>,
    /// The multiplayer server list (T2-08).
    pub servers: Vec<SavedServer>,
    /// The menu language: a `data/lang/<code>.toml` table in the build's
    /// mods (T1-40). Unknown codes show the English strings.
    pub language: String,
}

/// A server in the multiplayer list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedServer {
    /// Display name.
    pub name: String,
    /// `host[:port]`.
    pub address: String,
}

/// Where the player's own licensed installation is (read locally only).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnAssets {
    /// Use its textures (fallback textures fill any gap).
    pub enabled: bool,
    /// The installation folder; `None` = look in the usual places.
    pub folder: Option<PathBuf>,
    /// Version to read; `None` = the newest release.
    pub version: Option<String>,
}

impl Default for OwnAssets {
    fn default() -> Self {
        Self {
            enabled: true,
            folder: None,
            version: None,
        }
    }
}

impl OwnAssets {
    /// The folder to read: the configured one, else the first usual place that
    /// has installed versions.
    #[must_use]
    pub fn resolve_folder(&self) -> Option<PathBuf> {
        self.folder.clone().or_else(|| {
            assets::local_install::default_dirs()
                .into_iter()
                .find(|d| assets::local_install::has_versions(d))
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            offline_name: None,
            quality: QualityProfile::Default,
            render_distance: None,
            far_view: 128,
            gpu: GpuPreference::default(),
            max_fps: 0,
            vsync: true,
            show_fps: false,
            smooth_lighting: None,
            mouse_sensitivity: 2.0,
            fov_degrees: 70.0,
            autosave_seconds: 30,
            worker_threads: 0,
            own_assets: OwnAssets::default(),
            resource_packs: Vec::new(),
            shader_pack: None,
            shader_options: std::collections::BTreeMap::new(),
            servers: Vec::new(),
            language: crate::i18n::FALLBACK.to_owned(),
        }
    }
}

impl Settings {
    /// Reads `path`. A missing file gives the defaults; a damaged one gives
    /// the defaults and the parse error (the caller shows it, the old file is
    /// overwritten on the next save).
    #[must_use]
    pub fn load(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Err(_) => (Self::default(), None),
            Ok(text) => match toml::from_str(&text) {
                Ok(s) => (s, None),
                Err(e) => (Self::default(), Some(format!("{}: {e}", path.display()))),
            },
        }
    }

    /// Writes `path` (through a temporary file, so a crash never leaves half a file).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    }

    /// The render settings in use: the quality profile's, with the slider's
    /// render distance, kept within `MIN_RENDER_DISTANCE..=MAX_RENDER_DISTANCE`.
    #[must_use]
    pub fn render(&self) -> RenderSettings {
        let mut rs = self.quality.settings();
        if let Some(d) = self.render_distance {
            rs.render_distance = d.clamp(MIN_RENDER_DISTANCE, MAX_RENDER_DISTANCE);
        }
        if let Some(on) = self.smooth_lighting {
            rs.smooth_light = on;
        }
        rs
    }

    /// `self` with what applies at once taken from `draft` (T1-30): the
    /// render distance and quality, far view, frame rate cap, vsync, FPS
    /// counter, smooth lighting, field of view and mouse. Packs, textures, the GPU and the
    /// rest stay: they apply when the settings screen is left, a world is
    /// opened, or the game restarts.
    #[must_use]
    pub fn with_live(&self, draft: &Settings) -> Settings {
        Settings {
            quality: draft.quality,
            render_distance: draft.render_distance,
            far_view: draft.far_view,
            max_fps: draft.max_fps,
            vsync: draft.vsync,
            show_fps: draft.show_fps,
            smooth_lighting: draft.smooth_lighting,
            fov_degrees: draft.fov_degrees,
            mouse_sensitivity: draft.mouse_sensitivity,
            ..self.clone()
        }
    }

    /// The settings that "Reset settings" restores: the defaults, keeping
    /// who the player is, the server list, packs and textures.
    #[must_use]
    pub fn reset(&self) -> Settings {
        Settings {
            offline_name: self.offline_name.clone(),
            servers: self.servers.clone(),
            resource_packs: self.resource_packs.clone(),
            shader_pack: self.shader_pack.clone(),
            shader_options: self.shader_options.clone(),
            own_assets: self.own_assets.clone(),
            gpu: self.gpu.clone(),
            ..Settings::default()
        }
    }

    /// Worker threads to start.
    #[must_use]
    pub fn threads(&self) -> usize {
        if self.worker_threads > 0 {
            self.worker_threads
        } else {
            default_threads(std::thread::available_parallelism().map_or(4, |n| n.get()))
        }
    }
}

/// Worker threads per pool on a machine with `cores` logical cores (T1-26).
///
/// Single-player runs two pools of this size, the client's (light,
/// meshing) and the embedded server's (generation), next to the main
/// thread, 2 region threads and the GPU driver. With `cores − 1` each
/// (7 + 7 on 8 cores) the OS preempted the main thread for tens to hundreds
/// of milliseconds while walking; with 3 + 3 the laptop's walk spikes over
/// 33 ms went from 92 to 18 (Vega 10) and from 29 to 2 (GTX 1660 Ti). So
/// two cores are left to the main thread and the driver and the rest is
/// split in half.
#[must_use]
pub fn default_threads(cores: usize) -> usize {
    (cores.saturating_sub(2) / 2).max(1)
}

/// The default per-user data directory (settings, worlds, caches).
#[must_use]
pub fn default_data_dir() -> PathBuf {
    // OPEN-QUESTION: 15 — the folder carries the working title until the game has a name.
    const APP: &str = "voxel-engine";
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA").map_or_else(|| PathBuf::from(APP), |p| p.join(APP))
    } else if cfg!(target_os = "macos") {
        env("HOME").map_or_else(
            || PathBuf::from(APP),
            |p| p.join("Library/Application Support").join(APP),
        )
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .map_or_else(|| PathBuf::from(APP), |p| p.join(APP))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_damaged_file() {
        let dir = std::env::temp_dir().join(format!("client-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("settings.toml");
        let mut s = Settings {
            offline_name: Some("dev_01".into()),
            quality: QualityProfile::High,
            ..Settings::default()
        };
        s.gpu.adapter_name = Some("vega".into());
        s.save(&path).expect("save");
        assert_eq!(Settings::load(&path), (s, None));
        std::fs::write(&path, "quality = 5").expect("write");
        let (d, err) = Settings::load(&path);
        assert_eq!(d, Settings::default());
        assert!(err.is_some());
        assert_eq!(
            Settings::load(&dir.join("missing.toml")),
            (Settings::default(), None)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn default_threads_leave_two_cores_and_split_the_rest() {
        assert_eq!(default_threads(1), 1);
        assert_eq!(default_threads(4), 1);
        assert_eq!(default_threads(8), 3, "the laptop's A/B run");
        assert_eq!(default_threads(12), 5);
        assert_eq!(default_threads(16), 7);
    }

    #[test]
    fn slider_overrides_the_profile_distance_within_bounds() {
        let mut s = Settings {
            quality: QualityProfile::High,
            ..Settings::default()
        };
        assert_eq!(s.render().render_distance, 16);
        s.render_distance = Some(10);
        assert_eq!(s.render().render_distance, 10);
        assert_eq!(
            s.render().fog_start,
            QualityProfile::High.settings().fog_start
        );
        s.render_distance = Some(2);
        assert_eq!(s.render().render_distance, MIN_RENDER_DISTANCE);
        s.render_distance = Some(99);
        assert_eq!(s.render().render_distance, MAX_RENDER_DISTANCE);
        // Only the live part is taken from a draft.
        let mut draft = s.clone();
        draft.fov_degrees = 90.0;
        draft.resource_packs = vec!["x".into()];
        let live = Settings::default().with_live(&draft);
        assert_eq!(live.fov_degrees, 90.0);
        assert!(live.resource_packs.is_empty());
        // A file from before the slider keeps its profile's distance.
        let old: Settings = toml::from_str("quality = \"ultra\"").expect("parse");
        assert_eq!(old.render().render_distance, 24);
    }
}
