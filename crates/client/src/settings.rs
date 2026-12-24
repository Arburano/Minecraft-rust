//! Client settings, persisted as `settings.toml` in the data directory.

use render::graph::{PackSetting, PackSettings};
use std::path::{Path, PathBuf};

use render::selection::GpuPreference;
use render::ssao::SsaoQuality;
use render::terrain::profiles::{
    MAX_RENDER_DISTANCE, MIN_RENDER_DISTANCE, QualityProfile, RenderSettings,
};
use serde::{Deserialize, Serialize};

/// Screen-space ambient occlusion (T1-63).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScreenAo {
    /// Not run; the image is as without the feature.
    #[default]
    Off,
    /// The fewest samples.
    Low,
    /// Between the two.
    Medium,
    /// The most samples.
    High,
}

impl ScreenAo {
    /// The pass's quality; `None`: off.
    #[must_use]
    pub const fn quality(self) -> Option<SsaoQuality> {
        match self {
            Self::Off => None,
            Self::Low => Some(SsaoQuality::Low),
            Self::Medium => Some(SsaoQuality::Medium),
            Self::High => Some(SsaoQuality::High),
        }
    }
}

/// How the far height tiles are chosen (T1-61).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FarDetail {
    /// By rings of distance.
    #[default]
    Rings,
    /// By size on screen: coarser than [`Self::Normal`].
    Low,
    /// By size on screen: about the rings' sample spacing at 1080p, 70°.
    Normal,
    /// By size on screen: finer than [`Self::Normal`].
    High,
}

impl FarDetail {
    /// The selection rule for a window `height_px` pixels high with the
    /// vertical field of view `fov_degrees`; `None`: the rings.
    #[must_use]
    pub fn detail(self, height_px: u32, fov_degrees: f32) -> Option<lod::traversal::Detail> {
        let node_px = match self {
            Self::Rings => return None,
            Self::Low => 768.0,
            Self::Normal => 512.0,
            Self::High => 384.0,
        };
        let half = (fov_degrees.to_radians() / 2.0).tan().max(0.01);
        Some(lod::traversal::Detail {
            focal_px: height_px as f32 / (2.0 * half),
            node_px,
        })
    }
}

/// How dynamic light is drawn (T1-54, `docs/architecture/lighting.md`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DynamicLightQuality {
    /// None, except light that is a mechanic (drawn cheaply).
    Off,
    /// Without smooth falloff and interpolation.
    Cheap,
    /// Smooth falloff, following the source between ticks.
    #[default]
    Smooth,
}

/// The "Dynamic light" page. Light that is a mechanic has no switch: it is
/// always drawn, cheaply when the quality is off.
// OPEN-QUESTION: 25
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DynamicLight {
    /// Cost and look of every dynamic light.
    pub quality: DynamicLightQuality,
    /// Light from items held in the hand, such as torches.
    pub held: bool,
    /// Light from worn items, such as helmets with lamps.
    pub worn: bool,
    /// Light from lanterns and dropped items.
    pub dropped: bool,
    /// Light from mobs that glow for looks only.
    pub decorative_mobs: bool,
}

impl Default for DynamicLight {
    fn default() -> Self {
        Self {
            quality: DynamicLightQuality::Smooth,
            held: true,
            worn: true,
            dropped: true,
            decorative_mobs: true,
        }
    }
}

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
    /// Voxel far view (T1-59): the squares around the player are drawn
    /// from voxel sections (hills, overhangs, cave mouths) over the height
    /// tiles; off, the tiles are shown everywhere.
    pub voxel_lod: bool,
    /// How the far height tiles are chosen (T1-61).
    pub far_detail: FarDetail,
    /// Block textures in the far view (T1-44); off until its look is checked.
    pub far_textures: bool,
    /// GPU and backend override (T1-05).
    pub gpu: GpuPreference,
    /// Frame rate cap (T1-30); 0 = unlimited.
    pub max_fps: u32,
    /// Wait for the display's refresh (no tearing; caps the frame rate at
    /// the refresh rate).
    pub vsync: bool,
    /// Frames per second in the corner of the screen.
    pub show_fps: bool,
    /// Smooth light (T1-36); `None` = the quality profile's (off on Low).
    pub smooth_lighting: Option<bool>,
    /// Ambient occlusion (T1-48); `None` = the quality profile's (off on Low).
    pub ambient_occlusion: Option<bool>,
    /// Screen-space ambient occlusion (T1-63); off until its look is checked.
    pub ssao: ScreenAo,
    /// Texture filtering: mip levels blended by distance (T1-50); `None` =
    /// the quality profile's (off on Low).
    pub texture_filtering: Option<bool>,
    /// Distance fog at the edge of the loaded terrain (T1-48).
    pub fog: bool,
    /// See-through, blended water (T1-50); off draws it solid (cheaper).
    pub translucent_water: bool,
    /// Sun shadows of a version 2 shader pack (T1-53, ADR-0021).
    pub shadows: bool,
    /// A shader pack's anti-aliasing (T1-53).
    pub anti_aliasing: bool,
    /// A shader pack's blur effects: motion blur, depth of field, bloom (T1-53).
    pub blur: bool,
    /// A shader pack's light rays (T1-53).
    pub light_rays: bool,
    /// Light from held, worn and dropped sources and mobs (T1-54).
    pub dynamic_light: DynamicLight,
    /// Grass and leaves colored by biome (T1-56); off: one color.
    pub biome_colors: bool,
    /// The zoom eases in and out (T1-56); off: it jumps.
    pub smooth_zoom: bool,
    /// Brightness `0..=1` (T1-48): lifts dark places; 0 = the plain light curve.
    pub brightness: f32,
    /// Gamma of the finished image (T1-55), shader packs included; 1 = as
    /// rendered.
    pub gamma: f32,
    /// Borderless fullscreen (T1-48; F11 toggles it too).
    pub fullscreen: bool,
    /// Size of the menus and the HUD, × (T1-48).
    pub gui_scale: f32,
    /// Size of the HUD on top of the GUI scale, × (T1-48).
    pub hud_scale: f32,
    /// Main-thread loading time per frame in milliseconds (T1-48): more
    /// loads faster, less keeps the frame time steadier.
    pub load_budget_ms: f32,
    /// GPU upload per frame in MiB (T1-50): mesh batches and light nearest
    /// the player first, the rest the next frame; 0 = everything at once.
    pub upload_budget_mib: f32,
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
            voxel_lod: true,
            far_detail: FarDetail::Rings,
            far_textures: false,
            gpu: GpuPreference::default(),
            max_fps: 0,
            vsync: true,
            show_fps: false,
            smooth_lighting: None,
            ambient_occlusion: None,
            ssao: ScreenAo::Off,
            texture_filtering: None,
            fog: true,
            translucent_water: true,
            shadows: true,
            anti_aliasing: true,
            blur: true,
            light_rays: true,
            dynamic_light: DynamicLight::default(),
            biome_colors: true,
            smooth_zoom: true,
            brightness: 0.0,
            gamma: 1.0,
            fullscreen: false,
            gui_scale: 1.0,
            hud_scale: 1.0,
            load_budget_ms: 2.0,
            upload_budget_mib: 4.0,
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
        if let Some(on) = self.ambient_occlusion {
            rs.ambient_occlusion = on;
        }
        if let Some(on) = self.texture_filtering {
            rs.mipmaps = on;
        }
        rs.fog = self.fog;
        rs.translucent_water = self.translucent_water;
        rs.brightness = self.brightness.clamp(0.0, 1.0);
        rs
    }

    /// `self` with what applies at once taken from `draft` (T1-30): the
    /// render distance and quality, far view, voxel far view, frame rate
    /// cap, vsync, FPS counter, smooth lighting, ambient occlusion, fog,
    /// brightness, fullscreen, GUI and HUD scale, loading time, field of
    /// view and mouse. Packs, textures, the GPU, worker threads and the
    /// rest stay: they apply when the settings screen is left, a world is
    /// opened, or the game restarts.
    #[must_use]
    pub fn with_live(&self, draft: &Settings) -> Settings {
        Settings {
            quality: draft.quality,
            render_distance: draft.render_distance,
            far_view: draft.far_view,
            voxel_lod: draft.voxel_lod,
            far_detail: draft.far_detail,
            far_textures: draft.far_textures,
            max_fps: draft.max_fps,
            vsync: draft.vsync,
            show_fps: draft.show_fps,
            smooth_lighting: draft.smooth_lighting,
            ambient_occlusion: draft.ambient_occlusion,
            ssao: draft.ssao,
            texture_filtering: draft.texture_filtering,
            fog: draft.fog,
            translucent_water: draft.translucent_water,
            shadows: draft.shadows,
            anti_aliasing: draft.anti_aliasing,
            blur: draft.blur,
            light_rays: draft.light_rays,
            dynamic_light: draft.dynamic_light,
            biome_colors: draft.biome_colors,
            smooth_zoom: draft.smooth_zoom,
            brightness: draft.brightness,
            gamma: draft.gamma,
            fullscreen: draft.fullscreen,
            gui_scale: draft.gui_scale,
            hud_scale: draft.hud_scale,
            load_budget_ms: draft.load_budget_ms,
            upload_budget_mib: draft.upload_budget_mib,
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

    /// The engine settings a shader pack's passes follow (ADR-0021).
    #[must_use]
    pub fn pack_settings(&self) -> PackSettings {
        PackSettings::ALL
            .with(
                PackSetting::DynamicLight,
                self.dynamic_light.quality != DynamicLightQuality::Off,
            )
            .with(PackSetting::Shadows, self.shadows)
            .with(PackSetting::AntiAliasing, self.anti_aliasing)
            .with(PackSetting::Blur, self.blur)
            .with(PackSetting::LightRays, self.light_rays)
    }

    /// The graphics preset these settings match; `None` = custom (T1-48).
    #[must_use]
    pub fn preset(&self) -> Option<GraphicsPreset> {
        GraphicsPreset::ALL
            .into_iter()
            .find(|p| p.apply(self) == *self)
    }

    /// GPU upload bytes per frame (T1-50); `None` = unlimited.
    #[must_use]
    pub fn upload_budget(&self) -> Option<usize> {
        let mib = self
            .upload_budget_mib
            .clamp(UPLOAD_BUDGET_MIB.0, UPLOAD_BUDGET_MIB.1);
        (mib > 0.0).then(|| (f64::from(mib) * f64::from(1u32 << 20)) as usize)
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

/// GUI scale range, × (T1-48).
pub const GUI_SCALE: (f32, f32) = (0.5, 2.0);
/// HUD scale range on top of the GUI scale, × (T1-48).
pub const HUD_SCALE: (f32, f32) = (0.5, 2.0);
/// Loading time per frame range, ms (T1-48).
pub const LOAD_BUDGET_MS: (f32, f32) = (0.5, 8.0);
/// GPU upload per frame range, MiB (T1-50; 0 = unlimited).
pub const UPLOAD_BUDGET_MIB: (f32, f32) = (0.0, 16.0);

/// A named set of the quality and performance settings (T1-48). A preset
/// sets the quality profile, the far view and the loading time, and gives
/// render distance, smooth lighting and ambient occlusion back to the
/// profile; display options stay as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphicsPreset {
    /// Everything optional off: the Low profile (8 chunks, no smooth
    /// lighting, no occlusion), no far view, a shader pack's optional
    /// effects off (the pack stays), 1 ms of loading per frame.
    WeakPc,
    /// The Low profile with a short far view.
    Low,
    /// The Default profile (the game's defaults).
    Medium,
    /// The High profile, far view 256 chunks.
    High,
    /// The Ultra profile, far view 512 chunks.
    Ultra,
}

impl GraphicsPreset {
    /// All presets, cheapest first.
    pub const ALL: [Self; 5] = [
        Self::WeakPc,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Ultra,
    ];

    /// The string-table key of the preset's name.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::WeakPc => "settings.preset.weak_pc",
            Self::Low => "settings.preset.low",
            Self::Medium => "settings.preset.medium",
            Self::High => "settings.preset.high",
            Self::Ultra => "settings.preset.ultra",
        }
    }

    /// `settings` with this preset's values.
    #[must_use]
    pub fn apply(self, settings: &Settings) -> Settings {
        let (quality, far_view, load_budget_ms, upload_budget_mib) = match self {
            Self::WeakPc => (QualityProfile::Low, 0, 1.0, 1.0),
            Self::Low => (QualityProfile::Low, 64, 2.0, 4.0),
            Self::Medium => (QualityProfile::Default, 128, 2.0, 4.0),
            Self::High => (QualityProfile::High, 256, 2.0, 4.0),
            Self::Ultra => (QualityProfile::Ultra, 512, 2.0, 4.0),
        };
        let effects = self != Self::WeakPc;
        Settings {
            quality,
            shadows: effects,
            anti_aliasing: effects,
            blur: effects,
            light_rays: effects,
            dynamic_light: DynamicLight {
                quality: if effects {
                    DynamicLightQuality::Smooth
                } else {
                    DynamicLightQuality::Off
                },
                ..DynamicLight::default()
            },
            biome_colors: effects,
            smooth_zoom: effects,
            render_distance: None,
            far_view,
            smooth_lighting: None,
            ambient_occlusion: None,
            // Off in every preset until the look check (T1-63).
            ssao: ScreenAo::Off,
            texture_filtering: None,
            fog: true,
            translucent_water: self != Self::WeakPc,
            // Off in every preset until the look check (T1-44).
            far_textures: false,
            voxel_lod: self != Self::WeakPc,
            load_budget_ms,
            upload_budget_mib,
            ..settings.clone()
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

    /// T1-61: the default keeps the rings; the other levels select by size
    /// on screen, finer in this order, and survive the settings file.
    /// T1-55: gamma is neutral by default and survives the settings file.
    /// T1-54: Weak PC turns dynamic light off, packs follow the quality, and
    /// the page survives the settings file.
    /// T1-56: Weak PC turns every look-only switch off.
    #[test]
    fn weak_pc_turns_every_look_only_switch_off() {
        let all = Settings {
            far_textures: true,
            ssao: ScreenAo::High,
            ..Settings::default()
        };
        let weak = GraphicsPreset::WeakPc.apply(&all);
        let render = weak.render();
        assert!(!render.smooth_light && !render.ambient_occlusion);
        assert_eq!(weak.ssao, ScreenAo::Off);
        assert!(!weak.shadows && !weak.anti_aliasing && !weak.blur && !weak.light_rays);
        assert!(!weak.translucent_water && !weak.voxel_lod && !weak.far_textures);
        assert!(!weak.biome_colors && !weak.smooth_zoom);
        assert_eq!(weak.dynamic_light.quality, DynamicLightQuality::Off);
        let medium = GraphicsPreset::Medium.apply(&weak);
        assert!(medium.biome_colors && medium.smooth_zoom);
        assert!(!Settings::default().with_live(&weak).biome_colors);
    }

    #[test]
    fn dynamic_light_follows_presets_and_packs() {
        let d = Settings::default();
        assert!(d.pack_settings().on(PackSetting::DynamicLight));
        let weak = GraphicsPreset::WeakPc.apply(&d);
        assert_eq!(weak.dynamic_light.quality, DynamicLightQuality::Off);
        assert!(!weak.pack_settings().on(PackSetting::DynamicLight));
        assert_eq!(d.with_live(&weak).dynamic_light, weak.dynamic_light);
        let text = toml::to_string(&weak).expect("write");
        let back: Settings = toml::from_str(&text).expect("read");
        assert_eq!(back.dynamic_light, weak.dynamic_light);
        let part: Settings = toml::from_str("[dynamic_light]\nheld = false").expect("part");
        assert!(!part.dynamic_light.held && part.dynamic_light.worn);
    }

    #[test]
    fn gamma_is_neutral_by_default() {
        let d = Settings::default();
        assert!(!render::gamma::changes_image(d.gamma));
        let s = Settings { gamma: 1.3, ..d };
        assert!(render::gamma::changes_image(s.gamma));
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("write")).expect("read");
        assert!((back.gamma - 1.3).abs() < 1e-6);
        assert!((Settings::default().with_live(&s).gamma - 1.3).abs() < 1e-6);
        let old: Settings = toml::from_str("far_view = 64").expect("old file");
        assert!((old.gamma - 1.0).abs() < 1e-6);
    }

    #[test]
    fn far_detail_levels_and_their_rule() {
        let d = Settings::default();
        assert_eq!(d.far_detail.detail(1080, 70.0), None);
        let px: Vec<f32> = [FarDetail::Low, FarDetail::Normal, FarDetail::High]
            .iter()
            .map(|v| v.detail(1080, 70.0).expect("selects").node_px)
            .collect();
        assert!(px[0] > px[1] && px[1] > px[2]);
        let normal = FarDetail::Normal.detail(1080, 70.0).expect("selects");
        assert!((normal.focal_px - 771.2).abs() < 0.5);
        let s = Settings {
            far_detail: FarDetail::High,
            ..d
        };
        let text = toml::to_string(&s).expect("write");
        let back: Settings = toml::from_str(&text).expect("read");
        assert_eq!(back.far_detail, FarDetail::High);
        assert_eq!(
            Settings::default().with_live(&s).far_detail,
            FarDetail::High
        );
    }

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
    fn presets_set_quality_and_custom_is_detected() {
        // The defaults are the Medium preset.
        assert_eq!(Settings::default().preset(), Some(GraphicsPreset::Medium));
        for p in GraphicsPreset::ALL {
            let s = p.apply(&Settings::default());
            assert_eq!(s.preset(), Some(p));
            // Display options are not part of a preset.
            assert_eq!(s.fov_degrees, Settings::default().fov_degrees);
        }
        // Weak PC: everything optional off.
        let weak = GraphicsPreset::WeakPc.apply(&Settings::default()).render();
        assert!(!weak.smooth_light && !weak.ambient_occlusion);
        assert!(!weak.mipmaps, "Weak PC: no texture filtering");
        let with_pack = Settings {
            shader_pack: Some("x".into()),
            ..Settings::default()
        };
        let weak_pack = GraphicsPreset::WeakPc.apply(&with_pack);
        assert_eq!(
            weak_pack.shader_pack, with_pack.shader_pack,
            "the pack stays"
        );
        let off = weak_pack.pack_settings();
        assert!(!off.on(PackSetting::Shadows) && !off.on(PackSetting::AntiAliasing));
        assert!(!off.on(PackSetting::Blur) && !off.on(PackSetting::LightRays));
        assert_eq!(with_pack.pack_settings(), PackSettings::ALL);
        assert_eq!(
            with_pack.with_live(&weak_pack).pack_settings(),
            off,
            "apply at once"
        );
        assert_eq!(weak.render_distance, MIN_RENDER_DISTANCE);
        assert_eq!(
            GraphicsPreset::WeakPc.apply(&Settings::default()).far_view,
            0
        );
        assert!(!GraphicsPreset::WeakPc.apply(&Settings::default()).voxel_lod);
        // The voxel far view follows the preset until switched (T1-59), and
        // a switch in the settings screen applies at once.
        let mut s = GraphicsPreset::High.apply(&Settings::default());
        assert!(s.voxel_lod);
        s.voxel_lod = false;
        assert_eq!(s.preset(), None);
        assert!(s.with_live(&GraphicsPreset::High.apply(&s)).voxel_lod);
        assert!(!s.with_live(&GraphicsPreset::WeakPc.apply(&s)).voxel_lod);
        // One changed option makes it custom; a display option does not.
        let mut s = GraphicsPreset::High.apply(&Settings::default());
        s.brightness = 0.5;
        assert_eq!(s.preset(), Some(GraphicsPreset::High));
        s.ambient_occlusion = Some(false);
        assert_eq!(s.preset(), None);
        let mut ssao = GraphicsPreset::High.apply(&Settings::default());
        ssao.ssao = ScreenAo::Medium;
        assert_eq!(ssao.preset(), None);
        assert_eq!(Settings::default().with_live(&ssao).ssao, ScreenAo::Medium);
        assert_eq!(GraphicsPreset::WeakPc.apply(&ssao).ssao.quality(), None);
        assert!(!s.render().ambient_occlusion && s.render().smooth_light);
        // Texture filtering follows the profile until changed (T1-50).
        assert!(s.render().mipmaps);
        s.texture_filtering = Some(false);
        assert!(!s.render().mipmaps);
        // Fog and brightness reach the render settings.
        s.fog = false;
        s.brightness = 3.0;
        assert!(!s.render().fog);
        assert_eq!(s.render().brightness, 1.0);
        // A file from before T1-48 keeps its values and gets the new defaults.
        let old: Settings = toml::from_str("quality = \"high\"\nfar_view = 256").expect("parse");
        assert_eq!(old.preset(), Some(GraphicsPreset::High));
        assert_eq!(old.gui_scale, 1.0);
        assert!(old.voxel_lod);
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
