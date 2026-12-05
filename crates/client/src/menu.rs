//! Menu screens (the in-game launcher, ADR-0010) and the in-game overlay.

use std::path::PathBuf;

use auth::Identity;
use client::packs::{self, ShaderPack};
use client::settings::Settings;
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
    /// About and the legal notice.
    About,
    /// Multiplayer: direct connect, the server list, LAN servers (T2-08).
    Multiplayer,
}

/// What the player asked for.
pub enum MenuAction {
    /// Nothing.
    None,
    /// Open a world.
    Play(PathBuf),
    /// Join a server (`host[:port]`).
    Join(String),
    /// The settings screen was left: save and apply everything (packs too).
    SaveSettings(Settings),
    /// A setting that applies at once changed (render distance, frame
    /// rate, …): apply it without saving ([`Settings::with_live`]).
    PreviewSettings(Settings),
    /// Leave the game.
    Quit,
}

/// Menu state.
pub struct Menu {
    /// Open screen.
    pub screen: Screen,
    worlds_root: PathBuf,
    worlds: Vec<(PathBuf, WorldInfo)>,
    new_name: String,
    new_seed: String,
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
    /// The settings screen was opened from the pause screen.
    settings_from_game: bool,
    /// The open settings tab.
    tab: SettingsTab,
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
            settings_from_game: false,
            tab: SettingsTab::Graphics,
            distance_drag: None,
            screen: Screen::Main,
            worlds: worlds::list(&worlds_root),
            worlds_root,
            new_name: "New world".into(),
            new_seed: String::new(),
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
                if !self.new_build.is_empty() {
                    let mut info = WorldInfo::load(&dir)?;
                    info.build = Some(self.new_build.clone());
                    info.save(&dir)?;
                }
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
                        for (tab, name) in SettingsTab::ALL {
                            let on = self.tab == tab;
                            if ui
                                .add_sized([SIDE, 28.0], egui::Button::selectable(on, t.get(name)))
                                .clicked()
                            {
                                self.tab = tab;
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
                    .id_salt(("settings", self.tab))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width() - 12.0);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| match self.tab {
                            SettingsTab::Graphics => self.graphics_tab(ui),
                            SettingsTab::Display => self.display_tab(ui),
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

    fn graphics_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);

        let d = &mut self.draft;
        // Render distance: whole chunks, applied when the slider is let go.
        let mut chunks = self
            .distance_drag
            .unwrap_or_else(|| d.render().render_distance);
        let r = labeled_slider(
            ui,
            &t.fmt("settings.render_distance", &[&chunks]),
            egui::Slider::new(&mut chunks, MIN_RENDER_DISTANCE..=MAX_RENDER_DISTANCE).step_by(1.0),
        );
        if r.dragged() {
            self.distance_drag = Some(chunks);
        } else if r.changed() || r.drag_stopped() || self.distance_drag.is_some() {
            d.render_distance = Some(chunks);
            self.distance_drag = None;
        }
        // Far view (T1-28): height-tile LOD past the render distance.
        let far = d.far_view;
        labeled_slider(
            ui,
            &if far == 0 {
                t.get("settings.far_off").to_owned()
            } else if far <= d.render().render_distance {
                t.fmt("settings.far_hidden", &[&far])
            } else {
                t.fmt("settings.far", &[&far])
            },
            egui::Slider::new(&mut d.far_view, 0..=MAX_FAR_VIEW).step_by(f64::from(FAR_VIEW_STEP)),
        );
        ui.small(t.get("settings.far_note"));
    }

    fn display_tab(&mut self, ui: &mut Ui) {
        let t = std::sync::Arc::clone(&self.strings);

        let d = &mut self.draft;
        // As in the original game: steps of 10, the last one is unlimited.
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
        if labeled_slider(
            ui,
            &shown,
            egui::Slider::new(&mut fps, 10..=UNLIMITED_FPS).step_by(10.0),
        )
        .changed()
        {
            d.max_fps = if fps >= UNLIMITED_FPS { 0 } else { fps };
        }
        ui.checkbox(&mut d.vsync, t.get("settings.vsync"));
        ui.checkbox(&mut d.show_fps, t.get("settings.show_fps"));
        ui.add_space(8.0);
        let fov = d.fov_degrees;
        labeled_slider(
            ui,
            &t.fmt("settings.fov", &[&format!("{fov:.0}")]),
            egui::Slider::new(&mut d.fov_degrees, 50.0..=110.0).step_by(1.0),
        );
        ui.add_space(8.0);
        ui.label(RichText::new(t.get("settings.gpu_heading")).strong());
        ui.horizontal(|ui| {
            ui.label(t.get("settings.graphics_api"));
            egui::ComboBox::from_id_salt("backend")
                .selected_text(
                    d.gpu
                        .backend
                        .map_or(t.get("settings.automatic").to_owned(), |b| format!("{b:?}")),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.gpu.backend, None, t.get("settings.automatic"));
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
                    ui.selectable_value(&mut d.gpu.adapter_name, None, t.get("settings.automatic"));
                    for n in &self.gpu_names {
                        ui.selectable_value(&mut d.gpu.adapter_name, Some(n.clone()), n);
                    }
                });
        });
        ui.small(&self.gpu_line);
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
    /// Render distance, far view, quality preset.
    Graphics,
    /// Frame rate, vsync, field of view, GPU.
    Display,
    /// Mouse and keys.
    Controls,
    /// Resource packs (enable, order).
    ResourcePacks,
    /// Shader pack (choose, options).
    Shaders,
    /// Autosave and textures.
    Other,
}

impl SettingsTab {
    const ALL: [(Self, &'static str); 6] = [
        (Self::Graphics, "settings.tab.graphics"),
        (Self::Display, "settings.tab.display"),
        (Self::Controls, "settings.tab.controls"),
        (Self::ResourcePacks, "settings.tab.resource_packs"),
        (Self::Shaders, "settings.tab.shaders"),
        (Self::Other, "settings.tab.other"),
    ];
}

/// The frame-rate slider's last step: no cap.
const UNLIMITED_FPS: u32 = 260;
/// The far view slider's range and step, in chunks (0 = off).
const MAX_FAR_VIEW: u32 = 1024;
const FAR_VIEW_STEP: u32 = 32;

/// The dark see-through box the in-game screens are drawn in.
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
        for (key, what) in [
            "move",
            "jump",
            "down",
            "sprint",
            "fly_speed",
            "use",
            "hotbar",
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

/// Crosshair, hotbar and the optional debug text.
pub fn hud(
    ui: &mut Ui,
    fps: Option<f32>,
    hotbar: &[&str],
    selected: usize,
    debug: Option<&str>,
    status: Option<&str>,
    loading: Option<&str>,
) {
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let rect = ui.max_rect();
        let c = rect.center();
        let p = ui.painter();
        let stroke = egui::Stroke::new(2.0, Color32::WHITE);
        p.line_segment([c - egui::vec2(8.0, 0.0), c + egui::vec2(8.0, 0.0)], stroke);
        p.line_segment([c - egui::vec2(0.0, 8.0), c + egui::vec2(0.0, 8.0)], stroke);
        let text: Vec<String> = hotbar
            .iter()
            .enumerate()
            .map(|(i, n)| {
                if i == selected {
                    format!("[{} {n}]", i + 1)
                } else {
                    format!("{} {n}", i + 1)
                }
            })
            .collect();
        p.text(
            rect.center_bottom() - egui::vec2(0.0, 16.0),
            egui::Align2::CENTER_BOTTOM,
            text.join("   "),
            egui::FontId::proportional(15.0),
            Color32::WHITE,
        );
        if let Some(s) = status {
            p.text(
                rect.center_bottom() - egui::vec2(0.0, 40.0),
                egui::Align2::CENTER_BOTTOM,
                s,
                egui::FontId::proportional(15.0),
                Color32::from_rgb(255, 240, 160),
            );
        }
        if let Some(loading) = loading {
            p.text(
                c + egui::vec2(0.0, 40.0),
                egui::Align2::CENTER_CENTER,
                loading,
                egui::FontId::proportional(22.0),
                Color32::WHITE,
            );
        }
        if let Some(f) = fps {
            p.text(
                rect.right_top() + egui::vec2(-8.0, 8.0),
                egui::Align2::RIGHT_TOP,
                format!("{f:.0} FPS"),
                egui::FontId::monospace(14.0),
                Color32::WHITE,
            );
        }
        if let Some(d) = debug {
            p.text(
                rect.left_top() + egui::vec2(8.0, 8.0),
                egui::Align2::LEFT_TOP,
                d,
                egui::FontId::monospace(13.0),
                Color32::WHITE,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
                hud(&mut layer(ui), None, &["stone"], 0, None, None, None);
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
        assert!(
            texts.iter().any(|t| t.contains("stone")),
            "the HUD is still drawn"
        );
    }

    #[test]
    fn panels_drawn_into_one_ui_hide_the_second() {
        // The reference for `layer`: without it the pause screen was clipped away.
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let full = frame(&ctx, |ui| {
                hud(ui, None, &["stone"], 0, None, None, None);
                let _ = pause(ui, &english());
            });
            texts = visible_texts(&full);
        }
        assert!(!texts.iter().any(|t| t == "Back to game"), "{texts:?}");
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
                hud(&mut layer(ui), None, &["stone"], 0, None, None, None);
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
        let scenes: [(&str, Option<SettingsTab>); 5] = [
            ("pause", None),
            ("settings-graphics", Some(SettingsTab::Graphics)),
            ("settings-display", Some(SettingsTab::Display)),
            ("settings-controls", Some(SettingsTab::Controls)),
            ("settings-shaders", Some(SettingsTab::Shaders)),
        ];
        for (name, tab) in scenes {
            if let Some(t) = tab {
                menu.open_settings_from_game(&settings, t);
            }
            let mut full = None;
            for _ in 0..3 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(W as f32, H as f32),
                    )),
                    ..Default::default()
                };
                let f = ctx.run_ui(raw, |ui| {
                    hud(
                        &mut layer(ui),
                        Some(144.0),
                        &["stone", "dirt", "planks"],
                        1,
                        None,
                        None,
                        None,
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
