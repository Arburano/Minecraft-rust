//! Menu screens (the in-game launcher, ADR-0010) and the in-game overlay.

use render::gamma::{MAX_GAMMA, MIN_GAMMA};
use std::path::PathBuf;

use auth::Identity;
use client::packs::{self, ShaderPack};
use client::settings::{
    DynamicLightQuality, FarDetail, GUI_SCALE, GraphicsPreset, HUD_SCALE, LOAD_BUDGET_MS, ScreenAo,
    Settings, UPLOAD_BUDGET_MIB, default_threads,
};
use client::worlds::{self, WorldInfo};
use egui::{Align, Color32, Layout, RichText, Ui};
use render::selection::{BackendKind, PowerPreference};
use render::terrain::profiles::{MAX_RENDER_DISTANCE, MIN_RENDER_DISTANCE};

/// Window title and menu heading.
// OPEN-QUESTION: 15 — the game has no name yet; a neutral working title.
pub const TITLE: &str = "Voxel Engine (working title)";

/// `docs/legal.md` rule 4.
pub const LEGAL_NOTICE: &str =
    "Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.";

/// Which menu screen is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// Title screen.
    Main,
    /// Single-player world list and creation.
    Worlds,
    /// Settings.
    Settings,
    /// Getting a server's mods before joining it (T3-07).
    ModSync,
    /// About and the legal notice.
    About,
    /// Multiplayer: direct connect, the server list, LAN servers (T2-08).
    Multiplayer,
    /// Test mode (T1-66): a scenario, its speed and duration.
    TestMode,
}

/// What the player asked for.
pub enum MenuAction {
    /// Nothing.
    None,
    /// Open a world.
    Play(PathBuf),
    /// Join a server (`host[:port]`).
    Join(String),
    /// The player agreed to install a server's mods (T3-07).
    InstallMods,
    /// The player left the mod sync screen (T3-07): stop it.
    CancelModSync,
    /// The settings screen was left: save and apply everything (packs too).
    SaveSettings(Settings),
    /// A setting that applies at once changed (render distance, frame
    /// rate, …): apply it without saving ([`Settings::with_live`]).
    PreviewSettings(Settings),
    /// Start a test-mode run of this scenario (T1-66), overrides applied.
    Test(Box<client::scenario::Scenario>),
    /// Leave the game.
    Quit,
}

/// GPU cost of the applied version 2 shader pack, shown on its settings tab
/// (ADR-0015, decision 5).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackGpu {
    /// The applied pack's id.
    pub pack: String,
    /// Stage name and GPU milliseconds of the last measured frame.
    pub stages: Vec<(&'static str, f32)>,
    /// The frames stay over the GPU budget.
    pub over_budget: bool,
}

/// What the mod sync screen shows (T3-07).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ModSyncView {
    /// Asking the server for its mods.
    #[default]
    Checking,
    /// Publishers the player has not agreed to yet.
    Confirm {
        /// Each new publisher's fingerprint with its mods (`id version`).
        publishers: Vec<(String, Vec<String>)>,
        /// Bytes to download.
        download: u64,
    },
    /// Downloading and checking.
    Downloading {
        /// Bytes received.
        done: u64,
        /// Bytes to receive.
        total: u64,
    },
    /// Why the server's mods cannot be used.
    Failed(String),
}

/// Menu state.
pub struct Menu {
    /// The mod sync screen's content.
    pub mod_sync: ModSyncView,
    /// Open screen.
    pub screen: Screen,
    worlds_root: PathBuf,
    worlds: Vec<(PathBuf, WorldInfo)>,
    new_name: String,
    new_seed: String,
    /// Game mode of a new world (T1-58).
    new_mode: sim::inventory::GameMode,
    draft: Settings,
    name: String,
    confirm_delete: Option<PathBuf>,
    /// A message shown on the next screen (errors, notices).
    pub message: Option<String>,
    /// GPU line for the settings and about screens.
    pub gpu_line: String,
    /// GPUs found at startup, for the settings' GPU list (T1-32).
    pub gpu_names: Vec<String>,
    /// Menu languages the build's mods have tables for (T1-40).
    pub languages: Vec<String>,
    /// The menu strings in the chosen language (T1-40).
    strings: std::sync::Arc<client::i18n::Strings>,
    packs_root: PathBuf,
    shader_cache: Option<(String, Result<ShaderPack, String>)>,
    /// Measured cost of the running pack (`None`: none or no timestamps).
    pub pack_gpu: Option<PackGpu>,
    /// The settings screen was opened from the pause screen.
    settings_from_game: bool,
    /// The open settings tab.
    tab: SettingsTab,
    /// The settings search text (T1-48); not empty: the results replace the tab.
    search: String,
    /// The GUI scale while its slider is dragged (applied on release).
    scale_drag: Option<f32>,
    /// The render distance while its slider is dragged (applied on release:
    /// each change reloads columns).
    distance_drag: Option<u32>,
    direct: String,
    add_name: String,
    add_address: String,
    lan: Option<client::lan::LanListener>,
    look: Look,
    /// Builds a new world can be made with (`id`, name), and the choice.
    builds: Vec<(String, String)>,
    new_build: String,
    /// The build's test-mode scenarios (T1-66), the chosen one and the
    /// speed and seconds typed for it.
    pub scenarios: Vec<client::scenario::Scenario>,
    test_choice: usize,
    test_speed: f64,
    test_seconds: f64,
}

/// How the build wants the menu to look (T1-27).
struct Look {
    title: String,
    accent: Color32,
    background: Option<PathBuf>,
    /// The background, once loaded (`Err`: could not be read, not retried).
    texture: Option<Result<egui::TextureHandle, ()>>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            title: TITLE.to_owned(),
            accent: Color32::WHITE,
            background: None,
            texture: None,
        }
    }
}

/// Largest menu background side, in pixels.
const MAX_BACKGROUND: u32 = 4096;

/// Reads a PNG into an egui image (RGBA8; at most [`MAX_BACKGROUND`] a side).
fn read_background(path: &std::path::Path) -> Option<egui::ColorImage> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || w > MAX_BACKGROUND || h > MAX_BACKGROUND {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let channels = info.color_type.samples();
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for px in buf.chunks_exact(channels).take((w * h) as usize) {
        rgba.extend_from_slice(&match channels {
            1 => [px[0], px[0], px[0], 255],
            2 => [px[0], px[0], px[0], px[1]],
            3 => [px[0], px[1], px[2], 255],
            _ => [px[0], px[1], px[2], px[3]],
        });
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &rgba,
    ))
}

impl Menu {
    /// Takes the build's title, accent, background and default world name
    /// (T1-27); without them the menu keeps its own look.
    pub fn set_build(&mut self, p: &world::modset::Presentation) {
        self.look = Look {
            title: p.title.clone().unwrap_or_else(|| TITLE.to_owned()),
            accent: p
                .accent
                .map_or(Color32::WHITE, |[r, g, b]| Color32::from_rgb(r, g, b)),
            background: p.menu_background.clone(),
            texture: None,
        };
        if let Some(n) = &p.default_world_name {
            self.new_name.clone_from(n);
        }
    }

    /// The builds offered for new worlds, `default` chosen first (T1-17).
    pub fn set_builds(&mut self, builds: Vec<(String, String)>, default: &str) {
        self.builds = builds;
        default.clone_into(&mut self.new_build);
    }

    /// Uses `strings` for every menu text from now on (T1-40).
    pub fn set_strings(&mut self, strings: client::i18n::Strings) {
        self.strings = std::sync::Arc::new(strings);
    }

    /// The menu strings in the chosen language.
    #[must_use]
    pub fn strings(&self) -> &client::i18n::Strings {
        &self.strings
    }

    /// The title the build gives the game.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.look.title
    }

    /// A menu over the worlds in `worlds_root`.
    #[must_use]
    pub fn new(worlds_root: PathBuf, settings: &Settings) -> Self {
        let packs_root = worlds_root
            .parent()
            .map_or_else(PathBuf::new, PathBuf::from);
        Self {
            packs_root,
            shader_cache: None,
            pack_gpu: None,
            settings_from_game: false,
            tab: SettingsTab::Graphics,
            search: String::new(),
            scale_drag: None,
            distance_drag: None,
            mod_sync: ModSyncView::default(),
            screen: Screen::Main,
            worlds: worlds::list(&worlds_root),
            worlds_root,
            new_name: "New world".into(),
            new_seed: String::new(),
            new_mode: sim::inventory::GameMode::Survival,
            draft: settings.clone(),
            name: settings.offline_name.clone().unwrap_or_default(),
            confirm_delete: None,
            message: None,
            gpu_line: String::new(),
            gpu_names: Vec::new(),
            languages: vec![client::i18n::FALLBACK.to_owned()],
            strings: std::sync::Arc::default(),
            direct: String::new(),
            add_name: String::new(),
            add_address: String::new(),
            lan: None,
            look: Look::default(),
            builds: Vec::new(),
            new_build: String::new(),
            scenarios: Vec::new(),
            test_choice: 0,
            test_speed: 0.0,
            test_seconds: 0.0,
        }
    }

    /// The offline identity typed on the title screen, if valid.
    #[must_use]
    pub fn identity(&self) -> Option<Identity> {
        Identity::offline(self.name.trim()).ok()
    }

    /// Re-reads the world list (after playing).
    pub fn refresh(&mut self) {
        self.worlds = worlds::list(&self.worlds_root);
    }

    /// Draws the open screen.
    pub fn show(&mut self, ui: &mut Ui, settings: &Settings) -> MenuAction {
        let mut action = MenuAction::None;
        if self.look.texture.is_none()
            && let Some(path) = &self.look.background
        {
            self.look.texture = Some(
                read_background(path)
                    .map(|img| {
                        ui.ctx()
                            .load_texture("menu-background", img, Default::default())
                    })
                    .ok_or(()),
            );
        }
        let background = match &self.look.texture {
            Some(Ok(t)) => Some(t.id()),
            _ => None,
        };
        let (title, accent) = (self.look.title.clone(), self.look.accent);
        // Over the game: the world stays visible behind a dark veil, centred.
        if self.in_game_screen() {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let rect = ui.max_rect();
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(110));
                ui.vertical_centered(|ui| {
                    ui.add_space((rect.height() / 2.0 - 240.0).max(8.0));
                    action = self.settings_screen(ui, settings);
                });
            });
            return action;
        }
        egui::CentralPanel::default_margins()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(24, 28, 36)))
            .show(ui, |ui| {
                if let Some(id) = background {
                    // Darkened, so the menu stays readable.
                    ui.painter().image(
                        id,
                        ui.max_rect(),
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::from_gray(110),
                    );
                }
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.heading(RichText::new(title).size(30.0).strong().color(accent));
                    ui.add_space(24.0);
                    if let Some(m) = &self.message {
                        ui.colored_label(Color32::from_rgb(255, 200, 120), m);
                        ui.add_space(8.0);
                    }
                    action = match self.screen {
                        Screen::Main => self.main(ui, settings),
                        Screen::Worlds => self.worlds_screen(ui),
                        Screen::Settings => self.settings_screen(ui, settings),
                        Screen::About => self.about(ui),
                        Screen::Multiplayer => self.multiplayer(ui, settings),
                        Screen::ModSync => self.mod_sync_screen(ui),
                        Screen::TestMode => self.test_mode(ui),
                    };
                });
            });
        action
    }

    fn main(&mut self, ui: &mut Ui, settings: &Settings) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);

        let button = |ui: &mut Ui, text: &str| {
            ui.add_sized([260.0, 36.0], egui::Button::new(text))
                .clicked()
        };
        ui.label(t.get("main.offline_name"));
        ui.add_sized([260.0, 24.0], egui::TextEdit::singleline(&mut self.name));
        let valid = self.identity().is_some();
        if !valid {
            ui.small(t.get("main.name_rule"));
        }
        ui.add_space(12.0);
        let mut action = MenuAction::None;
        // A client built without the embedded server (no `singleplayer`
        // feature, T2-11) only joins servers.
        if client::embedded::AVAILABLE
            && ui
                .add_enabled_ui(valid, |ui| button(ui, t.get("menu.singleplayer")))
                .inner
        {
            self.refresh();
            self.message = None;
            self.screen = Screen::Worlds;
            if settings.offline_name.as_deref() != Some(self.name.trim()) {
                let mut s = settings.clone();
                s.offline_name = Some(self.name.trim().to_owned());
                self.draft = s.clone();
                action = MenuAction::SaveSettings(s);
            }
        }
        if ui
            .add_enabled_ui(valid, |ui| button(ui, t.get("menu.multiplayer")))
            .inner
        {
            self.message = None;
            self.screen = Screen::Multiplayer;
            // Listening for LAN servers only while this screen is open.
            self.lan = client::lan::LanListener::start().ok();
            if settings.offline_name.as_deref() != Some(self.name.trim()) {
                let mut s = settings.clone();
                s.offline_name = Some(self.name.trim().to_owned());
                self.draft = s.clone();
                action = MenuAction::SaveSettings(s);
            }
        }
        if button(ui, t.get("menu.settings")) {
            self.draft = settings.clone();
            self.message = None;
            self.tab = SettingsTab::Graphics;
            self.shader_cache = None;
            self.screen = Screen::Settings;
        }
        if client::embedded::AVAILABLE
            && !self.scenarios.is_empty()
            && ui
                .add_enabled_ui(valid, |ui| button(ui, t.get("menu.test_mode")))
                .inner
        {
            self.message = None;
            self.choose_scenario(self.test_choice);
            self.screen = Screen::TestMode;
        }
        if button(ui, t.get("menu.about")) {
            self.screen = Screen::About;
        }
        if button(ui, t.get("menu.quit")) {
            return MenuAction::Quit;
        }
        ui.add_space(30.0);
        ui.small(LEGAL_NOTICE);
        action
    }

    fn multiplayer(&mut self, ui: &mut Ui, settings: &Settings) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);

        let mut action = MenuAction::None;
        ui.label(RichText::new(t.get("menu.multiplayer")).size(20.0));
        ui.small(t.get("mp.offline_note"));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(ui.available_width() / 2.0 - 220.0);
            ui.label(t.get("common.address"));
            ui.add_sized(
                [240.0, 22.0],
                egui::TextEdit::singleline(&mut self.direct).hint_text("host:47777"),
            );
            if ui.button(t.get("common.join")).clicked() {
                action = MenuAction::Join(self.direct.trim().to_owned());
            }
        });
        ui.add_space(12.0);
        ui.label(RichText::new(t.get("mp.servers")).size(18.0));
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("servers")
            .max_height(160.0)
            .show(ui, |ui| {
                if settings.servers.is_empty() {
                    ui.label(t.get("mp.no_servers"));
                }
                for (i, s) in settings.servers.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add_space(ui.available_width() / 2.0 - 220.0);
                        ui.label(RichText::new(&s.name).strong());
                        ui.small(&s.address);
                        if ui.button(t.get("common.join")).clicked() {
                            action = MenuAction::Join(s.address.clone());
                        }
                        if ui.button(t.get("common.remove")).clicked() {
                            remove = Some(i);
                        }
                    });
                }
            });
        egui::Grid::new("add_server").num_columns(2).show(ui, |ui| {
            ui.label(t.get("common.name"));
            ui.text_edit_singleline(&mut self.add_name);
            ui.end_row();
            ui.label(t.get("common.address"));
            ui.text_edit_singleline(&mut self.add_address);
            ui.end_row();
        });
        let mut add = false;
        if ui.button(t.get("mp.add_server")).clicked() {
            match client::lan::resolve(&self.add_address) {
                Ok(_) => add = true,
                Err(e) => self.message = Some(e),
            }
        }
        if add || remove.is_some() {
            let mut s = settings.clone();
            if let Some(i) = remove {
                s.servers.remove(i);
            }
            if add {
                let name = if self.add_name.trim().is_empty() {
                    self.add_address.trim().to_owned()
                } else {
                    self.add_name.trim().to_owned()
                };
                s.servers.push(client::settings::SavedServer {
                    name,
                    address: self.add_address.trim().to_owned(),
                });
                self.add_name.clear();
                self.add_address.clear();
            }
            self.draft = s.clone();
            action = MenuAction::SaveSettings(s);
        }
        ui.add_space(12.0);
        ui.label(RichText::new(t.get("mp.lan")).size(18.0));
        match self.lan.as_mut() {
            None => {
                ui.small(t.get("mp.lan_unavailable"));
            }
            Some(lan) => {
                lan.poll();
                let found = lan.servers();
                if found.is_empty() {
                    ui.small(t.get("mp.looking"));
                }
                for s in found {
                    ui.horizontal(|ui| {
                        ui.add_space(ui.available_width() / 2.0 - 220.0);
                        ui.label(RichText::new(&s.name).strong());
                        ui.small(s.addr.to_string());
                        if s.compatible {
                            if ui.button(t.get("common.join")).clicked() {
                                action = MenuAction::Join(s.addr.to_string());
                            }
                        } else {
                            ui.small(t.get("mp.other_version"));
                        }
                    });
                }
                // Keep listening while the screen is open.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
        ui.add_space(16.0);
        if ui.button(t.get("common.back")).clicked() {
            self.message = None;
            self.lan = None;
            self.screen = Screen::Main;
        }
        action
    }

    fn worlds_screen(&mut self, ui: &mut Ui) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);
        let mut deleted = false;

        let mut action = MenuAction::None;
        ui.label(RichText::new(t.get("menu.singleplayer")).size(20.0));
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                if self.worlds.is_empty() {
                    ui.label(t.get("worlds.none"));
                }
                for (dir, info) in &self.worlds {
                    ui.horizontal(|ui| {
                        ui.add_space(ui.available_width() / 2.0 - 230.0);
                        ui.label(RichText::new(&info.name).strong());
                        ui.small(t.fmt("worlds.seed", &[&info.seed]));
                        if let Some(b) = &info.build {
                            ui.small(t.fmt("worlds.build", &[b]));
                        }
                        if ui.button(t.get("worlds.play")).clicked() {
                            action = MenuAction::Play(dir.clone());
                        }
                        if self.confirm_delete.as_ref() == Some(dir) {
                            if ui.button(t.get("worlds.really_delete")).clicked() {
                                match worlds::delete(dir) {
                                    Ok(()) => {
                                        self.message = Some(t.fmt("worlds.deleted", &[&info.name]));
                                        deleted = true;
                                    }
                                    Err(e) => self.message = Some(e.to_string()),
                                }
                                self.confirm_delete = None;
                            }
                        } else if ui.button(t.get("worlds.delete")).clicked() {
                            self.confirm_delete = Some(dir.clone());
                        }
                    });
                }
            });
        if deleted {
            self.refresh();
        }
        ui.add_space(16.0);
        ui.label(RichText::new(t.get("worlds.new")).size(18.0));
        egui::Grid::new("new_world").num_columns(2).show(ui, |ui| {
            ui.label(t.get("common.name"));
            ui.text_edit_singleline(&mut self.new_name);
            ui.end_row();
            ui.label(t.get("worlds.seed_hint"));
            ui.text_edit_singleline(&mut self.new_seed);
            ui.end_row();
            ui.label(t.get("worlds.game_mode"));
            ui.horizontal(|ui| {
                for m in sim::inventory::GameMode::ALL {
                    let label = t.get(&format!("game_mode.{}", m.name())).to_owned();
                    ui.selectable_value(&mut self.new_mode, m, label);
                }
            });
            ui.end_row();
            if self.builds.len() > 1 {
                // The world keeps this build (its generator and content).
                ui.label(t.get("worlds.build_label"));
                let shown = self
                    .builds
                    .iter()
                    .find(|(id, _)| *id == self.new_build)
                    .map_or(self.new_build.clone(), |(_, name)| name.clone());
                egui::ComboBox::from_id_salt("new_world_build")
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for (id, name) in &self.builds {
                            ui.selectable_value(&mut self.new_build, id.clone(), name);
                        }
                    });
                ui.end_row();
            }
        });
        if ui.button(t.get("worlds.create")).clicked() {
            let seed = worlds::seed_from_text(&self.new_seed);
            let made = worlds::create(&self.worlds_root, &self.new_name, seed).and_then(|dir| {
                let mut info = WorldInfo::load(&dir)?;
                if !self.new_build.is_empty() {
                    info.build = Some(self.new_build.clone());
                }
                info.game_mode = Some(self.new_mode.name().to_owned());
                info.save(&dir)?;
                Ok(dir)
            });
            match made {
                Ok(dir) => action = MenuAction::Play(dir),
                Err(e) => self.message = Some(e.to_string()),
            }
        }
        ui.add_space(16.0);
        if ui.button(t.get("common.back")).clicked() {
            self.message = None;
            self.confirm_delete = None;
            self.screen = Screen::Main;
        }
        action
    }

    fn settings_screen(&mut self, ui: &mut Ui, settings: &Settings) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);

        const SIZE: egui::Vec2 = egui::vec2(780.0, 460.0);
        const SIDE: f32 = 180.0;
        let mut action = MenuAction::None;
        let mut leave = false;
        panel_frame().show(ui, |ui| {
            ui.set_min_size(SIZE);
            ui.set_max_size(SIZE);
            ui.horizontal_top(|ui| {
                // Tabs on the left, the screen's buttons at the bottom.
                ui.allocate_ui_with_layout(
                    egui::vec2(SIDE, SIZE.y),
                    Layout::top_down_justified(Align::Min),
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text(t.get("settings.search"))
                                .desired_width(SIDE),
                        );
                        ui.add_space(4.0);
                        for (tab, name) in SettingsTab::ALL {
                            let on = self.tab == tab && self.search.trim().is_empty();
                            if ui
                                .add_sized([SIDE, 28.0], egui::Button::selectable(on, t.get(name)))
                                .clicked()
                            {
                                self.tab = tab;
                                self.search.clear();
                            }
                        }
                        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                            if ui
                                .add_sized([SIDE, 28.0], egui::Button::new(t.get("common.back")))
                                .clicked()
                            {
                                leave = true;
                            }
                            if ui
                                .add_sized([SIDE, 28.0], egui::Button::new(t.get("settings.reset")))
                                .clicked()
                            {
                                self.draft = self.draft.reset();
                                self.distance_drag = None;
                            }
                            if ui
                                .add_sized(
                                    [SIDE, 28.0],
                                    egui::Button::new(t.get("settings.open_folder")),
                                )
                                .clicked()
                            {
                                open_folder(&self.packs_root);
                            }
                        });
                    },
                );
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt(("settings", self.tab, self.search.is_empty()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width() - 12.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| match self.tab {
                            _ if !self.search.trim().is_empty() => self.search_results(ui),
                            SettingsTab::Graphics => self.graphics_tab(ui),
                            SettingsTab::Advanced => self.advanced_tab(ui),
                            SettingsTab::DynamicLight => self.dynamic_light_tab(ui),
                            SettingsTab::Gpu => self.gpu_tab(ui),
                            SettingsTab::Controls => controls_tab(ui, &mut self.draft, &t),
                            SettingsTab::ResourcePacks => self.resource_packs_tab(ui),
                            SettingsTab::Shaders => self.shader_pack_tab(ui),
                            SettingsTab::Other => self.other_tab(ui),
                        });
                    });
            });
        });
        if leave {
            self.distance_drag = None;
            action = MenuAction::SaveSettings(self.draft.clone());
            self.screen = Screen::Main;
            self.settings_from_game = false;
        } else {
            let live = settings.with_live(&self.draft);
            if live != *settings {
                action = MenuAction::PreviewSettings(live);
            }
        }
        action
    }

    /// The simple graphics page (T1-48): the preset and the main quality
    /// options, then the display.
    fn graphics_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);
        ui.label(RichText::new(t.get("settings.quality_heading")).strong());
        for opt in [Opt::Preset, Opt::RenderDistance, Opt::FarView] {
            self.option(ui, opt);
        }
        ui.add_space(8.0);
        ui.label(RichText::new(t.get("settings.display_heading")).strong());
        for opt in [
            Opt::MaxFps,
            Opt::Vsync,
            Opt::Fullscreen,
            Opt::GuiScale,
            Opt::HudScale,
            Opt::Brightness,
            Opt::Gamma,
            Opt::Fov,
            Opt::ShowFps,
        ] {
            self.option(ui, opt);
        }
    }

    /// The advanced graphics page (T1-48): every costly feature with its
    /// cost and what it does.
    fn advanced_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);
        ui.small(t.get("settings.advanced_note"));
        ui.add_space(6.0);
        for opt in [
            Opt::SmoothLighting,
            Opt::AmbientOcclusion,
            Opt::ScreenAo,
            Opt::Fog,
            Opt::VoxelLod,
            Opt::FarDetail,
            Opt::FarTextures,
            Opt::BiomeColors,
            Opt::SmoothZoom,
            Opt::TranslucentWater,
            Opt::Shadows,
            Opt::AntiAliasing,
            Opt::Blur,
            Opt::LightRays,
            Opt::TextureFiltering,
            Opt::LoadBudget,
            Opt::UploadBudget,
            Opt::WorkerThreads,
        ] {
            self.option(ui, opt);
        }
        ui.add_space(6.0);
        ui.small(t.get("settings.advanced_later"));
    }

    /// The dynamic light page (T1-54).
    fn dynamic_light_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);
        ui.small(t.get("settings.dynamic_light_note"));
        ui.add_space(6.0);
        for opt in [
            Opt::DynamicQuality,
            Opt::DynamicHeld,
            Opt::DynamicWorn,
            Opt::DynamicDropped,
            Opt::DynamicMobs,
        ] {
            self.option(ui, opt);
        }
        ui.add_space(6.0);
        ui.small(t.get("settings.dynamic_mechanic_note"));
    }

    /// The GPU page: graphics API and adapter (apply after a restart).
    fn gpu_tab(&mut self, ui: &mut Ui) {
        for opt in [Opt::Backend, Opt::Gpu] {
            self.option(ui, opt);
        }
        ui.small(&self.gpu_line);
    }

    /// The search results (T1-48): matching options, drawn as on their
    /// pages, and the other tabs whose settings match.
    fn search_results(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);
        let found = search(&t, &self.search);
        if found.is_empty() {
            ui.label(t.get("settings.search_none"));
        }
        for e in found {
            let tab_name = SettingsTab::ALL
                .iter()
                .find(|(tab, _)| *tab == e.tab)
                .map_or("", |(_, k)| t.get(k));
            match e.opt {
                Some(opt) => {
                    ui.small(RichText::new(tab_name).weak());
                    self.option(ui, opt);
                }
                None => {
                    if ui
                        .button(format!("{} → {tab_name}", t.get(e.name)))
                        .clicked()
                    {
                        self.tab = e.tab;
                        self.search.clear();
                    }
                }
            }
        }
    }

    /// One option: its control, its cost and its note.
    #[allow(clippy::too_many_lines)]
    fn option(&mut self, ui: &mut Ui, opt: Opt) {
        let t = std::sync::Arc::clone(&self.strings);
        let e = ENTRIES.iter().find(|e| e.opt == Some(opt));
        let cost = e.and_then(|e| e.cost);
        let d = &mut self.draft;
        match opt {
            Opt::Preset => {
                let current = d.preset();
                header(ui, t.get("settings.name.preset"), cost, &t);
                ui.horizontal_wrapped(|ui| {
                    for p in GraphicsPreset::ALL {
                        if ui
                            .selectable_label(current == Some(p), t.get(p.key()))
                            .clicked()
                        {
                            *d = p.apply(d);
                            self.distance_drag = None;
                        }
                    }
                    ui.add_enabled(
                        false,
                        egui::Button::selectable(
                            current.is_none(),
                            t.get("settings.preset.custom"),
                        ),
                    );
                });
            }
            Opt::RenderDistance => {
                // Whole chunks, applied when the slider is let go.
                let mut chunks = self
                    .distance_drag
                    .unwrap_or_else(|| d.render().render_distance);
                let r = slider_row(
                    ui,
                    &t.fmt("settings.render_distance", &[&chunks]),
                    cost,
                    &t,
                    egui::Slider::new(&mut chunks, MIN_RENDER_DISTANCE..=MAX_RENDER_DISTANCE)
                        .step_by(1.0),
                );
                if r.dragged() {
                    self.distance_drag = Some(chunks);
                } else if r.changed() || r.drag_stopped() || self.distance_drag.is_some() {
                    d.render_distance = Some(chunks);
                    self.distance_drag = None;
                }
            }
            Opt::FarView => {
                let far = d.far_view;
                let label = if far == 0 {
                    t.get("settings.far_off").to_owned()
                } else if far <= d.render().render_distance {
                    t.fmt("settings.far_hidden", &[&far])
                } else {
                    t.fmt("settings.far", &[&far])
                };
                slider_row(
                    ui,
                    &label,
                    cost,
                    &t,
                    egui::Slider::new(&mut d.far_view, 0..=MAX_FAR_VIEW)
                        .step_by(f64::from(FAR_VIEW_STEP)),
                );
            }
            Opt::MaxFps => {
                // Steps of 10, the last one is unlimited.
                let mut fps = if d.max_fps == 0 {
                    UNLIMITED_FPS
                } else {
                    d.max_fps
                };
                let shown = if fps >= UNLIMITED_FPS {
                    t.get("settings.fps_unlimited").to_owned()
                } else {
                    t.fmt("settings.fps", &[&fps])
                };
                if slider_row(
                    ui,
                    &shown,
                    cost,
                    &t,
                    egui::Slider::new(&mut fps, 10..=UNLIMITED_FPS).step_by(10.0),
                )
                .changed()
                {
                    d.max_fps = if fps >= UNLIMITED_FPS { 0 } else { fps };
                }
            }
            Opt::Vsync => check_row(ui, &mut d.vsync, t.get("settings.vsync"), cost, &t),
            Opt::Fullscreen => check_row(
                ui,
                &mut d.fullscreen,
                t.get("settings.fullscreen"),
                cost,
                &t,
            ),
            Opt::ShowFps => check_row(ui, &mut d.show_fps, t.get("settings.show_fps"), cost, &t),
            Opt::GuiScale => {
                // Applied when the slider is let go: the screen itself resizes.
                let mut v = self.scale_drag.unwrap_or(d.gui_scale);
                let r = slider_row(
                    ui,
                    &t.fmt("settings.gui_scale", &[&format!("{v:.2}")]),
                    cost,
                    &t,
                    egui::Slider::new(&mut v, GUI_SCALE.0..=GUI_SCALE.1).step_by(0.25),
                );
                if r.dragged() {
                    self.scale_drag = Some(v);
                } else if r.changed() || r.drag_stopped() || self.scale_drag.is_some() {
                    d.gui_scale = v;
                    self.scale_drag = None;
                }
            }
            Opt::HudScale => {
                let v = d.hud_scale;
                slider_row(
                    ui,
                    &t.fmt("settings.hud_scale", &[&format!("{v:.2}")]),
                    cost,
                    &t,
                    egui::Slider::new(&mut d.hud_scale, HUD_SCALE.0..=HUD_SCALE.1).step_by(0.25),
                );
            }
            Opt::Brightness => {
                let v = (d.brightness * 100.0).round();
                slider_row(
                    ui,
                    &t.fmt("settings.brightness", &[&v]),
                    cost,
                    &t,
                    egui::Slider::new(&mut d.brightness, 0.0..=1.0).step_by(0.05),
                );
            }
            Opt::Gamma => {
                let v = (d.gamma * 100.0).round();
                slider_row(
                    ui,
                    &t.fmt("settings.gamma", &[&v]),
                    cost,
                    &t,
                    egui::Slider::new(&mut d.gamma, MIN_GAMMA..=MAX_GAMMA).step_by(0.05),
                );
            }
            Opt::Fov => {
                let fov = d.fov_degrees;
                slider_row(
                    ui,
                    &t.fmt("settings.fov", &[&format!("{fov:.0}")]),
                    cost,
                    &t,
                    egui::Slider::new(&mut d.fov_degrees, 50.0..=110.0).step_by(1.0),
                );
            }
            Opt::SmoothLighting => {
                // The profile's value until changed here.
                let mut on = d.render().smooth_light;
                let before = on;
                check_row(ui, &mut on, t.get("settings.smooth_lighting"), cost, &t);
                if on != before {
                    d.smooth_lighting = Some(on);
                }
            }
            Opt::AmbientOcclusion => {
                let mut on = d.render().ambient_occlusion;
                let before = on;
                check_row(ui, &mut on, t.get("settings.ambient_occlusion"), cost, &t);
                if on != before {
                    d.ambient_occlusion = Some(on);
                }
            }
            Opt::FarDetail => {
                ui.horizontal(|ui| {
                    ui.label(t.get("settings.far_detail"));
                    let name = |v: FarDetail| {
                        t.get(match v {
                            FarDetail::Rings => "settings.far_detail_rings",
                            FarDetail::Low => "settings.far_detail_low",
                            FarDetail::Normal => "settings.far_detail_normal",
                            FarDetail::High => "settings.far_detail_high",
                        })
                    };
                    egui::ComboBox::from_id_salt("far_detail")
                        .selected_text(name(d.far_detail))
                        .show_ui(ui, |ui| {
                            for v in [
                                FarDetail::Rings,
                                FarDetail::Low,
                                FarDetail::Normal,
                                FarDetail::High,
                            ] {
                                ui.selectable_value(&mut d.far_detail, v, name(v));
                            }
                        });
                    cost_badge(ui, cost, &t);
                });
            }
            Opt::FarTextures => check_row(
                ui,
                &mut d.far_textures,
                t.get("settings.far_textures"),
                cost,
                &t,
            ),
            Opt::DynamicQuality => {
                ui.horizontal(|ui| {
                    ui.label(t.get("settings.dynamic_quality"));
                    let name = |v: DynamicLightQuality| {
                        t.get(match v {
                            DynamicLightQuality::Off => "settings.dynamic_off",
                            DynamicLightQuality::Cheap => "settings.dynamic_cheap",
                            DynamicLightQuality::Smooth => "settings.dynamic_smooth",
                        })
                    };
                    egui::ComboBox::from_id_salt("dynamic_quality")
                        .selected_text(name(d.dynamic_light.quality))
                        .show_ui(ui, |ui| {
                            for v in [
                                DynamicLightQuality::Off,
                                DynamicLightQuality::Cheap,
                                DynamicLightQuality::Smooth,
                            ] {
                                ui.selectable_value(&mut d.dynamic_light.quality, v, name(v));
                            }
                        });
                    cost_badge(ui, cost, &t);
                });
            }
            Opt::DynamicHeld => check_row(
                ui,
                &mut d.dynamic_light.held,
                t.get("settings.dynamic_held"),
                cost,
                &t,
            ),
            Opt::DynamicWorn => check_row(
                ui,
                &mut d.dynamic_light.worn,
                t.get("settings.dynamic_worn"),
                cost,
                &t,
            ),
            Opt::DynamicDropped => check_row(
                ui,
                &mut d.dynamic_light.dropped,
                t.get("settings.dynamic_dropped"),
                cost,
                &t,
            ),
            Opt::DynamicMobs => check_row(
                ui,
                &mut d.dynamic_light.decorative_mobs,
                t.get("settings.dynamic_mobs"),
                cost,
                &t,
            ),
            Opt::BiomeColors => check_row(
                ui,
                &mut d.biome_colors,
                t.get("settings.biome_colors"),
                cost,
                &t,
            ),
            Opt::SmoothZoom => check_row(
                ui,
                &mut d.smooth_zoom,
                t.get("settings.smooth_zoom"),
                cost,
                &t,
            ),
            Opt::ScreenAo => {
                ui.horizontal(|ui| {
                    ui.label(t.get("settings.ssao"));
                    let name = |v: ScreenAo| {
                        t.get(match v {
                            ScreenAo::Off => "settings.ssao_off",
                            ScreenAo::Low => "settings.ssao_low",
                            ScreenAo::Medium => "settings.ssao_medium",
                            ScreenAo::High => "settings.ssao_high",
                        })
                    };
                    egui::ComboBox::from_id_salt("ssao")
                        .selected_text(name(d.ssao))
                        .show_ui(ui, |ui| {
                            for v in [
                                ScreenAo::Off,
                                ScreenAo::Low,
                                ScreenAo::Medium,
                                ScreenAo::High,
                            ] {
                                ui.selectable_value(&mut d.ssao, v, name(v));
                            }
                        });
                    cost_badge(ui, cost, &t);
                });
            }
            Opt::Fog => check_row(ui, &mut d.fog, t.get("settings.fog"), cost, &t),
            Opt::VoxelLod => check_row(ui, &mut d.voxel_lod, t.get("settings.voxel_lod"), cost, &t),
            Opt::TextureFiltering => {
                let mut on = d.render().mipmaps;
                let before = on;
                check_row(ui, &mut on, t.get("settings.texture_filtering"), cost, &t);
                if on != before {
                    d.texture_filtering = Some(on);
                }
            }
            Opt::TranslucentWater => check_row(
                ui,
                &mut d.translucent_water,
                t.get("settings.translucent_water"),
                cost,
                &t,
            ),
            Opt::Shadows => check_row(ui, &mut d.shadows, t.get("settings.shadows"), cost, &t),
            Opt::AntiAliasing => check_row(
                ui,
                &mut d.anti_aliasing,
                t.get("settings.anti_aliasing"),
                cost,
                &t,
            ),
            Opt::Blur => check_row(ui, &mut d.blur, t.get("settings.blur"), cost, &t),
            Opt::LightRays => {
                check_row(
                    ui,
                    &mut d.light_rays,
                    t.get("settings.light_rays"),
                    cost,
                    &t,
                );
            }
            Opt::LoadBudget => {
                let v = d.load_budget_ms;
                slider_row(
                    ui,
                    &t.fmt("settings.load_budget", &[&format!("{v:.1}")]),
                    cost,
                    &t,
                    egui::Slider::new(&mut d.load_budget_ms, LOAD_BUDGET_MS.0..=LOAD_BUDGET_MS.1)
                        .step_by(0.5),
                );
            }
            Opt::UploadBudget => {
                let v = d.upload_budget_mib;
                let label = if v > 0.0 {
                    t.fmt("settings.upload_budget", &[&format!("{v:.1}")])
                } else {
                    t.get("settings.upload_budget_off").to_owned()
                };
                slider_row(
                    ui,
                    &label,
                    cost,
                    &t,
                    egui::Slider::new(
                        &mut d.upload_budget_mib,
                        UPLOAD_BUDGET_MIB.0..=UPLOAD_BUDGET_MIB.1,
                    )
                    .step_by(0.5),
                );
            }
            Opt::WorkerThreads => {
                let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
                let mut n = d.worker_threads.min(cores);
                let label = if n == 0 {
                    t.fmt("settings.threads_auto", &[&default_threads(cores)])
                } else {
                    t.fmt("settings.threads", &[&n])
                };
                if slider_row(ui, &label, cost, &t, egui::Slider::new(&mut n, 0..=cores)).changed()
                {
                    d.worker_threads = n;
                }
            }
            Opt::Backend => {
                ui.label(RichText::new(t.get("settings.gpu_heading")).strong());
                ui.horizontal(|ui| {
                    ui.label(t.get("settings.graphics_api"));
                    egui::ComboBox::from_id_salt("backend")
                        .selected_text(
                            d.gpu
                                .backend
                                .map_or(t.get("settings.automatic").to_owned(), |b| {
                                    format!("{b:?}")
                                }),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut d.gpu.backend,
                                None,
                                t.get("settings.automatic"),
                            );
                            for b in [
                                BackendKind::Vulkan,
                                BackendKind::Dx12,
                                BackendKind::Metal,
                                BackendKind::Gl,
                            ] {
                                ui.selectable_value(&mut d.gpu.backend, Some(b), format!("{b:?}"));
                            }
                        });
                });
            }
            Opt::Gpu => {
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut d.gpu.power,
                        PowerPreference::HighPerformance,
                        t.get("settings.discrete_first"),
                    );
                    ui.radio_value(
                        &mut d.gpu.power,
                        PowerPreference::LowPower,
                        t.get("settings.integrated_first"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(t.get("settings.gpu"));
                    egui::ComboBox::from_id_salt("gpu name")
                        .selected_text(
                            d.gpu
                                .adapter_name
                                .as_deref()
                                .unwrap_or(t.get("settings.automatic")),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut d.gpu.adapter_name,
                                None,
                                t.get("settings.automatic"),
                            );
                            for n in &self.gpu_names {
                                ui.selectable_value(&mut d.gpu.adapter_name, Some(n.clone()), n);
                            }
                        });
                });
            }
        }
        if let Some(note) = e.and_then(|e| e.note) {
            ui.small(t.get(note));
        }
        ui.add_space(6.0);
    }

    fn other_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);

        let d = &mut self.draft;
        ui.horizontal(|ui| {
            ui.label(t.get("settings.language"));
            egui::ComboBox::from_id_salt("language")
                .selected_text(d.language.clone())
                .show_ui(ui, |ui| {
                    for code in &self.languages {
                        ui.selectable_value(&mut d.language, code.clone(), code.as_str());
                    }
                });
        });
        ui.add_space(8.0);
        let every = d.autosave_seconds;
        labeled_slider(
            ui,
            &t.fmt("settings.autosave", &[&every]),
            egui::Slider::new(&mut d.autosave_seconds, 10..=300).step_by(5.0),
        );
        ui.add_space(8.0);
        ui.label(RichText::new(t.get("settings.textures_heading")).strong());
        ui.checkbox(&mut d.own_assets.enabled, t.get("settings.own_assets"));
        let mut folder = d
            .own_assets
            .folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let auto = d.own_assets.resolve_folder();
        let hint = auto
            .as_ref()
            .map_or(t.get("settings.folder_not_found").to_owned(), |p| {
                t.fmt("settings.folder_auto", &[&p.display()])
            });
        ui.label(t.get("settings.install_folder"));
        if ui
            .add(
                egui::TextEdit::singleline(&mut folder)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            )
            .changed()
        {
            d.own_assets.folder = (!folder.trim().is_empty()).then(|| PathBuf::from(folder.trim()));
        }
        let found = auto
            .as_deref()
            .and_then(|f| assets::local_install::versions(f).ok())
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(t.get("settings.version"));
            egui::ComboBox::from_id_salt("own_version")
                .selected_text(
                    d.own_assets
                        .version
                        .clone()
                        .unwrap_or_else(|| t.get("settings.newest_release").into()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut d.own_assets.version,
                        None,
                        t.get("settings.newest_release"),
                    );
                    for v in &found {
                        ui.selectable_value(
                            &mut d.own_assets.version,
                            Some(v.id.clone()),
                            format!("{} ({})", v.id, v.kind),
                        );
                    }
                });
        });
    }

    /// F11 changed fullscreen (T1-48): an open settings screen shows it.
    pub fn set_fullscreen(&mut self, on: bool) {
        self.draft.fullscreen = on;
    }

    /// Opens the settings screen over the paused game on `tab` (Back
    /// returns to the pause screen).
    pub fn open_settings_from_game(&mut self, settings: &Settings, tab: SettingsTab) {
        self.draft = settings.clone();
        self.screen = Screen::Settings;
        self.tab = tab;
        self.distance_drag = None;
        self.shader_cache = None;
        self.settings_from_game = true;
    }

    /// Whether the settings screen is showing over the game.
    #[must_use]
    pub fn in_game_screen(&self) -> bool {
        self.settings_from_game && self.screen == Screen::Settings
    }

    /// Esc on the settings over the game: back to the pause screen, saving
    /// what changed (as Back does).
    pub fn back_from_game_screen(&mut self) -> MenuAction {
        self.screen = Screen::Main;
        self.settings_from_game = false;
        self.distance_drag = None;
        MenuAction::SaveSettings(self.draft.clone())
    }

    fn resource_packs_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);

        let dir = self.packs_root.join("resourcepacks");
        let _ = std::fs::create_dir_all(&dir);
        let all = packs::list_resource_packs(&dir);
        ui.small(t.fmt("packs.put_here", &[&dir.display()]));
        ui.add_space(8.0);
        let d = &mut self.draft;
        d.resource_packs
            .retain(|id| all.iter().any(|p| &p.id == id));
        ui.label(RichText::new(t.get("packs.enabled")).strong());
        let mut swap = None;
        let mut remove = None;
        egui::Grid::new("enabled_packs")
            .num_columns(2)
            .show(ui, |ui| {
                for (i, id) in d.resource_packs.iter().enumerate() {
                    let p = all.iter().find(|p| &p.id == id);
                    ui.label(p.map_or(id.as_str(), |p| p.name.as_str()))
                        .on_hover_text(p.map_or("", |p| p.description.as_str()));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(i > 0, egui::Button::new("↑")).clicked() {
                            swap = Some((i, i - 1));
                        }
                        if ui
                            .add_enabled(i + 1 < d.resource_packs.len(), egui::Button::new("↓"))
                            .clicked()
                        {
                            swap = Some((i, i + 1));
                        }
                        if ui.button(t.get("packs.disable")).clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some((a, b)) = swap {
            d.resource_packs.swap(a, b);
        }
        if let Some(i) = remove {
            d.resource_packs.remove(i);
        }
        ui.add_space(8.0);
        ui.label(RichText::new(t.get("packs.available")).strong());
        let mut enable = None;
        for p in all.iter().filter(|p| !d.resource_packs.contains(&p.id)) {
            ui.horizontal(|ui| {
                ui.label(&p.name).on_hover_text(&p.description);
                if ui.button(t.get("packs.enable")).clicked() {
                    enable = Some(p.id.clone());
                }
            });
        }
        if let Some(id) = enable {
            d.resource_packs.insert(0, id);
        }
        if all.is_empty() {
            ui.label(t.get("packs.none"));
        }
    }

    fn shader_pack_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);

        let dir = self.packs_root.join("shaderpacks");
        let _ = std::fs::create_dir_all(&dir);
        let all = packs::list_shader_packs(&dir);
        ui.small(t.fmt("shaders.put_here", &[&dir.display()]));
        ui.small(t.get("shaders.warning"));
        ui.add_space(8.0);
        let d = &mut self.draft;
        ui.radio_value(&mut d.shader_pack, None, t.get("shaders.none"));
        for p in &all {
            ui.radio_value(&mut d.shader_pack, Some(p.id.clone()), &p.name);
        }
        if let Some(id) = d.shader_pack.clone() {
            if self.shader_cache.as_ref().is_none_or(|(c, _)| c != &id) {
                let loaded = all
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| t.fmt("shaders.missing", &[&id]))
                    .and_then(packs::load_shader_pack);
                self.shader_cache = Some((id.clone(), loaded));
            }
            match self.shader_cache.as_ref().map(|(_, l)| l) {
                Some(Ok(pack)) => {
                    if !pack.description.is_empty() {
                        ui.label(&pack.description);
                    }
                    let values = d.shader_options.entry(id).or_default();
                    egui::Grid::new("shader_options")
                        .num_columns(2)
                        .show(ui, |ui| {
                            for o in &pack.options {
                                let v = values.entry(o.id.clone()).or_insert(o.default);
                                ui.label(if o.label.is_empty() { &o.id } else { &o.label });
                                ui.add(egui::Slider::new(v, o.min..=o.max));
                                ui.end_row();
                            }
                        });
                }
                Some(Err(e)) => {
                    ui.colored_label(Color32::from_rgb(255, 160, 120), e);
                }
                None => {}
            }
        }
        self.pack_gpu_section(ui, &t);
    }

    /// The running pack's GPU time per stage and, over budget, the offer of
    /// the built-in look. Nothing is switched without the player.
    fn pack_gpu_section(&mut self, ui: &mut Ui, t: &client::i18n::Strings) {
        let Some(gpu) = &self.pack_gpu else { return };
        if self.draft.shader_pack.as_ref() != Some(&gpu.pack) || gpu.stages.is_empty() {
            return;
        }
        ui.add_space(8.0);
        ui.label(RichText::new(t.get("shaders.gpu_heading")).strong());
        egui::Grid::new("shader_gpu").num_columns(2).show(ui, |ui| {
            for (stage, ms) in &gpu.stages {
                ui.label(*stage);
                ui.label(format!("{ms:.2} ms"));
                ui.end_row();
            }
        });
        let total: f32 = gpu.stages.iter().map(|s| s.1).sum();
        let budget = render::graph::timing::GPU_BUDGET_MS;
        ui.label(t.fmt(
            "shaders.gpu_total",
            &[&format!("{total:.1}"), &format!("{budget:.1}")],
        ));
        if gpu.over_budget {
            ui.colored_label(
                Color32::from_rgb(255, 160, 120),
                t.get("shaders.over_budget"),
            );
            if ui.button(t.get("shaders.use_builtin")).clicked() {
                self.draft.shader_pack = None;
            }
        }
    }

    /// Picks scenario `i` and fills in its speed and seconds.
    fn choose_scenario(&mut self, i: usize) {
        if let Some(s) = self.scenarios.get(i) {
            self.test_choice = i;
            self.test_speed = s.speed;
            self.test_seconds = s.seconds;
        }
    }

    /// The chosen scenario with the typed speed and seconds, validated.
    fn test_run(&self) -> Result<client::scenario::Scenario, String> {
        let s = self
            .scenarios
            .get(self.test_choice)
            .ok_or_else(|| "no scenario".to_owned())?;
        let speed = s.route.flies().then_some(self.test_speed);
        s.clone().with_overrides(speed, Some(self.test_seconds))
    }

    /// Test mode (T1-66): the scenario list, speed and duration, Start.
    fn test_mode(&mut self, ui: &mut Ui) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);
        let mut action = MenuAction::None;
        ui.label(RichText::new(t.get("test.heading")).strong());
        ui.small(t.get("test.note"));
        ui.add_space(8.0);
        let mut picked = None;
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                for (i, s) in self.scenarios.iter().enumerate() {
                    let label = if s.description.is_empty() {
                        s.name.clone()
                    } else {
                        format!("{} · {}", s.name, s.description)
                    };
                    if ui.selectable_label(i == self.test_choice, label).clicked() {
                        picked = Some(i);
                    }
                }
            });
        if let Some(i) = picked {
            self.choose_scenario(i);
        }
        ui.add_space(8.0);
        let flies = self
            .scenarios
            .get(self.test_choice)
            .is_some_and(|s| s.route.flies());
        let [lo, hi] = client::scenario::Scenario::speed_range();
        egui::Grid::new("test_mode").num_columns(2).show(ui, |ui| {
            ui.label(t.get("test.speed"));
            ui.add_enabled(
                flies,
                egui::DragValue::new(&mut self.test_speed)
                    .range(lo..=hi)
                    .speed(0.25)
                    .max_decimals(1),
            );
            ui.end_row();
            ui.label(t.get("test.seconds"));
            ui.add(
                egui::DragValue::new(&mut self.test_seconds)
                    .range(5.0..=client::scenario::MAX_SECONDS)
                    .speed(1.0)
                    .max_decimals(0),
            );
            ui.end_row();
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui.button(t.get("test.start")).clicked() {
                match self.test_run() {
                    Ok(s) => {
                        self.message = None;
                        action = MenuAction::Test(Box::new(s));
                    }
                    Err(e) => self.message = Some(e),
                }
            }
            if ui.button(t.get("common.back")).clicked() {
                self.message = None;
                self.screen = Screen::Main;
            }
        });
        action
    }

    fn mod_sync_screen(&mut self, ui: &mut Ui) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);
        let mut action = MenuAction::None;
        ui.label(RichText::new(t.get("modsync.heading")).size(20.0));
        ui.add_space(8.0);
        let mut back = "common.cancel";
        panel_frame().show(ui, |ui| {
            ui.set_width(520.0);
            match &self.mod_sync {
                ModSyncView::Checking => {
                    ui.spinner();
                    ui.label(t.get("modsync.checking"));
                }
                ModSyncView::Confirm {
                    publishers,
                    download,
                } => {
                    ui.colored_label(Color32::from_rgb(255, 200, 120), t.get("modsync.warning"));
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for (fingerprint, mods) in publishers {
                                ui.add_space(8.0);
                                ui.label(t.fmt("modsync.publisher", &[fingerprint]));
                                for m in mods {
                                    ui.label(format!("    {m}"));
                                }
                            }
                        });
                    ui.add_space(8.0);
                    ui.label(t.fmt("modsync.size", &[&megabytes(*download)]));
                    if ui.button(t.get("modsync.install")).clicked() {
                        action = MenuAction::InstallMods;
                    }
                }
                ModSyncView::Downloading { done, total } => {
                    ui.label(t.get("modsync.downloading"));
                    let part = *done as f32 / (*total).max(1) as f32;
                    ui.add(egui::ProgressBar::new(part).text(format!(
                        "{} / {}",
                        megabytes(*done),
                        megabytes(*total)
                    )));
                }
                ModSyncView::Failed(why) => {
                    ui.colored_label(Color32::from_rgb(255, 140, 120), why);
                    back = "common.back";
                }
            }
        });
        ui.add_space(16.0);
        if ui.button(t.get(back)).clicked() {
            self.screen = Screen::Multiplayer;
            action = MenuAction::CancelModSync;
        }
        action
    }

    fn about(&mut self, ui: &mut Ui) -> MenuAction {
        let t = std::sync::Arc::clone(&self.strings);

        ui.label(RichText::new(LEGAL_NOTICE).strong());
        ui.add_space(8.0);
        ui.label(t.get("about.engine"));
        ui.label(t.get("about.textures"));
        ui.label(t.get("about.offline"));
        ui.label(t.fmt("about.version", &[&env!("CARGO_PKG_VERSION")]));
        ui.small(&self.gpu_line);
        ui.add_space(12.0);
        if ui.button(t.get("common.back")).clicked() {
            self.screen = Screen::Main;
        }
        MenuAction::None
    }
}

/// Settings tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    /// The simple page: quality preset, render distance, far view and the
    /// display (T1-48).
    Graphics,
    /// Every costly feature, with its cost (T1-48).
    Advanced,
    /// Dynamic light by category (T1-54).
    DynamicLight,
    /// Graphics API and GPU.
    Gpu,
    /// Mouse and keys.
    Controls,
    /// Resource packs (enable, order).
    ResourcePacks,
    /// Shader pack (choose, options).
    Shaders,
    /// Language, autosave and textures.
    Other,
}

impl SettingsTab {
    const ALL: [(Self, &'static str); 8] = [
        (Self::Graphics, "settings.tab.graphics"),
        (Self::Advanced, "settings.tab.advanced"),
        (Self::DynamicLight, "settings.tab.dynamic_light"),
        (Self::Gpu, "settings.tab.gpu"),
        (Self::Controls, "settings.tab.controls"),
        (Self::ResourcePacks, "settings.tab.resource_packs"),
        (Self::Shaders, "settings.tab.shaders"),
        (Self::Other, "settings.tab.other"),
    ];
}

/// What an option costs in frame time or memory (T1-48), shown next to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cost {
    /// No measurable cost.
    Free,
    /// Low.
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
}

impl Cost {
    fn key(self) -> &'static str {
        match self {
            Self::Free => "settings.cost.free",
            Self::Low => "settings.cost.low",
            Self::Medium => "settings.cost.medium",
            Self::High => "settings.cost.high",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Free => Color32::from_rgb(150, 200, 150),
            Self::Low => Color32::from_rgb(170, 210, 120),
            Self::Medium => Color32::from_rgb(230, 200, 110),
            Self::High => Color32::from_rgb(240, 140, 110),
        }
    }
}

/// The options the graphics pages draw (T1-48).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opt {
    Preset,
    RenderDistance,
    FarView,
    MaxFps,
    Vsync,
    Fullscreen,
    GuiScale,
    HudScale,
    Brightness,
    Gamma,
    Fov,
    ShowFps,
    SmoothLighting,
    AmbientOcclusion,
    ScreenAo,
    Fog,
    VoxelLod,
    FarDetail,
    FarTextures,
    BiomeColors,
    SmoothZoom,
    DynamicQuality,
    DynamicHeld,
    DynamicWorn,
    DynamicDropped,
    DynamicMobs,
    TranslucentWater,
    Shadows,
    AntiAliasing,
    Blur,
    LightRays,
    TextureFiltering,
    LoadBudget,
    UploadBudget,
    WorkerThreads,
    Backend,
    Gpu,
}

/// A setting the search finds (T1-48).
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// The option, drawn in the results; `None`: a setting on another tab,
    /// shown as a button that opens it.
    opt: Option<Opt>,
    tab: SettingsTab,
    /// Plain name, string key.
    name: &'static str,
    /// One line on what it does, string key.
    note: Option<&'static str>,
    cost: Option<Cost>,
}

const fn entry(
    opt: Opt,
    tab: SettingsTab,
    name: &'static str,
    note: Option<&'static str>,
    cost: Option<Cost>,
) -> Entry {
    Entry {
        opt: Some(opt),
        tab,
        name,
        note,
        cost,
    }
}

const fn elsewhere(tab: SettingsTab, name: &'static str) -> Entry {
    Entry {
        opt: None,
        tab,
        name,
        note: None,
        cost: None,
    }
}

/// Every searchable setting, in page order.
const ENTRIES: &[Entry] = {
    use SettingsTab::{
        Advanced, Controls, DynamicLight, Gpu, Graphics, Other, ResourcePacks, Shaders,
    };
    &[
        entry(
            Opt::Preset,
            Graphics,
            "settings.name.preset",
            Some("settings.note.preset"),
            None,
        ),
        entry(
            Opt::RenderDistance,
            Graphics,
            "settings.name.render_distance",
            Some("settings.note.render_distance"),
            Some(Cost::High),
        ),
        entry(
            Opt::FarView,
            Graphics,
            "settings.name.far_view",
            Some("settings.far_note"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::MaxFps,
            Graphics,
            "settings.name.max_fps",
            Some("settings.note.max_fps"),
            None,
        ),
        entry(Opt::Vsync, Graphics, "settings.name.vsync", None, None),
        entry(
            Opt::Fullscreen,
            Graphics,
            "settings.name.fullscreen",
            Some("settings.note.fullscreen"),
            None,
        ),
        entry(
            Opt::GuiScale,
            Graphics,
            "settings.name.gui_scale",
            None,
            None,
        ),
        entry(
            Opt::HudScale,
            Graphics,
            "settings.name.hud_scale",
            None,
            None,
        ),
        entry(
            Opt::Brightness,
            Graphics,
            "settings.name.brightness",
            Some("settings.note.brightness"),
            Some(Cost::Free),
        ),
        entry(
            Opt::Gamma,
            Graphics,
            "settings.name.gamma",
            Some("settings.note.gamma"),
            Some(Cost::Low),
        ),
        entry(
            Opt::Fov,
            Graphics,
            "settings.name.fov",
            None,
            Some(Cost::Low),
        ),
        entry(Opt::ShowFps, Graphics, "settings.name.show_fps", None, None),
        entry(
            Opt::SmoothLighting,
            Advanced,
            "settings.name.smooth_lighting",
            Some("settings.smooth_lighting_note"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::AmbientOcclusion,
            Advanced,
            "settings.name.ambient_occlusion",
            Some("settings.note.ambient_occlusion"),
            // T1-52: AO runs the same light gather as smooth lighting, so
            // it costs as much when smooth lighting is off (lavapipe, VM).
            Some(Cost::Medium),
        ),
        // A judgment until the laptop measures it (T1-63).
        entry(
            Opt::ScreenAo,
            Advanced,
            "settings.name.ssao",
            Some("settings.note.ssao"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::Fog,
            Advanced,
            "settings.name.fog",
            Some("settings.note.fog"),
            Some(Cost::Free),
        ),
        // T1-59: about twice the far pass's vertices near the player, and
        // the server generates the rings ahead.
        entry(
            Opt::VoxelLod,
            Advanced,
            "settings.name.voxel_lod",
            Some("settings.note.voxel_lod"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::FarDetail,
            Advanced,
            "settings.name.far_detail",
            Some("settings.note.far_detail"),
            Some(Cost::Low),
        ),
        entry(
            Opt::FarTextures,
            Advanced,
            "settings.name.far_textures",
            Some("settings.note.far_textures"),
            Some(Cost::Low),
        ),
        entry(
            Opt::BiomeColors,
            Advanced,
            "settings.name.biome_colors",
            Some("settings.note.biome_colors"),
            Some(Cost::Low),
        ),
        entry(
            Opt::SmoothZoom,
            Advanced,
            "settings.name.smooth_zoom",
            Some("settings.note.smooth_zoom"),
            Some(Cost::Free),
        ),
        entry(
            Opt::TranslucentWater,
            Advanced,
            "settings.name.translucent_water",
            Some("settings.note.translucent_water"),
            Some(Cost::Low),
        ),
        entry(
            Opt::Shadows,
            Advanced,
            "settings.name.shadows",
            Some("settings.note.shadows"),
            Some(Cost::High),
        ),
        entry(
            Opt::AntiAliasing,
            Advanced,
            "settings.name.anti_aliasing",
            Some("settings.note.anti_aliasing"),
            Some(Cost::Low),
        ),
        entry(
            Opt::Blur,
            Advanced,
            "settings.name.blur",
            Some("settings.note.blur"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::LightRays,
            Advanced,
            "settings.name.light_rays",
            Some("settings.note.light_rays"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::TextureFiltering,
            Advanced,
            "settings.name.texture_filtering",
            Some("settings.note.texture_filtering"),
            Some(Cost::Low),
        ),
        entry(
            Opt::LoadBudget,
            Advanced,
            "settings.name.load_budget",
            Some("settings.note.load_budget"),
            Some(Cost::Low),
        ),
        entry(
            Opt::UploadBudget,
            Advanced,
            "settings.name.upload_budget",
            Some("settings.note.upload_budget"),
            Some(Cost::Low),
        ),
        entry(
            Opt::WorkerThreads,
            Advanced,
            "settings.name.worker_threads",
            Some("settings.note.worker_threads"),
            None,
        ),
        entry(
            Opt::DynamicQuality,
            DynamicLight,
            "settings.name.dynamic_quality",
            Some("settings.note.dynamic_quality"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::DynamicHeld,
            DynamicLight,
            "settings.name.dynamic_held",
            Some("settings.note.dynamic_held"),
            Some(Cost::Low),
        ),
        entry(
            Opt::DynamicWorn,
            DynamicLight,
            "settings.name.dynamic_worn",
            Some("settings.note.dynamic_worn"),
            Some(Cost::Low),
        ),
        entry(
            Opt::DynamicDropped,
            DynamicLight,
            "settings.name.dynamic_dropped",
            Some("settings.note.dynamic_dropped"),
            Some(Cost::Medium),
        ),
        entry(
            Opt::DynamicMobs,
            DynamicLight,
            "settings.name.dynamic_mobs",
            Some("settings.note.dynamic_mobs"),
            Some(Cost::Medium),
        ),
        entry(Opt::Backend, Gpu, "settings.graphics_api", None, None),
        entry(Opt::Gpu, Gpu, "settings.gpu", None, None),
        elsewhere(Controls, "settings.name.mouse"),
        elsewhere(ResourcePacks, "settings.tab.resource_packs"),
        elsewhere(Shaders, "settings.name.shader_pack"),
        elsewhere(Other, "settings.language"),
        elsewhere(Other, "settings.name.autosave"),
        elsewhere(Other, "settings.name.own_textures"),
    ]
};

/// The entries whose name or note contains every word of `query` (case
/// and letter case ignored), in page order.
fn search(t: &client::i18n::Strings, query: &str) -> Vec<Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    ENTRIES
        .iter()
        .filter(|e| {
            let text =
                format!("{} {}", t.get(e.name), e.note.map_or("", |n| t.get(n))).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .copied()
        .collect()
}

/// An option's name with its cost on the right.
fn header(ui: &mut Ui, label: &str, cost: Option<Cost>, t: &client::i18n::Strings) {
    ui.horizontal(|ui| {
        ui.label(label);
        cost_badge(ui, cost, t);
    });
}

fn cost_badge(ui: &mut Ui, cost: Option<Cost>, t: &client::i18n::Strings) {
    if let Some(c) = cost {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(t.get(c.key())).small().color(c.color()));
        });
    }
}

/// A checkbox with its cost on the right.
fn check_row(
    ui: &mut Ui,
    on: &mut bool,
    label: &str,
    cost: Option<Cost>,
    t: &client::i18n::Strings,
) {
    ui.horizontal(|ui| {
        ui.checkbox(on, label);
        cost_badge(ui, cost, t);
    });
}

/// "Name: value" and the cost above a slider as wide as the column.
fn slider_row(
    ui: &mut Ui,
    label: &str,
    cost: Option<Cost>,
    t: &client::i18n::Strings,
    slider: egui::Slider<'_>,
) -> egui::Response {
    header(ui, label, cost, t);
    ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(80.0);
    ui.add(slider.show_value(false))
}

/// The frame-rate slider's last step: no cap.
const UNLIMITED_FPS: u32 = 260;
/// The far view slider's range and step, in chunks (0 = off).
const MAX_FAR_VIEW: u32 = 1024;
const FAR_VIEW_STEP: u32 = 32;

/// The dark see-through box the in-game screens are drawn in.
fn megabytes(bytes: u64) -> String {
    format!("{:.2} MB", bytes as f64 / 1e6)
}

fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(14, 22, 32, 230))
        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(64, 84, 104)))
        .inner_margin(8.0)
}

/// "Name: value" above a slider as wide as the column.
fn labeled_slider(ui: &mut Ui, label: &str, slider: egui::Slider<'_>) -> egui::Response {
    ui.label(label);
    ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(80.0);
    let r = ui.add(slider.show_value(false));
    ui.add_space(6.0);
    r
}

fn controls_tab(ui: &mut Ui, d: &mut Settings, t: &client::i18n::Strings) {
    let s = d.mouse_sensitivity;
    labeled_slider(
        ui,
        &t.fmt("controls.sensitivity", &[&format!("{s:.1}")]),
        egui::Slider::new(&mut d.mouse_sensitivity, 0.5..=6.0).step_by(0.1),
    );
    ui.add_space(8.0);
    ui.label(RichText::new(t.get("controls.keys")).strong());
    egui::Grid::new("keys").num_columns(2).show(ui, |ui| {
        for key in [
            "move",
            "jump",
            "down",
            "sprint",
            "fly_speed",
            "use",
            "pick",
            "hotbar",
            "inventory",
            "game_mode",
            "debug",
            "menu",
        ] {
            ui.label(RichText::new(t.get(&format!("controls.key.{key}"))).monospace());
            ui.label(t.get(&format!("controls.action.{key}")));
            ui.end_row();
        }
    });
}

/// Opens `dir` in the system's file manager.
fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

/// What the pause screen returns.
pub enum PauseAction {
    /// Keep the pause screen.
    None,
    /// Back to the game.
    Resume,
    /// Save, close the world and go to the title screen.
    SaveAndQuit,
    /// Open the settings over the paused game on this tab.
    Settings(SettingsTab),
}

/// A child `Ui` over the whole screen that takes no space from `ui`.
///
/// Every in-game layer (the HUD, the pause screen, the screens opened from
/// it) is a panel that fills the space it is given and then marks it used;
/// drawn one after another into the same `Ui`, the second got an empty
/// rectangle and was clipped away (the pause screen did not show).
pub fn layer(ui: &mut Ui) -> Ui {
    let rect = ui.max_rect();
    ui.new_child(egui::UiBuilder::new().max_rect(rect))
}

/// The pause screen over the game (Esc): a short list in a dark box.
pub fn pause(ui: &mut Ui, t: &client::i18n::Strings) -> PauseAction {
    const BUTTON: [f32; 2] = [300.0, 30.0];
    let mut action = PauseAction::None;
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let rect = ui.max_rect();
        ui.painter()
            .rect_filled(rect, 0.0, Color32::from_black_alpha(110));
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.add_space((rect.height() / 2.0 - 110.0).max(16.0));
            panel_frame().show(ui, |ui| {
                ui.set_width(BUTTON[0]);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(t.get("pause.title"))
                            .size(18.0)
                            .color(Color32::WHITE),
                    );
                    ui.add_space(6.0);
                    for (name, a) in [
                        ("pause.back_to_game", PauseAction::Resume),
                        (
                            "menu.settings",
                            PauseAction::Settings(SettingsTab::Graphics),
                        ),
                        (
                            "settings.tab.resource_packs",
                            PauseAction::Settings(SettingsTab::ResourcePacks),
                        ),
                        (
                            "settings.tab.shaders",
                            PauseAction::Settings(SettingsTab::Shaders),
                        ),
                        ("pause.save_and_quit", PauseAction::SaveAndQuit),
                    ] {
                        if ui
                            .add_sized(BUTTON, egui::Button::new(t.get(name)))
                            .clicked()
                        {
                            action = a;
                        }
                    }
                });
            });
        });
    });
    action
}

/// One hotbar slot (T1-49).
#[derive(Clone, Copy, Debug)]
pub struct HudSlot<'a> {
    /// The block's display name.
    pub name: &'a str,
    /// Its icon, if built (`textures::block_icon`).
    pub icon: Option<egui::TextureId>,
    /// Items in the slot (T1-58); drawn when more than one.
    pub count: u8,
}

/// What the HUD shows in a frame (T1-49).
#[derive(Clone, Copy, Debug)]
pub struct HudView<'a> {
    /// Frames per second, when the counter is on.
    pub fps: Option<f32>,
    /// The hotbar.
    pub slots: &'a [HudSlot<'a>],
    /// The selected slot.
    pub selected: usize,
    /// Opacity of the selected block's name over the hotbar (0 hides it).
    pub name_alpha: f32,
    /// The debug screen (F3): left and right columns.
    pub debug: Option<(&'a str, &'a str)>,
    /// A line over the hotbar (notices, flying).
    pub status: Option<&'a str>,
    /// A message in the middle while the world loads.
    pub loading: Option<&'a str>,
    /// F1: only the loading message is drawn.
    pub hidden: bool,
    /// Size of the HUD, × (T1-48).
    pub scale: f32,
}

impl Default for HudView<'_> {
    fn default() -> Self {
        Self {
            fps: None,
            slots: &[],
            selected: 0,
            name_alpha: 0.0,
            debug: None,
            status: None,
            loading: None,
            hidden: false,
            scale: 1.0,
        }
    }
}

/// Edge of a hotbar slot in points.
const SLOT: f32 = 40.0;

/// Crosshair, hotbar with block icons, the selected block's name, status
/// lines and the debug screen (T1-49).
pub fn hud(ui: &mut Ui, v: &HudView<'_>) {
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let rect = ui.max_rect();
        let c = rect.center();
        let p = ui.painter();
        if let Some(loading) = v.loading {
            shadowed(
                p,
                c + egui::vec2(0.0, 40.0),
                egui::Align2::CENTER_CENTER,
                loading,
                22.0,
                Color32::WHITE,
            );
        }
        if v.hidden {
            return;
        }
        // HUD scale (T1-48): crosshair, hotbar and the lines over it.
        let k = v.scale.clamp(HUD_SCALE.0, HUD_SCALE.1);
        let slot_size = SLOT * k;
        // Crosshair: white over a dark outline, readable on snow and sky.
        for (w, color) in [(4.0, Color32::from_black_alpha(160)), (2.0, Color32::WHITE)] {
            let stroke = egui::Stroke::new(w * k, color);
            let e = (9.0 + (w - 2.0) / 2.0) * k;
            p.line_segment([c - egui::vec2(e, 0.0), c + egui::vec2(e, 0.0)], stroke);
            p.line_segment([c - egui::vec2(0.0, e), c + egui::vec2(0.0, e)], stroke);
        }
        // Hotbar.
        let n = v.slots.len();
        let width = slot_size * n as f32;
        let left = rect.center().x - width / 2.0;
        let top = rect.bottom() - slot_size - 6.0 * k;
        for (i, slot) in v.slots.iter().enumerate() {
            let r = egui::Rect::from_min_size(
                egui::pos2(left + slot_size * i as f32, top),
                egui::vec2(slot_size, slot_size),
            );
            p.rect_filled(r, 0.0, Color32::from_black_alpha(140));
            p.rect_stroke(
                r.shrink(0.5),
                0.0,
                egui::Stroke::new(1.0, Color32::from_gray(110)),
                egui::StrokeKind::Inside,
            );
            item_in(p, r, slot, k);
            p.text(
                r.left_top() + egui::vec2(3.0, 1.0) * k,
                egui::Align2::LEFT_TOP,
                format!("{}", i + 1),
                egui::FontId::monospace(10.0 * k),
                Color32::from_gray(190),
            );
        }
        if v.selected < n {
            let r = egui::Rect::from_min_size(
                egui::pos2(left + slot_size * v.selected as f32, top),
                egui::vec2(slot_size, slot_size),
            )
            .expand(2.0 * k);
            p.rect_stroke(
                r,
                1.0,
                egui::Stroke::new(3.0 * k, Color32::WHITE),
                egui::StrokeKind::Inside,
            );
        }
        // The selected block's name, then the status line above it.
        let mut y = top - 8.0 * k;
        if let Some(slot) = v.slots.get(v.selected).filter(|_| v.name_alpha > 0.0) {
            let a = (v.name_alpha.clamp(0.0, 1.0) * 255.0) as u8;
            shadowed(
                p,
                egui::pos2(rect.center().x, y),
                egui::Align2::CENTER_BOTTOM,
                slot.name,
                16.0 * k,
                Color32::from_rgba_unmultiplied(255, 255, 255, a),
            );
            y -= 22.0 * k;
        }
        if let Some(s) = v.status {
            shadowed(
                p,
                egui::pos2(rect.center().x, y),
                egui::Align2::CENTER_BOTTOM,
                s,
                15.0 * k,
                Color32::from_rgb(255, 240, 160),
            );
        }
        if let Some(f) = v.fps.filter(|_| v.debug.is_none()) {
            shadowed(
                p,
                rect.right_top() + egui::vec2(-8.0, 8.0),
                egui::Align2::RIGHT_TOP,
                &format!("{f:.0} FPS"),
                14.0,
                Color32::WHITE,
            );
        }
        if let Some((l, r)) = v.debug {
            debug_column(
                p,
                rect.left_top() + egui::vec2(6.0, 6.0),
                egui::Align2::LEFT_TOP,
                l,
            );
            debug_column(
                p,
                rect.right_top() + egui::vec2(-6.0, 6.0),
                egui::Align2::RIGHT_TOP,
                r,
            );
        }
    });
}

/// A slot's item: its icon (or the first letters of its name) and, for
/// more than one, the count in the corner.
fn item_in(p: &egui::Painter, r: egui::Rect, slot: &HudSlot<'_>, k: f32) {
    let inner = r.shrink(4.0 * k);
    match slot.icon {
        Some(id) => {
            p.image(
                id,
                inner,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            let short: String = slot.name.chars().take(3).collect();
            p.text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                short,
                egui::FontId::proportional(13.0 * k),
                Color32::WHITE,
            );
        }
    }
    if slot.count > 1 {
        shadowed(
            p,
            r.right_bottom() - egui::vec2(3.0, 1.0) * k,
            egui::Align2::RIGHT_BOTTOM,
            &slot.count.to_string(),
            13.0 * k,
            Color32::WHITE,
        );
    }
}

/// What the inventory screen shows (T1-58).
pub struct InventoryView<'a> {
    /// All [`sim::inventory::SLOTS`] slots, the hotbar first (counts
    /// already without the items on the cursor).
    pub slots: &'a [HudSlot<'a>],
    /// Creative: every item of the build, filtered by the search.
    pub catalog: Option<&'a [HudSlot<'a>]>,
    /// The items on the cursor.
    pub cursor: Option<HudSlot<'a>>,
    /// The selected hotbar slot.
    pub selected: usize,
    /// Size, × (the HUD scale).
    pub scale: f32,
}

/// A click in the inventory screen (T1-58).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InventoryClick {
    /// On inventory slot `index`; `right` for the right button.
    Slot {
        /// The slot.
        index: usize,
        /// Right button.
        right: bool,
    },
    /// On the catalog's item `index` (or its empty space: `None`).
    Catalog {
        /// The item, in the filtered catalog.
        index: Option<usize>,
        /// Right button.
        right: bool,
    },
}

/// Draws one clickable slot; returns the click on it.
fn inventory_slot(
    ui: &mut Ui,
    slot: &HudSlot<'_>,
    size: f32,
    k: f32,
    selected: bool,
) -> Option<bool> {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
    let p = ui.painter();
    let hover = resp.hovered();
    p.rect_filled(
        r,
        0.0,
        if hover {
            Color32::from_gray(95)
        } else {
            Color32::from_gray(55)
        },
    );
    p.rect_stroke(
        r.shrink(0.5),
        0.0,
        egui::Stroke::new(1.0, Color32::from_gray(25)),
        egui::StrokeKind::Inside,
    );
    if selected {
        p.rect_stroke(
            r,
            0.0,
            egui::Stroke::new(2.0 * k, Color32::WHITE),
            egui::StrokeKind::Inside,
        );
    }
    if !slot.name.is_empty() {
        item_in(p, r, slot, k);
    }
    if !slot.name.is_empty() {
        resp.clone().on_hover_text(slot.name);
    }
    if resp.clicked() {
        Some(false)
    } else if resp.secondary_clicked() {
        Some(true)
    } else {
        None
    }
}

/// The inventory screen (E, T1-58): in creative the catalog of every item
/// with a search field over the player's three rows and hotbar. Returns the
/// click of this frame.
pub fn inventory_screen(
    ui: &mut Ui,
    v: &InventoryView<'_>,
    t: &client::i18n::Strings,
    search: &mut String,
) -> Option<InventoryClick> {
    let k = v.scale.clamp(HUD_SCALE.0, HUD_SCALE.1);
    let size = SLOT * k;
    let mut click = None;
    // Dim the world behind.
    let screen = ui.ctx().content_rect();
    ui.painter()
        .rect_filled(screen, 0.0, Color32::from_black_alpha(110));
    egui::Window::new(t.get("inventory.title"))
        .id(egui::Id::unique("inventory"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ui.ctx(), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            if let Some(catalog) = v.catalog {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(t.get("inventory.catalog")).strong());
                    ui.add(
                        egui::TextEdit::singleline(search)
                            .hint_text(t.get("inventory.search"))
                            .desired_width(size * 5.0),
                    );
                });
                let rows = catalog.len().div_ceil(9).max(1);
                let (area, resp) = ui.allocate_exact_size(
                    egui::vec2(size * 9.0 + 16.0, size * rows.min(5) as f32 + 4.0),
                    egui::Sense::click(),
                );
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
                egui::ScrollArea::vertical()
                    .id_salt("catalog")
                    .max_height(area.height())
                    .show(&mut child, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                        for (row, items) in catalog.chunks(9).enumerate() {
                            ui.horizontal(|ui| {
                                for (col, slot) in items.iter().enumerate() {
                                    if let Some(right) = inventory_slot(ui, slot, size, k, false) {
                                        click = Some(InventoryClick::Catalog {
                                            index: Some(row * 9 + col),
                                            right,
                                        });
                                    }
                                }
                            });
                        }
                    });
                if click.is_none() && (resp.clicked() || resp.secondary_clicked()) {
                    click = Some(InventoryClick::Catalog {
                        index: None,
                        right: resp.secondary_clicked(),
                    });
                }
                ui.small(t.get("inventory.delete_hint"));
                ui.add_space(6.0 * k);
            }
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            let row = |ui: &mut Ui,
                       range: std::ops::Range<usize>,
                       click: &mut Option<InventoryClick>| {
                ui.horizontal(|ui| {
                    for i in range {
                        let Some(slot) = v.slots.get(i) else { continue };
                        if let Some(right) = inventory_slot(ui, slot, size, k, i == v.selected) {
                            *click = Some(InventoryClick::Slot { index: i, right });
                        }
                    }
                });
            };
            for r in 1..4 {
                row(ui, r * 9..r * 9 + 9, &mut click);
            }
            ui.add_space(6.0 * k);
            row(ui, 0..9, &mut click);
        });
    // The items on the cursor follow the pointer, over everything.
    if let (Some(c), Some(pos)) = (v.cursor, ui.ctx().pointer_latest_pos()) {
        let p = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("inventory_cursor"),
        ));
        let r = egui::Rect::from_center_size(pos, egui::vec2(size, size));
        item_in(&p, r, &c, k);
    }
    click
}

/// The game mode switcher (hold F4, T1-58): the modes in a row, the one
/// releasing F4 chooses framed.
pub fn mode_switcher(
    ui: &mut Ui,
    names: &[&str],
    current: usize,
    highlighted: usize,
    t: &client::i18n::Strings,
    scale: f32,
) {
    let k = scale.clamp(HUD_SCALE.0, HUD_SCALE.1);
    egui::Area::new(egui::Id::unique("mode_switcher"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 80.0 * k))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .fill(Color32::from_black_alpha(190))
                .inner_margin(12.0 * k)
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(t.get("mode_switch.title"))
                                .size(16.0 * k)
                                .color(Color32::WHITE),
                        );
                        ui.add_space(6.0 * k);
                        ui.horizontal(|ui| {
                            for (i, name) in names.iter().enumerate() {
                                let mut text = RichText::new(*name).size(18.0 * k);
                                text = if i == highlighted {
                                    text.strong().color(Color32::WHITE)
                                } else {
                                    text.color(Color32::from_gray(150))
                                };
                                if i == current {
                                    text = text.underline();
                                }
                                let frame = egui::Frame::new()
                                    .inner_margin(egui::vec2(14.0, 8.0) * k)
                                    .stroke(egui::Stroke::new(
                                        2.0 * k,
                                        if i == highlighted {
                                            Color32::WHITE
                                        } else {
                                            Color32::from_gray(70)
                                        },
                                    ));
                                frame.show(ui, |ui| ui.label(text));
                            }
                        });
                        ui.add_space(6.0 * k);
                        ui.label(
                            RichText::new(t.get("mode_switch.hint"))
                                .size(12.0 * k)
                                .color(Color32::from_gray(200)),
                        );
                    });
                });
        });
}

/// Text with a one-pixel dark shadow.
fn shadowed(
    p: &egui::Painter,
    pos: egui::Pos2,
    align: egui::Align2,
    text: &str,
    size: f32,
    color: Color32,
) {
    let font = egui::FontId::proportional(size);
    let shadow = Color32::from_black_alpha(color.a().min(200));
    p.text(
        pos + egui::vec2(1.0, 1.0),
        align,
        text,
        font.clone(),
        shadow,
    );
    p.text(pos, align, text, font, color);
}

/// Debug lines, each on its own translucent dark background.
fn debug_column(p: &egui::Painter, at: egui::Pos2, align: egui::Align2, text: &str) {
    let font = egui::FontId::monospace(13.0);
    let mut y = at.y;
    for line in text.lines() {
        if line.is_empty() {
            y += 6.0;
            continue;
        }
        let galley = p.layout_no_wrap(line.to_owned(), font.clone(), Color32::WHITE);
        let size = galley.size();
        let x = if align == egui::Align2::RIGHT_TOP {
            at.x - size.x
        } else {
            at.x
        };
        let r = egui::Rect::from_min_size(egui::pos2(x, y), size).expand2(egui::vec2(2.0, 0.5));
        p.rect_filled(r, 0.0, Color32::from_black_alpha(130));
        p.galley(egui::pos2(x, y), galley, Color32::WHITE);
        y += size.y + 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A HUD with one stone slot whose name is showing.
    fn stone_hud() -> HudView<'static> {
        const SLOTS: [HudSlot<'static>; 1] = [HudSlot {
            name: "Stone",
            icon: None,
            count: 12,
        }];
        HudView {
            slots: &SLOTS,
            name_alpha: 1.0,
            ..HudView::default()
        }
    }

    #[test]
    fn search_finds_options_by_name_and_note_in_the_menu_language() {
        let en = english();
        let names = |q: &str| -> Vec<&str> { search(&en, q).iter().map(|e| e.name).collect() };
        assert!(names("").is_empty());
        // By name, any letter case.
        assert_eq!(names("FOG"), ["settings.name.fog"]);
        // By note: "fullscreen" is also in the F11 note.
        assert!(names("f11").contains(&"settings.name.fullscreen"));
        // Every word must match.
        assert_eq!(names("smooth lighting"), ["settings.name.smooth_lighting"]);
        assert!(names("smooth zebra").is_empty());
        // Settings on other tabs are found as buttons.
        let lang = search(&en, "language");
        assert!(
            lang.iter()
                .any(|e| e.opt.is_none() && e.tab == SettingsTab::Other)
        );
        // Every option drawn on a page has an entry with a name and, where
        // it costs something, a cost.
        for e in ENTRIES {
            assert_ne!(en.get(e.name), e.name, "missing string {}", e.name);
            if let Some(n) = e.note {
                assert_ne!(en.get(n), n, "missing string {n}");
            }
        }
    }

    fn english() -> client::i18n::Strings {
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        client::i18n::Strings::load(&mods, "en").expect("en")
    }

    /// Text drawn in a frame, with the rectangle it is clipped to.
    fn visible_texts(full: &egui::FullOutput) -> Vec<String> {
        full.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if s.clip_rect.is_positive() => {
                    let r = t.visual_bounding_rect();
                    s.clip_rect
                        .intersects(r)
                        .then(|| t.galley.text().to_owned())
                }
                _ => None,
            })
            .collect()
    }

    fn frame(ctx: &egui::Context, f: impl FnMut(&mut Ui)) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, f);
        // No renderer here to apply the font atlas.
        full.textures_delta.clear();
        full
    }

    #[test]
    fn pause_screen_shows_over_the_hud() {
        let ctx = egui::Context::default();
        // Two frames: egui sizes some widgets on the second.
        let mut texts = Vec::new();
        for _ in 0..2 {
            let full = frame(&ctx, |ui| {
                hud(&mut layer(ui), &stone_hud());
                let _ = pause(&mut layer(ui), &english());
            });
            texts = visible_texts(&full);
        }
        for want in [
            "Game menu",
            "Back to game",
            "Settings",
            "Save and quit to title",
        ] {
            assert!(
                texts.iter().any(|t| t == want),
                "{want} not visible in {texts:?}"
            );
        }
        assert!(texts.iter().any(|t| t == "Stone"), "the HUD is still drawn");
    }

    #[test]
    fn panels_drawn_into_one_ui_hide_the_second() {
        // The reference for `layer`: without it the pause screen was clipped away.
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let full = frame(&ctx, |ui| {
                hud(ui, &stone_hud());
                let _ = pause(ui, &english());
            });
            texts = visible_texts(&full);
        }
        assert!(!texts.iter().any(|t| t == "Back to game"), "{texts:?}");
    }

    #[test]
    fn test_mode_fills_the_scenario_and_checks_the_overrides() {
        let core =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../mods/core/data");
        let (scenarios, errors) = client::scenario::load(&[core]);
        assert!(errors.is_empty(), "{errors:?}");
        let mut menu = Menu::new(
            std::env::temp_dir().join("client-menu-test-mode"),
            &Settings::default(),
        );
        menu.scenarios = scenarios;
        let i = menu
            .scenarios
            .iter()
            .position(|s| s.name == "fly-default")
            .expect("fly-default is built in");
        menu.choose_scenario(i);
        let built_in = menu.scenarios[i].clone();
        assert_eq!(menu.test_speed, built_in.speed);
        assert_eq!(menu.test_seconds, built_in.seconds);
        menu.test_speed = 20.0;
        menu.test_seconds = 12.0;
        let run = menu.test_run().expect("valid overrides");
        assert_eq!(
            (run.name.as_str(), run.speed, run.seconds),
            ("fly-default", 20.0, 12.0)
        );
        assert!(run.screenshots.iter().all(|t| *t <= 12.0));
        menu.test_speed = 10_000.0;
        let e = menu.test_run().expect_err("too fast");
        assert!(e.contains("speed"), "{e}");
        // A walking route keeps its own pace: the speed field is not used.
        let walk = menu
            .scenarios
            .iter()
            .position(|s| s.name == "sprint-line")
            .expect("sprint-line is built in");
        menu.choose_scenario(walk);
        menu.test_speed = 10_000.0;
        assert!(menu.test_run().is_ok());
    }

    #[test]
    fn the_shader_tab_shows_the_pack_cost_and_offers_the_built_in_look() {
        let dir = std::env::temp_dir().join(format!("client-menu-gpu-{}", std::process::id()));
        let worlds = dir.join("worlds");
        std::fs::create_dir_all(&worlds).expect("dir");
        let settings = Settings {
            shader_pack: Some("heavy".into()),
            ..Settings::default()
        };
        let mut menu = Menu::new(worlds, &settings);
        menu.set_strings(english());
        menu.open_settings_from_game(&settings, SettingsTab::Shaders);
        menu.pack_gpu = Some(PackGpu {
            pack: "heavy".into(),
            stages: vec![("shadow", 12.0), ("composite", 9.0)],
            over_budget: true,
        });
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let full = frame(&ctx, |ui| {
                let _ = menu.show(&mut layer(ui), &settings);
            });
            texts = visible_texts(&full);
        }
        for want in [
            "shadow",
            "12.00 ms",
            "Total 21.0 ms per frame (budget 16.7 ms at 60 FPS)",
            "Use the built-in look",
        ] {
            assert!(
                texts.iter().any(|t| t == want),
                "{want} not visible in {texts:?}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_over_the_game_show_their_tabs_and_preview_changes() {
        let dir = std::env::temp_dir().join(format!("client-menu-{}", std::process::id()));
        let worlds = dir.join("worlds");
        std::fs::create_dir_all(&worlds).expect("dir");
        let settings = Settings::default();
        let mut menu = Menu::new(worlds, &settings);
        menu.set_strings(english());
        menu.open_settings_from_game(&settings, SettingsTab::Graphics);
        assert!(menu.in_game_screen());
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let full = frame(&ctx, |ui| {
                hud(&mut layer(ui), &stone_hud());
                let a = menu.show(&mut layer(ui), &settings);
                assert!(matches!(a, MenuAction::None), "nothing changed yet");
            });
            texts = visible_texts(&full);
        }
        for want in [
            "Graphics",
            "Display",
            "Shaders",
            "Resource packs",
            "Back",
            "Render distance: 12 chunks",
            "Far view (LOD): 128 chunks",
        ] {
            assert!(
                texts.iter().any(|t| t == want),
                "{want} not visible in {texts:?}"
            );
        }
        // A change that applies at once comes back as a preview, packs kept.
        menu.draft.render_distance = Some(20);
        menu.draft.max_fps = 120;
        menu.draft.shader_pack = Some("x".into());
        let full = frame(&ctx, |ui| match menu.show(&mut layer(ui), &settings) {
            MenuAction::PreviewSettings(s) => {
                assert_eq!(s.render().render_distance, 20);
                assert_eq!(s.max_fps, 120);
                assert_eq!(s.shader_pack, None, "packs apply on Back");
            }
            _ => panic!("expected a preview"),
        });
        drop(full);
        // Esc saves everything and returns to the pause screen.
        assert!(matches!(
            menu.back_from_game_screen(),
            MenuAction::SaveSettings(s) if s.shader_pack.as_deref() == Some("x")
        ));
        assert!(!menu.in_game_screen());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Draws the in-game screens to PNGs in `$MENU_PREVIEW_DIR` on a
    /// software or real GPU (a look, not a check):
    /// `MENU_PREVIEW_DIR=out cargo test -p client --bin client menu_preview -- --ignored`.
    #[test]
    #[ignore = "needs a GPU adapter; writes PNGs"]
    fn menu_preview() {
        const W: u32 = 1280;
        const H: u32 = 720;
        let out = PathBuf::from(std::env::var_os("MENU_PREVIEW_DIR").expect("MENU_PREVIEW_DIR"));
        std::fs::create_dir_all(&out).expect("dir");
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).expect("device");
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut egui_rpass =
            egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
        let settings = Settings::default();
        let dir = out.join("data");
        let mut menu = Menu::new(dir.join("worlds"), &settings);
        // MENU_PREVIEW_LANG=uk shows the Ukrainian strings (T1-40).
        let lang = std::env::var("MENU_PREVIEW_LANG").unwrap_or_else(|_| "en".into());
        let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
        menu.set_strings(client::i18n::Strings::load(&mods, &lang).expect("strings"));
        let ctx = egui::Context::default();
        // The in-game HUD with real block icons (T1-49).
        let reg = mods
            .registry_builder()
            .expect("blocks")
            .build()
            .expect("registry");
        let textures =
            client::textures::build(&reg, &client::textures::read_mod_faces(&mods), &mut []);
        let n = client::textures::ICON_SIZE;
        let hotbar = [
            "stone",
            "dirt",
            "grass_block",
            "cobblestone",
            "oak_planks",
            "oak_log",
            "glass",
            "torch",
            "glowstone",
        ];
        let icons: Vec<egui::TextureHandle> = hotbar
            .iter()
            .map(|b| {
                let id = reg.state_id(&format!("core:{b}")).expect("block");
                let flat = reg.props(id).collision == world::registry::Collision::None;
                let rgba =
                    client::textures::block_icon(&textures, usize::from(id.0), flat).expect("icon");
                ctx.load_texture(
                    *b,
                    egui::ColorImage::from_rgba_unmultiplied([n, n], &rgba),
                    egui::TextureOptions::NEAREST,
                )
            })
            .collect();
        let names: Vec<String> = hotbar
            .iter()
            .map(|b| menu.strings().get(&format!("block.core.{b}")).to_owned())
            .collect();
        let scenes: [(&str, Option<SettingsTab>); 14] = [
            ("inventory-creative", None),
            ("inventory-survival", None),
            ("mode-switcher", None),
            ("hud", None),
            ("hud-debug", None),
            ("hud-large", None),
            ("pause", None),
            ("settings-graphics", Some(SettingsTab::Graphics)),
            ("settings-advanced", Some(SettingsTab::Advanced)),
            ("settings-dynamic-light", Some(SettingsTab::DynamicLight)),
            ("settings-gpu", Some(SettingsTab::Gpu)),
            ("settings-controls", Some(SettingsTab::Controls)),
            ("settings-shaders", Some(SettingsTab::Shaders)),
            ("settings-search", Some(SettingsTab::Graphics)),
        ];
        let mut clock = 0.0_f64;
        for (name, tab) in scenes {
            if let Some(t) = tab {
                menu.open_settings_from_game(&settings, t);
            }
            if name == "settings-search" {
                menu.search = menu.strings().get("settings.name.fog").to_lowercase();
            }
            let mut full = None;
            for _ in 0..3 {
                // Time moves on, so window fade-ins finish.
                clock += 1.0;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(W as f32, H as f32),
                    )),
                    time: Some(clock),
                    ..Default::default()
                };
                let f = ctx.run_ui(raw, |ui| {
                    if name.starts_with("inventory") || name == "mode-switcher" {
                        // T1-58: the inventory screen and the F4 switcher.
                        let hotbar: Vec<HudSlot<'_>> = names
                            .iter()
                            .zip(&icons)
                            .enumerate()
                            .map(|(k, (name, i))| HudSlot {
                                name,
                                icon: Some(i.id()),
                                count: [1, 64, 12, 1, 33, 7, 1, 16, 2][k],
                            })
                            .collect();
                        let mut all = hotbar.clone();
                        for i in 9..36 {
                            all.push(if i % 4 == 0 {
                                hotbar[i % 9]
                            } else {
                                HudSlot {
                                    name: "",
                                    icon: None,
                                    count: 0,
                                }
                            });
                        }
                        hud(
                            &mut layer(ui),
                            &HudView {
                                slots: &hotbar,
                                selected: 2,
                                ..HudView::default()
                            },
                        );
                        if name == "mode-switcher" {
                            let modes = [
                                menu.strings().get("game_mode.survival"),
                                menu.strings().get("game_mode.creative"),
                            ];
                            mode_switcher(&mut layer(ui), &modes, 0, 1, menu.strings(), 1.0);
                            return;
                        }
                        let catalog: Vec<HudSlot<'_>> = hotbar
                            .iter()
                            .chain(hotbar.iter())
                            .map(|h| HudSlot { count: 0, ..*h })
                            .collect();
                        let mut search = String::new();
                        let _ = inventory_screen(
                            &mut layer(ui),
                            &InventoryView {
                                slots: &all,
                                catalog: (name == "inventory-creative").then_some(&catalog[..]),
                                cursor: None,
                                selected: 2,
                                scale: 1.0,
                            },
                            menu.strings(),
                            &mut search,
                        );
                        return;
                    }
                    if name.starts_with("hud") {
                        let slots: Vec<HudSlot<'_>> = names
                            .iter()
                            .zip(&icons)
                            .enumerate()
                            .map(|(k, (name, i))| HudSlot {
                                name,
                                icon: Some(i.id()),
                                count: [1, 64, 12, 1, 33, 7, 1, 16, 2][k],
                            })
                            .collect();
                        let left = "60 FPS (16.7 ms/frame)\n\nXYZ: 12.500 / 71.000 / -40.250\nBlock: 12 71 -41\nChunk: 12 7 7 in column 0 -3\nFacing: north (−Z) (yaw 3.0°, pitch -20.0°)\nLight: 0 block, 15 sky\nLooking at: core:grass_block at 12 70 -44";
                        let right = "GPU: preview\ntextures: fallback 90, 16 px";
                        hud(
                            &mut layer(ui),
                            &HudView {
                                fps: Some(60.0),
                                slots: &slots,
                                selected: 2,
                                name_alpha: 1.0,
                                debug: (name == "hud-debug").then_some((left, right)),
                                status: None,
                                loading: None,
                                hidden: false,
                                scale: if name == "hud-large" { 1.5 } else { 1.0 },
                            },
                        );
                        return;
                    }
                    let slots =
                        ["Stone", "Dirt", "Planks"].map(|name| HudSlot {
                            name,
                            icon: None,
                            count: 1,
                        });
                    hud(
                        &mut layer(ui),
                        &HudView {
                            fps: Some(144.0),
                            slots: &slots,
                            selected: 1,
                            ..HudView::default()
                        },
                    );
                    if tab.is_some() {
                        let _ = menu.show(&mut layer(ui), &settings);
                    } else {
                        let _ = pause(&mut layer(ui), menu.strings());
                    }
                });
                // Every frame's texture updates go to the GPU.
                for (id, deltas) in &f.textures_delta.set {
                    for delta in deltas {
                        egui_rpass.update_texture(&device, &queue, *id, delta);
                    }
                }
                if let Some(mut old) = full.replace(f) {
                    old.textures_delta.clear();
                }
            }
            let mut full = full.expect("frame");
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: W,
                    height: H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = target.create_view(&Default::default());
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(W * H * 4),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let screen = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [W, H],
                pixels_per_point: full.pixels_per_point,
            };
            let jobs = ctx.tessellate(std::mem::take(&mut full.shapes), full.pixels_per_point);
            full.textures_delta.clear();
            let mut enc = device.create_command_encoder(&Default::default());
            let _ = egui_rpass.update_buffers(&device, &queue, &mut enc, &jobs, &screen);
            {
                // A sky-and-sand stand-in for the game behind the menu.
                let mut pass = enc
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.35,
                                    g: 0.5,
                                    b: 0.7,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                egui_rpass.render(&mut pass, &jobs, &screen);
            }
            enc.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(W * 4),
                        rows_per_image: Some(H),
                    },
                },
                wgpu::Extent3d {
                    width: W,
                    height: H,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([enc.finish()]);
            buf.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(std::time::Duration::from_secs(120)),
                })
                .expect("poll");
            let data = buf.slice(..).get_mapped_range().expect("mapped").to_vec();
            let file = std::fs::File::create(out.join(format!("{name}.png"))).expect("png");
            let mut png = png::Encoder::new(std::io::BufWriter::new(file), W, H);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()
                .expect("header")
                .write_image_data(&data)
                .expect("data");
        }
    }
}
