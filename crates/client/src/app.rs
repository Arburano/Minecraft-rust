//! The window, the frame loop, input, and the switch between the menu and a
//! running world.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use client::mod_sync::{self, Job, SyncRequest, Synced};
use client::session::{Session, SessionConfig};
use client::settings::{GUI_SCALE, Settings};
use modsync::Plan;
use render::selection::select_for_surface;
use render::terrain::renderer::{DEPTH_FORMAT, TerrainPath};
use sim::inventory::{GameMode, ItemStack};
use sim::physics::PlayerInput;
use winit::application::ApplicationHandler;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

use crate::menu::{self, Menu, MenuAction, PauseAction};
use crate::view::{SKY, WorldView};

const TICK: Duration = Duration::from_millis(50);

/// Command-line options the app needs.
pub struct Options {
    /// Settings, worlds and caches.
    pub data_dir: PathBuf,
    /// The default build's mods (ADR-0017): new worlds and servers use it;
    /// a world created with another build opens with that one (T1-17).
    pub mods: world::ModSet,
    /// Where other builds' mods are looked up (`--mods-dir`).
    pub mods_dir: Option<PathBuf>,
    /// Offline name from the command line (overrides the saved one).
    pub offline_name: Option<String>,
    /// Print the time to the first menu frame and exit.
    pub measure_startup: bool,
    /// Process start, for the startup measurement.
    pub start: Instant,
    /// Open (or create) this world right away (testing and screenshots).
    pub autoplay: Option<String>,
    /// Save a screenshot after this many frames in the current state, then exit.
    pub screenshot: Option<(PathBuf, u32)>,
    /// Ignore resource and shader packs (a pack broke the game).
    pub safe_mode: bool,
    /// Run this test-mode scenario, write its report, then exit (T1-66;
    /// the stage 1 exit route of T1-15 is one).
    pub test: Option<client::scenario::Scenario>,
    /// The build's test-mode scenarios, for the main menu's "Test mode".
    pub scenarios: Vec<client::scenario::Scenario>,
    /// Present without vsync (measurements).
    pub no_vsync: bool,
    /// Prefer the GPU whose name contains this text, for this run only.
    pub gpu: Option<String>,
    /// Join this server right away (T2-02; the multiplayer menu is T2-08).
    pub connect: Option<std::net::SocketAddr>,
    /// The file that tells the updater this version started (ADR-0010).
    pub ready_file: Option<PathBuf>,
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    depth: wgpu::TextureView,
    /// The world rendered off screen when a shader pack has a post pass.
    scene: Option<wgpu::TextureView>,
    /// The gamma pass and the image it reads (T1-55), while the gamma
    /// setting changes the picture.
    gamma: Option<(render::gamma::GammaPass, wgpu::TextureView)>,
    path: TerrainPath,
    egui: egui_wgpu::Renderer,
    /// Present modes the surface supports (T1-33: vsync picks among them).
    present_modes: Vec<wgpu::PresentMode>,
}

fn scene_view(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("scene"),
            size: wgpu::Extent3d {
                width: config.width.max(1),
                height: config.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn depth_view(device: &wgpu::Device, w: u32, h: u32) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            // Post passes of shader packs read depth.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

#[derive(Default)]
struct Keys {
    forward: bool,
    back: bool,
    left: bool,
    right: bool,
    jump: bool,
    sprint: bool,
    descend: bool,
    /// Time of the last jump press, for the double tap that toggles flight.
    last_jump: Option<Instant>,
    /// A double tap waiting for the next tick.
    toggle_fly: bool,
    /// Alt held: the zoom (T1-33).
    zoom: bool,
    /// The dig button held (T1-38).
    dig: bool,
}

/// The magnification Alt zooms to by default, and its range (T1-33).
const ZOOM_DEFAULT: f32 = 4.0;
const ZOOM_MIN: f32 = 2.0;
const ZOOM_MAX: f32 = 16.0;
/// How fast the zoom eases (1/s): about 90 % of the way in 0.15 s.
const ZOOM_RATE: f32 = 15.0;

/// The zoom `dt` seconds later, eased exponentially (in log space, so in
/// and out feel the same) towards `target`.
fn ease_zoom(zoom: f32, target: f32, dt: f32) -> f32 {
    let k = 1.0 - (-ZOOM_RATE * dt.max(0.0)).exp();
    let z = (zoom.ln() + (target.ln() - zoom.ln()) * k).exp();
    if (z - target).abs() < 1e-3 { target } else { z }
}

/// The vertical field of view (degrees) magnified `zoom` times.
fn zoomed_fov(fov_degrees: f32, zoom: f32) -> f32 {
    let half = (fov_degrees.to_radians() / 2.0).tan() / zoom.max(1.0);
    (2.0 * half.atan()).to_degrees()
}

/// What the far LOD refines for a zoom: `log2(zoom)` levels (a tile looks
/// as near as one `zoom` times closer), within the horizontal half angle of
/// the zoomed view plus a margin for turning.
fn zoom_lod(fov_degrees: f32, aspect: f32, zoom: f32) -> (u8, f64) {
    if zoom <= 1.0 {
        return (0, 0.0);
    }
    let levels = zoom.log2().round().clamp(0.0, f32::from(lod::MAX_LEVEL)) as u8;
    let v = zoomed_fov(fov_degrees, zoom).to_radians() / 2.0;
    let h = (v.tan() * aspect).atan();
    (levels, f64::from(h) * 1.5)
}

/// Two jump presses closer than this toggle flight.
const DOUBLE_TAP: Duration = Duration::from_millis(300);

impl Keys {
    fn input(&self) -> PlayerInput {
        let axis = |p: bool, n: bool| f64::from(u8::from(p)) - f64::from(u8::from(n));
        PlayerInput {
            forward: axis(self.forward, self.back),
            strafe: axis(self.right, self.left),
            jump: self.jump,
            sprint: self.sprint,
            descend: self.descend,
            toggle_fly: self.toggle_fly,
            fly_speed: 0.0,
            yaw: 0.0,
        }
    }
}

struct Game {
    session: Session,
    view: WorldView,
    keys: Keys,
    paused: bool,
    acc: Duration,
    /// Icons of every item (T1-49, T1-58).
    icons: HashMap<world::BlockStateId, egui::TextureHandle>,
    selected: usize,
    /// The inventory screen is open (E, T1-58).
    inv_open: bool,
    /// Items picked up in the inventory screen.
    cursor: Option<Cursor>,
    /// F4 held: the mode releasing it chooses (T1-58).
    switcher: Option<GameMode>,
    /// The game mode last shown, to announce a change.
    shown_mode: Option<GameMode>,
    /// The slot whose name shows over the hotbar, and since when.
    name_shown: (usize, Instant),
    debug: bool,
    /// F1: the HUD is hidden.
    hud_hidden: bool,
    /// The view's magnification now, eased towards the target (T1-33).
    zoom: f32,
    /// The magnification Alt zooms to (the wheel changes it while held).
    zoom_power: f32,
    frame_ms: f32,
    /// The shader pack's post pass, if it has one.
    post: Option<render::terrain::post::PostPass>,
    /// A hook version 2 pack's render graph, if one is active (T1-22).
    graph: Option<render::graph::exec::GraphRenderer>,
    /// The over-budget notice was shown for this graph.
    budget_warned: bool,
    /// Shader pack option values (`pack_option(i)`).
    pack_options: [f32; 32],
    started: Instant,
    /// A message over the hotbar for a few seconds.
    notice: Option<(String, Instant)>,
    /// When the world first became playable.
    playing_since: Option<Instant>,
}

/// Where the items on the inventory cursor come from (T1-58).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorFrom {
    /// An inventory slot: the items stay there until put down.
    Slot(u8),
    /// The creative catalog: endless.
    Catalog,
}

/// Items picked up in the inventory screen (T1-58).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    from: CursorFrom,
    stack: ItemStack,
}

/// The application.
pub struct App {
    opts: Options,
    settings: Settings,
    window: Option<Arc<Window>>,
    gpu: Option<Gpu>,
    egui_state: Option<egui_winit::State>,
    egui_ctx: egui::Context,
    menu: Menu,
    game: Option<Game>,
    last_frame: Instant,
    frames: u32,
    first_frame_done: bool,
    grabbed: bool,
    textures_line: String,
    /// The creative catalog's search text (T1-58).
    inv_search: String,
    bench: Option<crate::bench::Bench>,
    bench_world: Option<PathBuf>,
    /// The whole frame's GPU time during a test run (T1-66), when the
    /// device has timestamp queries.
    frame_timer: Option<render::graph::timing::FrameTimer>,
    /// The settings before a test run started from the menu (T1-66): put
    /// back when it ends, and nothing is saved meanwhile.
    menu_test_settings: Option<Settings>,
    /// Where the current frame's time goes (T1-25 spike attribution).
    cost: crate::bench::FrameCost,
    /// The mods of the world being played (its build may differ from the
    /// default, T1-17).
    play_mods: world::ModSet,
    /// A server being joined while its mods are synced (T3-07).
    joining: Option<Joining>,
}

/// Getting a server's mods (T3-07, `client::mod_sync`).
struct Joining {
    request: SyncRequest,
    step: JoinStep,
}

enum JoinStep {
    Check(Job<Plan>),
    Confirm(Box<Plan>),
    Install { job: Job<Synced>, total: u64 },
}

impl App {
    /// A new app with persisted settings.
    pub fn new(opts: Options) -> Self {
        let (mut settings, error) = Settings::load(&opts.data_dir.join("settings.toml"));
        if let Some(n) = &opts.offline_name {
            settings.offline_name = Some(n.clone());
        }
        if let Some(g) = &opts.gpu {
            settings.gpu.adapter_name = Some(g.clone());
        }
        // A test run's settings apply before the GPU starts (vsync) and are
        // never saved (`save_settings`).
        if let Some(t) = &opts.test {
            t.settings.apply(&mut settings);
        }
        let mut menu = Menu::new(opts.data_dir.join("worlds"), &settings);
        menu.set_build(opts.mods.presentation());
        menu.set_builds(
            world::modset::list_builds(opts.mods_dir.as_deref()),
            opts.mods.build(),
        );
        let play_mods = opts.mods.clone();
        menu.languages = client::i18n::languages(&opts.mods);
        menu.scenarios.clone_from(&opts.scenarios);
        let strings_error = load_strings(&mut menu, &opts.mods, &settings.language);
        menu.message = error
            .map(|e| menu.strings().fmt("settings.damaged", &[&e]))
            .or(strings_error);
        Self {
            opts,
            settings,
            window: None,
            gpu: None,
            egui_state: None,
            egui_ctx: egui::Context::default(),
            menu,
            game: None,
            last_frame: Instant::now(),
            frames: 0,
            first_frame_done: false,
            grabbed: false,
            textures_line: String::new(),
            inv_search: String::new(),
            bench: None,
            bench_world: None,
            frame_timer: None,
            menu_test_settings: None,
            cost: crate::bench::FrameCost::default(),
            play_mods,
            joining: None,
        }
    }

    /// Applies `s` (T1-30): render distance, far view and vsync at once, in
    /// a running world too; packs when they changed; `save` writes the file.
    fn apply_settings(&mut self, s: Settings, save: bool) {
        let old = std::mem::replace(&mut self.settings, s);
        if save {
            self.save_settings();
        }
        if old.vsync != self.settings.vsync
            && let Some(gpu) = &mut self.gpu
        {
            gpu.config.present_mode =
                present_mode(self.opts.no_vsync, self.settings.vsync, &gpu.present_modes);
            gpu.surface.configure(&gpu.device, &gpu.config);
        }
        if let Some(game) = &mut self.game {
            game.session.set_far_view(self.settings.far_view);
            game.session.set_voxel_lod(self.settings.voxel_lod);
            game.session
                .set_render_distance(self.settings.render().render_distance as i32);
            game.session
                .set_load_budget_ms(self.settings.load_budget_ms);
            game.session
                .set_upload_budget(self.settings.upload_budget());
        }
        if old.fullscreen != self.settings.fullscreen || old.gui_scale != self.settings.gui_scale {
            self.apply_display();
        }
        if old.language != self.settings.language
            && let Some(e) = load_strings(&mut self.menu, &self.opts.mods, &self.settings.language)
        {
            self.menu.message = Some(e);
        }
        if old.resource_packs != self.settings.resource_packs {
            self.apply_resource_packs();
        }
        if old.shader_pack != self.settings.shader_pack
            || old.shader_options != self.settings.shader_options
            || old.pack_settings() != self.settings.pack_settings()
        {
            self.apply_shader_pack();
        }
    }

    /// Fullscreen and GUI scale (T1-48).
    fn apply_display(&mut self) {
        self.egui_ctx
            .set_zoom_factor(self.settings.gui_scale.clamp(GUI_SCALE.0, GUI_SCALE.1));
        if let Some(w) = &self.window
            && w.fullscreen().is_some() != self.settings.fullscreen
        {
            w.set_fullscreen(
                self.settings
                    .fullscreen
                    .then_some(winit::window::Fullscreen::Borderless(None)),
            );
        }
    }

    fn save_settings(&mut self) {
        if self.opts.test.is_some() || self.menu_test_settings.is_some() {
            return;
        }
        let _ = std::fs::create_dir_all(&self.opts.data_dir);
        if let Err(e) = self
            .settings
            .save(&self.opts.data_dir.join("settings.toml"))
        {
            self.menu.message = Some(format!("Could not save settings: {e}"));
        }
    }

    fn init_gpu(
        &mut self,
        event_loop: &ActiveEventLoop,
        window: Arc<Window>,
    ) -> Result<Gpu, String> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
                Box::new(event_loop.owned_display_handle()),
            ));
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|e| format!("no surface: {e}"))?;
        let selected = select_for_surface(
            &instance,
            &surface,
            &self.settings.gpu,
            &wgpu::DeviceDescriptor {
                label: Some("client"),
                ..Default::default()
            },
        )
        .map_err(|failed| format!("no usable GPU ({} adapters failed)", failed.len()))?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&selected.adapter, size.width.max(1), size.height.max(1))
            .ok_or("the surface does not fit the adapter")?;
        let caps = surface.get_capabilities(&selected.adapter);
        if let Some(f) = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
        {
            config.format = f;
        }
        if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
            config.usage |= wgpu::TextureUsages::COPY_SRC;
        }
        config.present_mode =
            present_mode(self.opts.no_vsync, self.settings.vsync, &caps.present_modes);
        let present_modes = caps.present_modes.clone();
        surface.configure(&selected.device, &config);
        self.menu.gpu_line = format!(
            "GPU: {} ({:?}), path {:?}",
            selected.candidate.name,
            selected.candidate.backend,
            TerrainPath::default_for(selected.adapter.get_downlevel_capabilities().flags)
        );
        // Why another GPU was not used (T1-32): it failed, or it cannot
        // show this window.
        for f in &selected.failed {
            self.menu.gpu_line += &format!(
                "\nnot used: {} ({:?}): {}",
                f.candidate.name, f.candidate.backend, f.error
            );
        }
        for c in &selected.no_surface {
            self.menu.gpu_line += &format!(
                "\nnot used: {} ({:?}): cannot show the window",
                c.name, c.backend
            );
        }
        self.menu.gpu_names.clear();
        for c in selected.candidates.iter().chain(&selected.no_surface) {
            if c.device != render::selection::DeviceKind::Cpu
                && !self.menu.gpu_names.contains(&c.name)
            {
                self.menu.gpu_names.push(c.name.clone());
            }
        }
        let egui = egui_wgpu::Renderer::new(
            &selected.device,
            config.format,
            egui_wgpu::RendererOptions::default(),
        );
        Ok(Gpu {
            present_modes,
            depth: depth_view(&selected.device, config.width, config.height),
            scene: None,
            gamma: None,
            path: TerrainPath::default_for(selected.adapter.get_downlevel_capabilities().flags),
            surface,
            device: selected.device,
            queue: selected.queue,
            config,
            egui,
        })
    }

    fn session_config(&self) -> SessionConfig {
        let mut config = SessionConfig::new(self.play_mods.clone());
        config.radius = self.settings.render().render_distance as i32;
        config.threads = self.settings.threads();
        config.voxel_lod = self.settings.voxel_lod;
        config.autosave = Duration::from_secs(u64::from(self.settings.autosave_seconds.max(5)));
        if let Some(name) = &self.settings.offline_name {
            config.player_name = name.clone();
        }
        config.far_cache = Some((
            self.opts.data_dir.join("servers"),
            client::far_cache::DEFAULT_LIMIT_BYTES,
        ));
        config
    }

    fn open_world(&mut self, dir: PathBuf) {
        // A world plays with the build it was made with (T1-27, T1-17);
        // a world from before builds were recorded takes the default one.
        let mut info = match client::worlds::WorldInfo::load(&dir) {
            Ok(info) => info,
            Err(e) => {
                self.menu.message = Some(e.to_string());
                return;
            }
        };
        let build = info
            .build
            .clone()
            .unwrap_or_else(|| self.opts.mods.build().to_owned());
        if build == self.opts.mods.build() {
            self.play_mods = self.opts.mods.clone();
        } else {
            let located =
                world::modset::locate(&build, self.opts.mods_dir.as_deref()).and_then(|m| {
                    m.check_compiled(client::capabilities(), "client")?;
                    Ok(m)
                });
            match located {
                Ok(m) => self.play_mods = m,
                Err(e) => {
                    self.menu.message = Some(format!(
                        "world \"{}\" needs the build \"{build}\": {e}",
                        info.name
                    ));
                    return;
                }
            }
        }
        if info.claim(&build) == Ok(true)
            && let Err(e) = info.save(&dir)
        {
            self.menu.message = Some(format!("world.toml: {e}"));
            return;
        }
        let config = self.session_config();
        self.start_session(Session::open(&dir, config));
    }

    /// Joins a server (offline mode: the name from the command line or
    /// settings), after getting the mods it lacks (T3-07).
    fn join_server(&mut self, addr: std::net::SocketAddr) {
        let Some(name) = self.settings.offline_name.clone() else {
            self.menu.message = Some("Choose an offline name first".into());
            return;
        };
        let request = SyncRequest {
            addr,
            name,
            store: self.opts.data_dir.join("modcache"),
            mods_root: world::modset::mods_root(self.opts.mods_dir.as_deref()),
        };
        let theirs = request.clone();
        self.joining = Some(Joining {
            step: JoinStep::Check(Job::spawn(move |c| mod_sync::check(&theirs, c))),
            request,
        });
        self.menu.mod_sync = menu::ModSyncView::Checking;
        self.menu.screen = menu::Screen::ModSync;
    }

    /// Downloads what the plan lacks and accepts its publishers. Only after
    /// the player agreed, when there are new ones.
    fn install_mods(&mut self, request: SyncRequest, plan: Plan) {
        let total = plan.download_size();
        let theirs = request.clone();
        self.menu.mod_sync = menu::ModSyncView::Downloading { done: 0, total };
        self.joining = Some(Joining {
            step: JoinStep::Install {
                job: Job::spawn(move |c| mod_sync::install(&theirs, &plan, c)),
                total,
            },
            request,
        });
    }

    fn confirm_mods(&mut self) {
        if let Some(Joining {
            request,
            step: JoinStep::Confirm(plan),
        }) = self.joining.take()
        {
            self.install_mods(request, *plan);
        }
    }

    /// Moves the mod sync on; once per frame.
    fn poll_join(&mut self) {
        let Some(joining) = self.joining.take() else {
            return;
        };
        let Joining { request, step } = joining;
        match step {
            JoinStep::Check(job) => match job.poll() {
                None => {
                    let step = JoinStep::Check(job);
                    self.joining = Some(Joining { request, step });
                }
                Some(Ok(plan)) if plan.new_publishers.is_empty() => {
                    self.install_mods(request, plan);
                }
                Some(Ok(plan)) => {
                    self.menu.mod_sync = confirm_view(&plan);
                    let step = JoinStep::Confirm(Box::new(plan));
                    self.joining = Some(Joining { request, step });
                }
                Some(Err(e)) => self.menu.mod_sync = menu::ModSyncView::Failed(e.to_string()),
            },
            JoinStep::Confirm(plan) => {
                let step = JoinStep::Confirm(plan);
                self.joining = Some(Joining { request, step });
            }
            JoinStep::Install { job, total } => match job.poll() {
                None => {
                    self.menu.mod_sync = menu::ModSyncView::Downloading {
                        done: job.control().received(),
                        total,
                    };
                    let step = JoinStep::Install { job, total };
                    self.joining = Some(Joining { request, step });
                }
                Some(Ok(synced)) => self.join_with(&request, synced),
                Some(Err(e)) => self.menu.mod_sync = menu::ModSyncView::Failed(e.to_string()),
            },
        }
    }

    /// Joins with the synced mods.
    fn join_with(&mut self, request: &SyncRequest, synced: Synced) {
        self.menu.screen = menu::Screen::Multiplayer;
        self.play_mods = synced.mods;
        if let Some(e) = load_strings(&mut self.menu, &self.play_mods, &self.settings.language) {
            self.menu.message = Some(e);
        }
        let mut config = self.session_config();
        config.server_mods = Some(synced.hash);
        let servers = self.opts.data_dir.join("servers");
        let (addr, name) = (request.addr, request.name.as_str());
        self.start_session(Session::connect(addr, name, config).map(|mut s| {
            s.use_far_cache(client::session::server_far_cache(&servers, addr));
            s
        }));
    }

    fn start_session(&mut self, opened: Result<Session, client::session::SessionError>) {
        let Some(gpu) = &self.gpu else { return };
        match opened {
            Ok(mut session) => {
                let (textures, line) = block_textures(
                    &self.settings,
                    &self.opts,
                    &self.play_mods,
                    session.registry(),
                );
                // Far LOD (T1-28): block colors from the textures.
                session.set_lod_colors(client::textures::lod_colors(
                    &textures,
                    session.registry().len(),
                ));
                session.set_far_view(self.settings.far_view);
                session.set_load_budget_ms(self.settings.load_budget_ms);
                session.set_upload_budget(self.settings.upload_budget());
                self.textures_line = line;
                let view = WorldView::new(
                    &gpu.device,
                    &gpu.queue,
                    gpu.path,
                    gpu.config.format,
                    &textures,
                );
                let icons = item_icons(&self.egui_ctx, &textures, session.registry());
                self.game = Some(Game {
                    session,
                    view,
                    keys: Keys::default(),
                    paused: false,
                    acc: Duration::ZERO,
                    icons,
                    selected: 0,
                    inv_open: false,
                    cursor: None,
                    switcher: None,
                    shown_mode: None,
                    name_shown: (0, Instant::now()),
                    debug: false,
                    hud_hidden: false,
                    zoom: 1.0,
                    zoom_power: ZOOM_DEFAULT,
                    frame_ms: 16.7,
                    post: None,
                    graph: None,
                    budget_warned: false,
                    pack_options: [0.0; 32],
                    started: Instant::now(),
                    notice: None,
                    playing_since: None,
                });
                self.apply_shader_pack();
                self.set_grab(true);
            }
            Err(e) => self.menu.message = Some(format!("Could not join or open the world: {e}")),
        }
    }

    /// Applies the chosen shader pack to the running world: terrain hooks,
    /// post pass and option values. A pack that fails to load or validate is
    /// reported and the built-in look stays.
    fn apply_shader_pack(&mut self) {
        let (Some(gpu), Some(game)) = (&mut self.gpu, &mut self.game) else {
            return;
        };
        let chosen = self
            .settings
            .shader_pack
            .clone()
            .filter(|_| !self.opts.safe_mode);
        let loaded = chosen.as_ref().map(|id| {
            client::packs::list_shader_packs(&self.opts.data_dir.join("shaderpacks"))
                .into_iter()
                .find(|p| &p.id == id)
                .ok_or_else(|| format!("shader pack {id} not found"))
                .and_then(|info| client::packs::load_shader_pack(&info))
        });
        let mut error = None;
        let mut options = [0f32; 32];
        let mut post = None;
        let mut graph = None;
        game.view.drop_graph();
        match loaded {
            None => {
                let _ = game.view.set_shader(&gpu.device, None);
            }
            Some(Ok(pack)) if pack.graph.is_some() => {
                let values = self
                    .settings
                    .shader_options
                    .get(chosen.as_deref().unwrap_or_default());
                for (slot, o) in options.iter_mut().zip(&pack.options) {
                    *slot = values
                        .and_then(|v| v.get(&o.id).copied())
                        .unwrap_or(o.default);
                }
                let _ = game.view.set_shader(&gpu.device, None);
                if let Some(g) = &pack.graph {
                    match game.view.build_graph(
                        &gpu.device,
                        g,
                        gpu.config.format,
                        (gpu.config.width, gpu.config.height),
                        self.settings.pack_settings(),
                    ) {
                        Ok(mut r) => {
                            // GPU time per stage in the F3 overlay, when the
                            // device has timestamp queries.
                            r.enable_timestamps(&gpu.device, &gpu.queue);
                            game.view.set_pack_block_ids(
                                &gpu.queue,
                                game.session.registry(),
                                &g.manifest.block_ids,
                            );
                            graph = Some(r);
                        }
                        Err(e) => error = Some(format!("{}: {e}", pack.name)),
                    }
                }
            }
            Some(Err(e)) => error = Some(e),
            Some(Ok(pack)) => {
                let values = self
                    .settings
                    .shader_options
                    .get(chosen.as_deref().unwrap_or_default());
                for (slot, o) in options.iter_mut().zip(&pack.options) {
                    *slot = values
                        .and_then(|v| v.get(&o.id).copied())
                        .unwrap_or(o.default);
                }
                if let Err(e) = game.view.set_shader(&gpu.device, pack.shade.as_deref()) {
                    error = Some(format!("{}: {e}", pack.name));
                    let _ = game.view.set_shader(&gpu.device, None);
                } else if let Some(code) = &pack.post {
                    match render::terrain::post::PostPass::new(&gpu.device, gpu.config.format, code)
                    {
                        Ok(p) => post = Some(p),
                        Err(e) => {
                            error = Some(format!("{} (post): {e}", pack.name));
                            let _ = game.view.set_shader(&gpu.device, None);
                        }
                    }
                }
            }
        }
        if let Some(e) = &error {
            eprintln!("shader pack: {e}");
            game.notice = Some((
                "The shader pack failed to load; using the built-in look (details in the console)."
                    .into(),
                Instant::now(),
            ));
            options = [0.0; 32];
        }
        gpu.scene = post.as_ref().map(|_| scene_view(&gpu.device, &gpu.config));
        game.post = post;
        game.graph = graph;
        game.budget_warned = false;
        game.pack_options = options;
        self.menu.pack_gpu = None;
    }

    /// Writes the run's folder and deletes the route's world; then exits,
    /// or, for a run started from the menu, puts the settings back and
    /// returns to the menu.
    fn finish_bench(&mut self, event_loop: &ActiveEventLoop) {
        let mut saved = None;
        if let Some(b) = self.bench.take() {
            let profile = format!(
                "{:?} ({} chunks), far view {}, smooth lighting {}, ambient occlusion {}, \
                 screen-space AO {:?}",
                self.settings.quality,
                self.settings.render().render_distance,
                match self.settings.far_view {
                    0 => "off".to_owned(),
                    f => format!("{f} chunks"),
                },
                self.settings.render().smooth_light,
                self.settings.render().ambient_occlusion,
                self.settings.ssao,
            );
            let gpu = format!(
                "{}, {}",
                self.menu.gpu_line,
                if self.opts.no_vsync {
                    "no vsync"
                } else {
                    "vsync"
                }
            );
            match b.finish(&gpu, &profile) {
                Ok((path, summary)) => {
                    println!("{summary}saved {}", path.display());
                    saved = Some(Ok(path));
                }
                Err(e) => {
                    eprintln!("bench: {e}");
                    saved = Some(Err(e.to_string()));
                }
            }
        }
        if let Some(game) = self.game.take() {
            let _ = game.session.close();
        }
        if let Some(dir) = self.bench_world.take() {
            let _ = client::worlds::delete(&dir);
        }
        self.frame_timer = None;
        match self.menu_test_settings.take() {
            Some(old) => {
                self.apply_settings(old, false);
                self.set_grab(false);
                self.menu.screen = crate::menu::Screen::Main;
                self.menu.message = saved.map(|r| match r {
                    Ok(path) => {
                        let dir = path.parent().unwrap_or(&path).display().to_string();
                        self.menu.strings().fmt("test.saved", &[&dir])
                    }
                    Err(e) => format!("bench: {e}"),
                });
            }
            None => event_loop.exit(),
        }
    }

    /// Starts a test-mode run of `scenario` (T1-66): a fresh world, the run's
    /// folder under `<data>/bench/`, then the route.
    ///
    /// # Errors
    /// The folder or the world could not be made.
    fn start_test(&mut self, scenario: client::scenario::Scenario) -> Result<(), String> {
        let root = self.opts.data_dir.join("worlds");
        let stamp = client::worlds::now();
        let name = format!("test-{}-{stamp}", scenario.name);
        let dir = client::scenario::bench_dir(&self.opts.data_dir)
            .join(scenario.run_folder(&client::scenario::utc_stamp(stamp)));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let world =
            client::worlds::create(&root, &name, scenario.seed).map_err(|e| e.to_string())?;
        println!(
            "test mode: {} ({}), {:.0} s after a {:.0} s warm-up, into {}",
            scenario.name,
            scenario.route.name(),
            scenario.seconds,
            scenario.warmup,
            dir.display()
        );
        self.bench = Some(crate::bench::Bench::new(scenario, dir));
        self.bench_world = Some(world.clone());
        self.open_world(world);
        Ok(())
    }

    /// Test mode from the main menu: the run's settings apply for the run
    /// only and are put back by [`Self::finish_bench`].
    fn start_menu_test(&mut self, scenario: client::scenario::Scenario) {
        let old = self.settings.clone();
        let mut run = old.clone();
        scenario.settings.apply(&mut run);
        self.menu_test_settings = Some(old.clone());
        self.apply_settings(run, false);
        if let Err(e) = self.start_test(scenario) {
            self.menu_test_settings = None;
            self.apply_settings(old, false);
            self.menu.message = Some(format!("bench: {e}"));
        }
    }

    /// Rebuilds block textures for the running world (resource packs changed).
    fn apply_resource_packs(&mut self) {
        let (Some(gpu), Some(game)) = (&self.gpu, &mut self.game) else {
            return;
        };
        let (textures, line) = block_textures(
            &self.settings,
            &self.opts,
            &self.play_mods,
            game.session.registry(),
        );
        game.view.set_textures(&gpu.device, &gpu.queue, &textures);
        game.icons = item_icons(&self.egui_ctx, &textures, game.session.registry());
        game.session.set_lod_colors(client::textures::lod_colors(
            &textures,
            game.session.registry().len(),
        ));
        self.textures_line = line;
    }

    fn close_world(&mut self) {
        if let Some(game) = self.game.take()
            && let Err(e) = game.session.close()
        {
            self.menu.message = Some(format!("Saving failed: {e}"));
        }
        // A server's mods may have brought their own strings (T3-07).
        if let Some(e) = load_strings(&mut self.menu, &self.opts.mods, &self.settings.language) {
            self.menu.message = Some(e);
        }
        self.set_grab(false);
        self.menu.refresh();
        self.menu.screen = menu::Screen::Worlds;
    }

    fn set_grab(&mut self, grab: bool) {
        let Some(w) = &self.window else { return };
        if grab {
            let ok = w
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined))
                .is_ok();
            w.set_cursor_visible(false);
            self.grabbed = ok;
        } else {
            let _ = w.set_cursor_grab(CursorGrabMode::None);
            w.set_cursor_visible(true);
            self.grabbed = false;
        }
    }

    /// The world takes the mouse: not paused, no inventory screen open.
    fn playing(&self) -> bool {
        self.game.as_ref().is_some_and(|g| !g.paused && !g.inv_open)
    }

    /// Opens or closes the inventory screen (T1-58).
    fn set_inventory(&mut self, open: bool) {
        let Some(g) = &mut self.game else { return };
        if open && g.paused {
            return;
        }
        g.inv_open = open;
        g.cursor = None;
        g.keys = Keys::default();
        let grab = !open && !g.paused;
        self.set_grab(grab);
    }

    fn game_key(&mut self, code: KeyCode, down: bool) {
        // Esc in a test run ends it; the run's folder keeps what was
        // recorded (T1-66). `about_to_wait` writes it and exits.
        if code == KeyCode::Escape
            && down
            && let Some(b) = &mut self.bench
        {
            b.stop();
            return;
        }
        // Esc on the settings over the game goes back to the pause screen.
        if code == KeyCode::Escape
            && down
            && self.game.as_ref().is_some_and(|g| g.paused)
            && self.menu.in_game_screen()
        {
            if let MenuAction::SaveSettings(s) = self.menu.back_from_game_screen() {
                self.apply_settings(s, true);
            }
            return;
        }
        // The inventory screen (T1-58): E or Esc closes it; while the
        // search field has the keyboard only Esc does.
        if self.game.as_ref().is_some_and(|g| g.inv_open) {
            let typing = self.egui_ctx.egui_wants_keyboard_input();
            if down && (code == KeyCode::Escape || (code == KeyCode::KeyE && !typing)) {
                self.set_inventory(false);
            }
            return;
        }
        if code == KeyCode::KeyE && down && self.game.as_ref().is_some_and(|g| !g.paused) {
            self.set_inventory(true);
            return;
        }
        let Some(game) = &mut self.game else { return };
        match code {
            // The game mode switcher (T1-58): hold F4, F5 (or the wheel or
            // a click) moves on, releasing F4 chooses.
            KeyCode::F4 => {
                if down && !game.paused {
                    game.switcher = Some(game.session.game_mode().next());
                } else if !down
                    && let Some(m) = game.switcher.take()
                    && m != game.session.game_mode()
                {
                    game.session.set_game_mode(m);
                }
            }
            KeyCode::F5 if down => {
                if let Some(m) = &mut game.switcher {
                    *m = m.next();
                }
            }
            KeyCode::KeyW => game.keys.forward = down,
            KeyCode::KeyS => game.keys.back = down,
            KeyCode::KeyA => game.keys.left = down,
            KeyCode::KeyD => game.keys.right = down,
            KeyCode::Space => {
                if down {
                    let now = Instant::now();
                    if game.keys.last_jump.is_some_and(|t| now - t < DOUBLE_TAP) {
                        game.keys.toggle_fly = true;
                        game.keys.last_jump = None;
                    } else {
                        game.keys.last_jump = Some(now);
                    }
                }
                game.keys.jump = down;
            }
            KeyCode::ControlLeft => game.keys.sprint = down,
            KeyCode::ShiftLeft => game.keys.descend = down,
            KeyCode::F3 if down => game.debug = !game.debug,
            KeyCode::F1 if down => game.hud_hidden = !game.hud_hidden,
            KeyCode::AltLeft | KeyCode::AltRight => game.keys.zoom = down,
            KeyCode::Escape if down => {
                game.paused = !game.paused;
                game.switcher = None;
                game.keys = Keys::default();
                let grab = !game.paused;
                self.set_grab(grab);
            }
            _ if down => {
                let digit = [
                    KeyCode::Digit1,
                    KeyCode::Digit2,
                    KeyCode::Digit3,
                    KeyCode::Digit4,
                    KeyCode::Digit5,
                    KeyCode::Digit6,
                    KeyCode::Digit7,
                    KeyCode::Digit8,
                    KeyCode::Digit9,
                ]
                .iter()
                .position(|&k| k == code);
                if let Some(i) = digit {
                    game.selected = i;
                }
            }
            _ => {}
        }
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let dt = now - self.last_frame;
        self.last_frame = now;
        // `dt` is the interval that the previous frame's work began.
        let prev_cost = std::mem::take(&mut self.cost);
        let (Some(window), Some(_)) = (self.window.clone(), self.gpu.as_ref()) else {
            return;
        };

        // Simulation.
        let mut failed = None;
        if let Some(game) = &mut self.game {
            game.frame_ms = game.frame_ms * 0.95 + dt.as_secs_f32() * 1000.0 * 0.05;
            let target = if game.keys.zoom && !game.paused {
                game.zoom_power
            } else {
                1.0
            };
            game.zoom = if self.settings.smooth_zoom {
                ease_zoom(game.zoom, target, dt.as_secs_f32())
            } else {
                target
            };
            // Far tiles ahead get finer as soon as Alt is down, so they are
            // on their way while the view narrows.
            let aspect = self.gpu.as_ref().map_or(16.0 / 9.0, |g| {
                g.config.width as f32 / g.config.height.max(1) as f32
            });
            let (levels, half) = zoom_lod(self.settings.fov_degrees, aspect, target);
            game.session.set_lod_zoom(levels, half);
            if let Err(e) = game.session.update() {
                failed = Some(e.to_string());
            }
            self.cost.update = *game.session.last_update_cost();
            if game.playing_since.is_none() && game.session.is_playing() {
                game.playing_since = Some(Instant::now());
            }
            if !game.paused {
                // Hold to dig (T1-38): per frame, so the break time does
                // not depend on the tick rate.
                game.session.dig_tick(dt.as_secs_f32(), game.keys.dig);
                let t = Instant::now();
                game.acc = (game.acc + dt).min(TICK * 5);
                while game.acc >= TICK {
                    // The flight toggle is a one-tick event.
                    let ti = Instant::now();
                    let input = match &mut self.bench {
                        Some(b) => b.input(&mut game.session, game.playing_since),
                        None => game.keys.input(),
                    };
                    self.cost.tick_input += ti.elapsed();
                    game.keys.toggle_fly = false;
                    game.session.fixed_tick(&input);
                    let tc = game.session.last_tick_cost();
                    self.cost.tick_physics += tc.physics;
                    self.cost.tick_send += tc.send;
                    game.acc -= TICK;
                    self.cost.tick_count += 1;
                }
                self.cost.ticks = t.elapsed();
            }
        }
        if let Some(e) = failed {
            if let Some(b) = &mut self.bench {
                b.abort(format!("the world stopped: {e}"));
                self.finish_bench(event_loop);
                return;
            }
            self.close_world();
            self.menu.message = Some(format!("The world stopped: {e}"));
        }

        self.poll_join();

        // UI.
        let Some(egui_state) = &mut self.egui_state else {
            return;
        };
        let ui_start = Instant::now();
        let raw = egui_state.take_egui_input(&window);
        let mut menu_action = MenuAction::None;
        let mut pause_action = PauseAction::None;
        let stages_line = match &mut self.game {
            Some(g) if g.debug => Some(match &mut g.graph {
                Some(r) => {
                    let ssao = r.ssao_ms();
                    stage_times_line(r.stage_times(), ssao)
                }
                None => stage_times_line(&[], g.view.ssao_ms()),
            }),
            _ => None,
        }
        .unwrap_or_default();
        // The running pack's cost for its settings tab, and one notice per
        // pack when the frames stay over the GPU budget (ADR-0015).
        self.menu.pack_gpu = None;
        if let Some(g) = &mut self.game
            && let Some(r) = &mut g.graph
        {
            let over_budget = r.over_budget();
            if over_budget && !g.budget_warned && g.session.is_playing() {
                g.budget_warned = true;
                g.notice = Some((
                    self.menu.strings().get("hud.pack_over_budget").to_owned(),
                    Instant::now(),
                ));
            }
            if g.paused && self.menu.in_game_screen() {
                self.menu.pack_gpu = self.settings.shader_pack.clone().map(|pack| menu::PackGpu {
                    pack,
                    stages: r
                        .stage_times()
                        .iter()
                        .map(|t| (t.stage.name(), t.ms))
                        .collect(),
                    over_budget,
                });
            }
        }
        if let Some(g) = &mut self.game
            && g.name_shown.0 != g.selected
        {
            g.name_shown = (g.selected, Instant::now());
        }
        // A changed game mode is announced over the hotbar (T1-58).
        if let Some(g) = &mut self.game
            && g.session.is_playing()
        {
            let mode = g.session.game_mode();
            if g.shown_mode.is_some_and(|m| m != mode) {
                let name = self
                    .menu
                    .strings()
                    .get(&format!("game_mode.{}", mode.name()))
                    .to_owned();
                g.notice = Some((
                    self.menu.strings().fmt("hud.game_mode", &[&name]),
                    Instant::now(),
                ));
                if !mode.is_creative() {
                    g.cursor = None;
                }
            }
            g.shown_mode = Some(mode);
        }
        let mut inv_click = None;
        let (menu, settings, game) = (&mut self.menu, &self.settings, &self.game);
        let search = &mut self.inv_search;
        let textures_line = &self.textures_line;
        let full = self.egui_ctx.run_ui(raw, |ui| match game {
            None => menu_action = menu.show(ui, settings),
            Some(g) => {
                let registry = g.session.registry();
                let inv = g.session.inventory();
                // Slot contents as shown: without the items on the cursor.
                let shown = |i: usize| {
                    let st = inv.get(i)?;
                    let held = match g.cursor {
                        Some(Cursor {
                            from: CursorFrom::Slot(j),
                            stack,
                        }) if usize::from(j) == i => stack.count,
                        _ => 0,
                    };
                    (st.count > held).then_some(ItemStack {
                        count: st.count - held,
                        ..st
                    })
                };
                let names: Vec<String> = (0..sim::inventory::SLOTS)
                    .map(|i| {
                        shown(i).map_or_else(String::new, |s| {
                            item_name(menu.strings(), registry, s.item)
                        })
                    })
                    .collect();
                let all_slots: Vec<menu::HudSlot<'_>> = names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let st = shown(i);
                        menu::HudSlot {
                            name,
                            icon: st
                                .and_then(|s| g.icons.get(&s.item))
                                .map(egui::TextureHandle::id),
                            count: st.map_or(0, |s| s.count),
                        }
                    })
                    .collect();
                let slots = &all_slots[..sim::inventory::HOTBAR_SLOTS];
                let debug = g.debug.then(|| {
                    (
                        debug_text(g),
                        format!("{}\n{textures_line}{stages_line}", menu.gpu_line),
                    )
                });
                let notice = g
                    .notice
                    .as_ref()
                    .filter(|(_, t)| t.elapsed() < Duration::from_secs(8))
                    .map(|(n, _)| n.clone());
                let status = notice
                    .or_else(|| {
                        g.session
                            .terrain_loading()
                            .then(|| menu.strings().get("hud.loading_terrain").to_owned())
                    })
                    .or_else(|| {
                        g.session.is_flying().then(|| {
                            let speed = format!("{:.2}", g.session.fly_speed());
                            menu.strings().fmt("hud.flying", &[&speed])
                        })
                    });
                let fps = settings.show_fps.then(|| 1000.0 / g.frame_ms.max(0.1));
                // The name shows for 2 s after a switch, then fades in 0.5 s.
                let since = if g.name_shown.0 == g.selected {
                    g.name_shown.1.elapsed().as_secs_f32()
                } else {
                    0.0
                };
                menu::hud(
                    &mut menu::layer(ui),
                    &menu::HudView {
                        fps,
                        slots,
                        selected: g.selected,
                        name_alpha: (1.0 - (since - 2.0) / 0.5).clamp(0.0, 1.0),
                        debug: debug.as_ref().map(|(l, r)| (l.as_str(), r.as_str())),
                        status: status.as_deref(),
                        loading: (!g.session.is_playing())
                            .then(|| menu.strings().get("hud.loading_world")),
                        hidden: g.hud_hidden,
                        scale: settings.hud_scale,
                    },
                );
                if g.inv_open && !g.paused {
                    let creative = g.session.game_mode().is_creative();
                    let catalog_ids = catalog(menu.strings(), registry, search);
                    let catalog_names: Vec<String> = catalog_ids
                        .iter()
                        .map(|&id| item_name(menu.strings(), registry, id))
                        .collect();
                    let catalog_slots: Vec<menu::HudSlot<'_>> = catalog_ids
                        .iter()
                        .zip(&catalog_names)
                        .map(|(id, name)| menu::HudSlot {
                            name,
                            icon: g.icons.get(id).map(egui::TextureHandle::id),
                            count: 0,
                        })
                        .collect();
                    let cursor_name = g
                        .cursor
                        .map(|c| item_name(menu.strings(), registry, c.stack.item))
                        .unwrap_or_default();
                    let cursor = g.cursor.map(|c| menu::HudSlot {
                        name: &cursor_name,
                        icon: g.icons.get(&c.stack.item).map(egui::TextureHandle::id),
                        count: c.stack.count,
                    });
                    inv_click = menu::inventory_screen(
                        &mut menu::layer(ui),
                        &menu::InventoryView {
                            slots: &all_slots,
                            catalog: creative.then_some(catalog_slots.as_slice()),
                            cursor,
                            selected: g.selected,
                            scale: settings.hud_scale,
                        },
                        menu.strings(),
                        search,
                    )
                    .map(|c| (c, catalog_ids));
                }
                if let Some(h) = g.switcher {
                    let owned: Vec<String> = GameMode::ALL
                        .iter()
                        .map(|m| {
                            menu.strings()
                                .get(&format!("game_mode.{}", m.name()))
                                .to_owned()
                        })
                        .collect();
                    let names: Vec<&str> = owned.iter().map(String::as_str).collect();
                    let index =
                        |m: GameMode| GameMode::ALL.iter().position(|&x| x == m).unwrap_or(0);
                    menu::mode_switcher(
                        &mut menu::layer(ui),
                        &names,
                        index(g.session.game_mode()),
                        index(h),
                        menu.strings(),
                        settings.hud_scale,
                    );
                }
                if g.paused {
                    if menu.in_game_screen() {
                        menu_action = menu.show(&mut menu::layer(ui), settings);
                    } else {
                        pause_action = menu::pause(&mut menu::layer(ui), menu.strings());
                    }
                }
            }
        });
        if let (Some((click, ids)), Some(g)) = (inv_click, &mut self.game) {
            inventory_click(g, click, &ids);
        }
        egui_state.handle_platform_output(&window, full.platform_output);
        self.cost.ui = ui_start.elapsed();

        // Render.
        let Some(gpu) = &mut self.gpu else { return };
        let acquire_start = Instant::now();
        let acquired = gpu.surface.get_current_texture();
        self.cost.acquire = acquire_start.elapsed();
        let frame = match acquired {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            _ => {
                gpu.surface.configure(&gpu.device, &gpu.config);
                return;
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        // A test run records each frame's GPU time (T1-66).
        if self.bench.is_some() && self.frame_timer.is_none() {
            self.frame_timer = render::graph::timing::FrameTimer::new(&gpu.device, &gpu.queue);
        }
        let frame_timer = self.frame_timer.as_mut().filter(|_| self.bench.is_some());
        if let Some(t) = frame_timer {
            t.begin(&mut encoder);
        }
        let aspect = gpu.config.width as f32 / gpu.config.height.max(1) as f32;
        if let Some(game) = &mut self.game {
            let t = game.started.elapsed().as_secs_f32();
            game.view.set_pack_params(&gpu.queue, &game.pack_options, t);
            if let Some(p) = &game.post {
                let mut first = [0f32; 8];
                first.copy_from_slice(&game.pack_options[..8]);
                p.set_params(&gpu.queue, &first, t);
            }
            self.cost.sync = game.view.sync(&gpu.queue, &mut game.session);
            game.session.set_biome_colors(self.settings.biome_colors);
            game.session.set_far_selection(
                self.settings
                    .far_detail
                    .detail(gpu.config.height, self.settings.fov_degrees),
            );
            game.view
                .sync_far(&gpu.device, &gpu.queue, &mut game.session);
            let prepare_start = Instant::now();
            let alpha = game.acc.as_secs_f64() / TICK.as_secs_f64();
            let mut rs = self.settings.render();
            // What the session loads (a server may allow less).
            rs.render_distance = game.session.render_distance().max(1) as u32;
            game.view.set_mipmaps(&gpu.device, rs.mipmaps);
            game.view.set_far_textures(self.settings.far_textures);
            game.view.prepare(
                &gpu.queue,
                &game.session,
                &rs,
                zoomed_fov(self.settings.fov_degrees, game.zoom),
                aspect,
                alpha,
            );
            game.view
                .sync_grids(&gpu.device, &gpu.queue, &mut game.session);
            game.view.set_ssao(
                &gpu.device,
                &gpu.queue,
                gpu.config.format,
                self.settings.ssao.quality(),
            );
            self.cost.prepare = prepare_start.elapsed();
            self.cost.prepare_detail = game.view.last_prepare_cost();
        }
        let encode_start = Instant::now();
        let clear = if self.game.is_some() {
            wgpu::Color {
                r: f64::from(SKY[0]),
                g: f64::from(SKY[1]),
                b: f64::from(SKY[2]),
                a: 1.0,
            }
        } else {
            wgpu::Color::BLACK
        };
        // With a gamma other than 1 the world goes into an image the gamma
        // pass reads; the UI is drawn after it, unchanged.
        let gamma = self.settings.gamma;
        if self.game.is_none() || !render::gamma::changes_image(gamma) {
            gpu.gamma = None;
        } else if gpu.gamma.is_none() {
            gpu.gamma = Some((
                render::gamma::GammaPass::new(&gpu.device, gpu.config.format),
                scene_view(&gpu.device, &gpu.config),
            ));
        }
        let world_out = gpu.gamma.as_ref().map_or(&view, |(_, image)| image);
        // A version 2 pack draws the world through its render graph.
        let graph_drawn = match &mut self.game {
            Some(game) if game.graph.is_some() => {
                let t = game.started.elapsed().as_secs_f32();
                if let Some(g) = &mut game.graph {
                    game.view.render_graph(
                        g,
                        &gpu.device,
                        &gpu.queue,
                        &mut encoder,
                        (t, game.pack_options),
                        world_out,
                    );
                }
                true
            }
            _ => false,
        };
        let has_post = self.game.as_ref().is_some_and(|g| g.post.is_some());
        let world_target = match (&gpu.scene, has_post) {
            (Some(scene), true) => scene,
            _ => world_out,
        };
        if !graph_drawn {
            // Far LOD first (T1-28); the terrain then draws over it.
            let far_drawn = match &mut self.game {
                Some(game) => game.view.render_far(
                    &gpu.device,
                    &mut encoder,
                    world_target,
                    (gpu.config.width, gpu.config.height),
                    clear,
                ),
                None => false,
            };
            // The LOD's depth into the terrain's (T1-39): ready terrain behind
            // nearer LOD then fails its depth test.
            if far_drawn && let Some(game) = &self.game {
                game.view.write_far_depth(&mut encoder, &gpu.depth);
            }
            // Ambient occlusion reads the opaque depth, so it ends the
            // world pass in two (T1-63).
            let ssao = self.game.as_ref().is_some_and(|g| g.view.ssao_on());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("world"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: world_target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if far_drawn {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(clear)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &gpu.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: if far_drawn {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(1.0)
                        },
                        store: if has_post || ssao {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if let Some(game) = &mut self.game {
                if ssao {
                    game.view.render_opaque(&mut pass);
                    drop(pass);
                    game.view
                        .render_ssao(&gpu.device, &mut encoder, &gpu.depth, world_target);
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("world over"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: world_target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &gpu.depth,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: if has_post {
                                    wgpu::StoreOp::Store
                                } else {
                                    wgpu::StoreOp::Discard
                                },
                            }),
                            stencil_ops: None,
                        }),
                        ..Default::default()
                    });
                    game.view.render_over(&mut pass);
                } else {
                    game.view.render(&mut pass);
                }
            }
        }
        let post = self.game.as_ref().and_then(|g| g.post.as_ref());
        if let (Some(scene), Some(p)) = (&gpu.scene, post) {
            p.render(&gpu.device, &mut encoder, scene, &gpu.depth, world_out);
        }
        if let Some((pass, image)) = &gpu.gamma {
            pass.render(&gpu.device, &gpu.queue, &mut encoder, image, &view, gamma);
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [gpu.config.width, gpu.config.height],
            pixels_per_point: full.pixels_per_point,
        };
        let jobs = self.egui_ctx.tessellate(full.shapes, full.pixels_per_point);
        for (id, deltas) in &full.textures_delta.set {
            for delta in deltas {
                gpu.egui.update_texture(&gpu.device, &gpu.queue, *id, delta);
            }
        }
        let extra = gpu
            .egui
            .update_buffers(&gpu.device, &gpu.queue, &mut encoder, &jobs, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            gpu.egui.render(&mut pass, &jobs, &screen);
        }
        for id in &full.textures_delta.free {
            gpu.egui.free_texture(id);
        }
        let frame_timer = self.frame_timer.as_mut().filter(|_| self.bench.is_some());
        let frame_timed = frame_timer.is_some();
        if let Some(t) = frame_timer {
            t.end(&mut encoder);
        }
        self.frames += 1;
        let shot = self
            .opts
            .screenshot
            .as_ref()
            .filter(|(_, n)| {
                self.frames >= *n
                    && self.joining.is_none()
                    && self.game.as_ref().is_none_or(|g| g.session.is_playing())
            })
            .map(|(p, _)| p.clone());
        let readback = shot
            .as_ref()
            .map(|_| copy_frame(gpu.frame_target(), &mut encoder, &frame.texture));
        let bench_shot = self
            .bench
            .as_mut()
            .and_then(crate::bench::Bench::take_shot)
            .map(|p| {
                (
                    p,
                    copy_frame(gpu.frame_target(), &mut encoder, &frame.texture),
                )
            });
        self.cost.encode = encode_start.elapsed();
        let submit_start = Instant::now();
        gpu.queue
            .submit(extra.into_iter().chain([encoder.finish()]));
        self.cost.submit = submit_start.elapsed();
        if let Some(g) = &mut self.game {
            if let Some(graph) = &mut g.graph {
                graph.after_submit();
            }
            g.view.after_submit();
        }
        if frame_timed && let Some(t) = &mut self.frame_timer {
            t.after_submit();
        }
        if let (Some(path), Some(buf)) = (shot, readback) {
            save_frame(gpu.frame_target(), &buf, &path);
            event_loop.exit();
        }
        if let Some((path, buf)) = bench_shot {
            save_frame(gpu.frame_target(), &buf, &path);
        }
        let present_start = Instant::now();
        window.pre_present_notify();
        gpu.queue.present(frame);
        self.cost.present = present_start.elapsed();

        let bench_done = match (&mut self.bench, &self.game) {
            (Some(b), Some(g)) => {
                b.world_counts(crate::bench::WorldCounts {
                    columns: u32::try_from(g.session.map().len()).unwrap_or(u32::MAX),
                    far_tiles: u32::try_from(g.view.far_tiles()).unwrap_or(u32::MAX),
                    far_squares: u32::try_from(g.view.far_squares()).unwrap_or(u32::MAX),
                });
                b.gpu_time(self.frame_timer.as_mut().and_then(|t| t.take_ms()));
                b.frame(dt, &prev_cost, g.playing_since)
            }
            _ => false,
        };
        if bench_done {
            self.finish_bench(event_loop);
            return;
        }
        if !self.first_frame_done {
            self.first_frame_done = true;
            let ms = self.opts.start.elapsed().as_secs_f64() * 1000.0;
            println!("startup: first menu frame after {ms:.0} ms");
            if let Some(path) = &self.opts.ready_file
                && let Err(e) = std::fs::write(path, b"ready")
            {
                eprintln!("warning: cannot tell the updater the game started: {e}");
            }
            if self.opts.measure_startup {
                event_loop.exit();
            }
        }

        // Actions.
        match menu_action {
            MenuAction::None => {}
            MenuAction::Play(dir) => {
                self.menu.message = None;
                self.open_world(dir);
            }
            MenuAction::Join(address) => match client::lan::resolve(&address) {
                Ok(addr) => {
                    self.menu.message = None;
                    self.join_server(addr);
                }
                Err(e) => self.menu.message = Some(e),
            },
            MenuAction::InstallMods => self.confirm_mods(),
            // Dropping the job cancels it.
            MenuAction::CancelModSync => self.joining = None,
            MenuAction::SaveSettings(s) => self.apply_settings(s, true),
            MenuAction::PreviewSettings(s) => self.apply_settings(s, false),
            MenuAction::Test(s) => self.start_menu_test(*s),
            MenuAction::Quit => event_loop.exit(),
        }
        match pause_action {
            PauseAction::None => {}
            PauseAction::Resume => {
                if let Some(g) = &mut self.game {
                    g.paused = false;
                }
                self.set_grab(true);
            }
            PauseAction::SaveAndQuit => self.close_world(),
            PauseAction::Settings(tab) => self.menu.open_settings_from_game(&self.settings, tab),
        }
    }
}

/// Waits for the next frame of the frame rate cap. The event loop's own
/// timed wait (`ControlFlow::WaitUntil`) wakes on the OS timer tick, about
/// 15.6 ms on Windows, which turned every cap into ≈ 60 FPS; `thread::sleep`
/// uses a high-resolution timer, and the last half millisecond is a yield
/// loop.
fn wait_until(due: Instant) {
    const SPIN: Duration = Duration::from_micros(500);
    let now = Instant::now();
    if due > now + SPIN {
        std::thread::sleep(due - now - SPIN);
    }
    while Instant::now() < due {
        std::thread::yield_now();
    }
}

/// Vsync on unless `--no-vsync` (measurements) or the setting turns it off.
/// The frame cap under vsync through mailbox: the display's refresh rate
/// (60 Hz when unknown), or the user's cap if lower.
fn vsync_cap(cap: u32, refresh_millihertz: Option<u32>) -> u32 {
    let refresh = refresh_millihertz.map_or(60, |m| m.div_ceil(1000)).max(30);
    if cap == 0 { refresh } else { cap.min(refresh) }
}

/// With vsync, mailbox comes first where the surface has it (T1-33): no
/// tearing, and no waiting for the display's refresh. On laptops where the
/// discrete GPU presents through the integrated one, FIFO missed every
/// other refresh and held the game at 30 FPS on a 60 Hz panel (seen on
/// the owner's GTX 1660 Ti, T1-25 and T1-33).
fn present_mode(
    no_vsync_flag: bool,
    vsync: bool,
    supported: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
    if no_vsync_flag || !vsync {
        wgpu::PresentMode::AutoNoVsync
    } else if supported.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else {
        wgpu::PresentMode::AutoVsync
    }
}

/// The publishers the player is asked about, each with its mods (T3-07).
fn confirm_view(plan: &Plan) -> menu::ModSyncView {
    let publishers = plan
        .new_publishers
        .iter()
        .map(|key| {
            let mods = plan
                .from_new_publishers()
                .filter(|m| m.publisher.as_ref().is_some_and(|p| p.key == *key))
                .map(|m| format!("{} {}", m.id, m.version))
                .collect();
            (modsync::fingerprint(key), mods)
        })
        .collect();
    menu::ModSyncView::Confirm {
        publishers,
        download: plan.download_size(),
    }
}

/// Builds the world's block textures from the enabled resource packs (top
/// first), then the player's own installation, then fallback textures.
/// Returns a status line for the debug overlay.
fn block_textures(
    settings: &Settings,
    opts: &Options,
    mods: &world::ModSet,
    registry: &world::Registry,
) -> (client::textures::BlockTextures, String) {
    let faces = client::textures::read_mod_faces(mods);
    let mut notes = Vec::new();
    // Resource packs in the player's order.
    let mut packs: Vec<(String, client::packs::PackFiles)> = Vec::new();
    if !opts.safe_mode {
        let available = client::packs::list_resource_packs(&opts.data_dir.join("resourcepacks"));
        for id in &settings.resource_packs {
            match available.iter().find(|p| &p.id == id) {
                Some(info) => match client::packs::PackFiles::open(&info.path) {
                    Ok(f) => packs.push((info.name.clone(), f)),
                    Err(e) => notes.push(format!("pack {id}: {e}")),
                },
                None => notes.push(format!("pack {id} not found")),
            }
        }
    } else {
        notes.push("safe mode: packs off".into());
    }
    let mut installed = None;
    if settings.own_assets.enabled {
        match settings.own_assets.resolve_folder() {
            None => notes.push("no own installation found".into()),
            Some(dir) => match assets::local_install::InstalledTextures::open(
                &dir,
                settings.own_assets.version.as_deref(),
            ) {
                Ok(t) => installed = Some(t),
                Err(e) => notes.push(e.to_string()),
            },
        }
    }
    let t0 = Instant::now();
    let mut names: Vec<String> = packs.iter().map(|(n, _)| n.clone()).collect();
    if let Some(t) = &installed {
        names.push(format!("own installation {}", t.version));
    }
    let mut sources: Vec<&mut dyn client::packs::TextureSource> = packs
        .iter_mut()
        .map(|(_, f)| f as &mut dyn client::packs::TextureSource)
        .collect();
    if let Some(t) = installed.as_mut() {
        sources.push(t);
    }
    let built = client::textures::build(registry, &faces, &mut sources);
    let used: Vec<String> = names
        .iter()
        .zip(&built.per_source)
        .map(|(n, c)| format!("{n} {c}"))
        .collect();
    let status = format!(
        "textures: {}{} fallback {}, {} px, {:.0} ms{}",
        used.join(", "),
        if used.is_empty() { "" } else { ";" },
        built.fallback,
        built.size,
        t0.elapsed().as_secs_f64() * 1000.0,
        if notes.is_empty() {
            String::new()
        } else {
            format!(" ({})", notes.join("; "))
        }
    );
    (built, status)
}

/// The debug screen's left column (F3, T1-49): frame, position, facing,
/// light, the targeted block, then loading and network numbers.
fn debug_text(g: &Game) -> String {
    let p = g.session.player().pos;
    let l = g.session.loader().stats();
    let b =
        world::coords::BlockPos::new(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
    let (yaw, pitch) = g.session.yaw_pitch();
    let light = g
        .session
        .light_at(b)
        .map_or("not lit".to_owned(), |(bl, sky)| {
            format!("{bl} block, {sky} sky")
        });
    let target = g.session.target().map_or("—".to_owned(), |hit| {
        let name = g
            .session
            .map()
            .get_block(hit.block)
            .and_then(|id| g.session.registry().name(id))
            .unwrap_or("?");
        format!("{name} at {} {} {}", hit.block.x, hit.block.y, hit.block.z)
    });
    let mut out = format!(
        "{:.0} FPS ({:.1} ms/frame)\n\nXYZ: {:.3} / {:.3} / {:.3}\nBlock: {} {} {}\nChunk: {} {} {} in column {} {}\nFacing: {} (yaw {:.1}°, pitch {:.1}°)\nLight: {light}\nLooking at: {target}\n\nloaded columns {}  meshes {}  jobs {}\nupload errors {}",
        1000.0 / g.frame_ms.max(0.1),
        g.frame_ms,
        p.x,
        p.y,
        p.z,
        b.x,
        b.y,
        b.z,
        b.x.rem_euclid(16),
        b.y.rem_euclid(16),
        b.z.rem_euclid(16),
        b.x.div_euclid(16),
        b.z.div_euclid(16),
        facing(yaw),
        yaw.to_degrees(),
        pitch.to_degrees(),
        g.session.map().len(),
        g.session.loader().meshes().len(),
        l.submitted,
        g.view.upload_errors(),
    );
    let (shown, needed, pending) = g.session.lod_counts();
    if g.session.far_view() > 0.0 {
        out += &format!(
            "\nfar view {:.0} chunks: {shown}/{needed} tiles ({pending} asked, {} on GPU)",
            g.session.far_view() / 16.0,
            g.view.far_tiles()
        );
        let (squares, wanted, keys) = g.session.voxel_counts();
        out += &format!(
            "\nvoxel LOD: {squares}/{wanted} squares from sections ({keys} keys asked, {} meshed)",
            g.session.voxel_meshed()
        );
        let a = g.view.far_arena();
        const VERT: f64 = std::mem::size_of::<lod::LodVertex>() as f64;
        out += &format!(
            "\nfar arena: {} blocks, {:.1}/{:.1} MiB used, {} free ranges (largest {:.1} MiB), peak {:.1} MiB",
            a.blocks,
            a.used as f64 * VERT / 1048576.0,
            (a.used + a.free) as f64 * VERT / 1048576.0,
            a.free_ranges,
            f64::from(a.largest_free) * VERT / 1048576.0,
            a.high_water as f64 * VERT / 1048576.0,
        );
    }
    if let Some(n) = g.session.net_stats() {
        out += &format!(
            "\nserver: {} players in view, {} corrections (max {:.2} blocks)",
            n.others, n.corrections, n.max_correction
        );
    }
    out
}

/// Compass direction of a view yaw (0 looks towards −Z, north; positive
/// turns towards −X, west).
fn facing(yaw: f64) -> &'static str {
    let q = (yaw.to_degrees().rem_euclid(360.0) / 90.0).round() as i32 % 4;
    ["north (−Z)", "west (−X)", "south (+Z)", "east (+X)"][q as usize]
}

/// A block's display name: `block.core.<name>` from the string tables, or
/// the id with underscores as spaces and capitals (T1-49).
fn block_name(strings: &client::i18n::Strings, name: &str) -> String {
    let key = format!("block.core.{name}");
    let text = strings.get(&key);
    if text != key {
        return text.to_owned();
    }
    name.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every item's icon as an egui texture (nearest filtering, so pixel art
/// stays sharp; T1-49, T1-58).
fn item_icons(
    ctx: &egui::Context,
    textures: &client::textures::BlockTextures,
    registry: &world::Registry,
) -> HashMap<world::BlockStateId, egui::TextureHandle> {
    let n = client::textures::ICON_SIZE;
    registry
        .items()
        .iter()
        .filter_map(|&id| {
            let flat = registry.props(id).collision == world::registry::Collision::None;
            let rgba = client::textures::block_icon(textures, usize::from(id.0), flat)?;
            let tex = ctx.load_texture(
                format!("icon:{}", id.0),
                egui::ColorImage::from_rgba_unmultiplied([n, n], &rgba),
                egui::TextureOptions::NEAREST,
            );
            Some((id, tex))
        })
        .collect()
}

/// An item's display name: `block.<mod>.<block>` from the string tables,
/// else the block's path in title case (T1-58).
fn item_name(
    strings: &client::i18n::Strings,
    registry: &world::Registry,
    id: world::BlockStateId,
) -> String {
    let full = registry.name(id).unwrap_or("?");
    let block = full.split_once('[').map_or(full, |(b, _)| b);
    let (ns, path) = block.split_once(':').unwrap_or(("core", block));
    let key = format!("block.{ns}.{path}");
    let text = strings.get(&key);
    if text != key {
        return text.to_owned();
    }
    block_name(strings, path)
}

/// The creative catalog (T1-58): every item whose name or id contains
/// `search` (case ignored), in registry order.
fn catalog(
    strings: &client::i18n::Strings,
    registry: &world::Registry,
    search: &str,
) -> Vec<world::BlockStateId> {
    let q = search.trim().to_lowercase();
    registry
        .items()
        .iter()
        .copied()
        .filter(|&id| {
            q.is_empty()
                || item_name(strings, registry, id).to_lowercase().contains(&q)
                || registry.name(id).is_some_and(|n| n.contains(&q))
        })
        .collect()
}

/// What a click in the inventory screen does (T1-58): pick up, put down,
/// split, swap; in creative take from or throw onto the catalog. `catalog`
/// is the catalog as shown.
fn inventory_click(g: &mut Game, click: menu::InventoryClick, catalog: &[world::BlockStateId]) {
    use sim::inventory::{Action, MAX_STACK};
    let creative = g.session.game_mode().is_creative();
    let inv = g.session.inventory().clone();
    match (g.cursor, click) {
        // Pick up: the whole stack, or half with the right button.
        (None, menu::InventoryClick::Slot { index, right }) => {
            if let (Some(st), Ok(from)) = (inv.get(index), u8::try_from(index)) {
                let count = if right {
                    st.count.div_ceil(2)
                } else {
                    st.count
                };
                g.cursor = Some(Cursor {
                    from: CursorFrom::Slot(from),
                    stack: ItemStack { count, ..st },
                });
            }
        }
        (
            None,
            menu::InventoryClick::Catalog {
                index: Some(k),
                right,
            },
        ) if creative => {
            if let Some(&item) = catalog.get(k) {
                g.cursor = Some(Cursor {
                    from: CursorFrom::Catalog,
                    stack: ItemStack {
                        item,
                        count: if right { 1 } else { MAX_STACK },
                    },
                });
            }
        }
        (Some(c), menu::InventoryClick::Slot { index, right }) => {
            let Ok(to) = u8::try_from(index) else { return };
            let n = if right { 1 } else { c.stack.count };
            match c.from {
                CursorFrom::Slot(from) if from == to => g.cursor = None,
                CursorFrom::Slot(from) => {
                    let moved = match inv.get(index) {
                        None => Some(n),
                        Some(t) if t.item == c.stack.item => {
                            Some(n.min(MAX_STACK.saturating_sub(t.count)))
                        }
                        // Another item: whole stacks swap.
                        Some(_) => inv
                            .get(usize::from(from))
                            .filter(|s| s.count == n)
                            .map(|_| n),
                    };
                    let Some(moved) = moved.filter(|&m| m > 0) else {
                        return;
                    };
                    if g.session
                        .inventory_action(Action::Move { from, to, count: n })
                    {
                        let left = c.stack.count - moved;
                        g.cursor = (left > 0
                            && inv.get(index).is_none_or(|t| t.item == c.stack.item))
                        .then_some(Cursor {
                            stack: ItemStack {
                                count: left,
                                ..c.stack
                            },
                            ..c
                        });
                    }
                }
                CursorFrom::Catalog => {
                    let count = match inv.get(index) {
                        Some(t) if t.item == c.stack.item => {
                            t.count.saturating_add(n).min(MAX_STACK)
                        }
                        _ => n,
                    };
                    g.session.inventory_action(Action::Set {
                        slot: to,
                        stack: Some(ItemStack { count, ..c.stack }),
                    });
                    if !right {
                        g.cursor = None;
                    }
                }
            }
        }
        // Creative: items put on the catalog are gone.
        (Some(c), menu::InventoryClick::Catalog { index, right }) if creative => match c.from {
            CursorFrom::Slot(from) => {
                let left = inv
                    .get(usize::from(from))
                    .map_or(0, |s| s.count.saturating_sub(c.stack.count));
                g.session.inventory_action(Action::Set {
                    slot: from,
                    stack: (left > 0).then_some(ItemStack {
                        count: left,
                        ..c.stack
                    }),
                });
                g.cursor = None;
            }
            CursorFrom::Catalog => {
                g.cursor = index.and_then(|k| catalog.get(k)).map(|&item| Cursor {
                    from: CursorFrom::Catalog,
                    stack: ItemStack {
                        item,
                        count: if right { 1 } else { MAX_STACK },
                    },
                });
            }
        },
        _ => {}
    }
}

/// Copies the frame for a screenshot (the surface allows `COPY_SRC`).
/// What the screenshot readback needs of the GPU: the device, and the
/// frame's format and size.
#[derive(Clone, Copy)]
struct FrameTarget<'a> {
    device: &'a wgpu::Device,
    format: wgpu::TextureFormat,
    size: (u32, u32),
}

impl Gpu {
    fn frame_target(&self) -> FrameTarget<'_> {
        FrameTarget {
            device: &self.device,
            format: self.config.format,
            size: (self.config.width, self.config.height),
        }
    }
}

fn copy_frame(
    gpu: FrameTarget<'_>,
    encoder: &mut wgpu::CommandEncoder,
    tex: &wgpu::Texture,
) -> wgpu::Buffer {
    let (w, h) = gpu.size;
    let row = (w * 4).div_ceil(256) * 256;
    let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screenshot"),
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    buf
}

/// Writes a copied frame as a 24-bit BMP.
fn save_frame(gpu: FrameTarget<'_>, buf: &wgpu::Buffer, path: &std::path::Path) {
    let (w, h) = gpu.size;
    let row = (w * 4).div_ceil(256) * 256;
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    let _ = gpu.device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(30)),
    });
    let Ok(data) = buf.slice(..).get_mapped_range() else {
        eprintln!("screenshot: mapping failed");
        return;
    };
    let bgra = matches!(
        gpu.format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        let written = save_png(&data, w, h, row, bgra, path);
        match written {
            Ok(()) => println!("screenshot: {}", path.display()),
            Err(e) => eprintln!("screenshot: {e}"),
        }
        return;
    }
    let out_row = (w * 3).div_ceil(4) * 4;
    let mut bmp = Vec::with_capacity((54 + out_row * h) as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(54 + out_row * h).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(w as i32).to_le_bytes());
    bmp.extend_from_slice(&(h as i32).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        let start = bmp.len();
        for x in 0..w {
            let i = (y * row + x * 4) as usize;
            let (r, g, b) = if bgra {
                (data[i + 2], data[i + 1], data[i])
            } else {
                (data[i], data[i + 1], data[i + 2])
            };
            bmp.extend_from_slice(&[b, g, r]);
        }
        bmp.resize(start + out_row as usize, 0);
    }
    match std::fs::write(path, bmp) {
        Ok(()) => println!("screenshot: {}", path.display()),
        Err(e) => eprintln!("screenshot: {e}"),
    }
}

/// Writes a copied frame (rows of `row` bytes, RGBA or BGRA) as an RGB PNG.
fn save_png(
    data: &[u8],
    w: u32,
    h: u32,
    row: u32,
    bgra: bool,
    path: &std::path::Path,
) -> Result<(), String> {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let i = (y * row + x * 4) as usize;
            let px = data.get(i..i + 3).ok_or("short frame")?;
            if bgra {
                rgb.extend_from_slice(&[px[2], px[1], px[0]]);
            } else {
                rgb.extend_from_slice(px);
            }
        }
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut wr| wr.write_image_data(&rgb))
        .map_err(|e| e.to_string())
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.menu.title())
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("error: cannot open a window: {e}");
                event_loop.exit();
                return;
            }
        };
        match self.init_gpu(event_loop, Arc::clone(&window)) {
            Ok(gpu) => self.gpu = Some(gpu),
            Err(e) => {
                eprintln!("error: {e}");
                event_loop.exit();
                return;
            }
        }
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        ));
        self.window = Some(window);
        self.apply_display();
        if let Some(scenario) = self.opts.test.clone() {
            if let Err(e) = self.start_test(scenario) {
                eprintln!("bench: {e}");
                event_loop.exit();
            }
            return;
        }
        if let Some(addr) = self.opts.connect {
            self.join_server(addr);
            return;
        }
        if let Some(name) = self.opts.autoplay.clone() {
            let root = self.opts.data_dir.join("worlds");
            let existing = client::worlds::list(&root)
                .into_iter()
                .find(|(_, i)| i.name == name);
            let dir = match existing {
                Some((d, _)) => Ok(d),
                None => client::worlds::create(&root, &name, client::worlds::seed_from_text("7")),
            };
            match dir {
                Ok(d) => self.open_world(d),
                Err(e) => self.menu.message = Some(e.to_string()),
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let (Some(state), Some(window)) = (&mut self.egui_state, &self.window) {
            let _ = state.on_window_event(window, &event);
        }
        match event {
            WindowEvent::CloseRequested => {
                if self.game.is_some() {
                    self.close_world();
                }
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &mut self.gpu {
                    gpu.config.width = size.width.max(1);
                    gpu.config.height = size.height.max(1);
                    gpu.surface.configure(&gpu.device, &gpu.config);
                    gpu.depth = depth_view(&gpu.device, gpu.config.width, gpu.config.height);
                    if gpu.scene.is_some() {
                        gpu.scene = Some(scene_view(&gpu.device, &gpu.config));
                    }
                    if let Some((_, image)) = &mut gpu.gamma {
                        *image = scene_view(&gpu.device, &gpu.config);
                    }
                    if let Some(g) = self.game.as_mut().and_then(|g| g.graph.as_mut()) {
                        g.resize(&gpu.device, gpu.config.width, gpu.config.height);
                    }
                }
            }
            WindowEvent::Focused(false) if self.bench.is_none() => {
                if let Some(g) = &mut self.game
                    && !g.paused
                {
                    g.paused = true;
                    g.inv_open = false;
                    g.cursor = None;
                    g.switcher = None;
                    g.keys = Keys::default();
                    self.set_grab(false);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // F11: fullscreen, in the menu too (T1-48).
                if event.physical_key == PhysicalKey::Code(KeyCode::F11)
                    && event.state == ElementState::Pressed
                    && !event.repeat
                {
                    let mut s = self.settings.clone();
                    s.fullscreen = !s.fullscreen;
                    self.menu.set_fullscreen(s.fullscreen);
                    self.apply_settings(s, true);
                }
                if let PhysicalKey::Code(code) = event.physical_key
                    && self.game.is_some()
                    && !event.repeat
                {
                    self.game_key(code, event.state == ElementState::Pressed);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } if self.playing() => {
                if !self.grabbed {
                    self.set_grab(true);
                }
                if let Some(g) = &mut self.game {
                    // While F4 is held a click moves the switcher on.
                    if let Some(m) = &mut g.switcher {
                        *m = m.next();
                        return;
                    }
                    match button {
                        MouseButton::Left => {
                            // Hold to dig (T1-38): the frame loop digs.
                            g.keys.dig = true;
                        }
                        MouseButton::Right => {
                            g.session.place_from(g.selected);
                        }
                        MouseButton::Middle => {
                            g.selected = g.session.pick_block(g.selected);
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if let Some(g) = &mut self.game {
                    g.keys.dig = false;
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.playing() => {
                if let Some(g) = &mut self.game {
                    let up = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y > 0.0,
                        MouseScrollDelta::PixelDelta(p) => p.y > 0.0,
                    };
                    if let Some(m) = &mut g.switcher {
                        *m = m.next();
                        return;
                    }
                    // Zooming: the wheel sets the magnification.
                    if g.keys.zoom {
                        let f = if up { 2f32.sqrt() } else { 0.5f32.sqrt() };
                        g.zoom_power = (g.zoom_power * f).clamp(ZOOM_MIN, ZOOM_MAX);
                        return;
                    }
                    // Flying: the wheel sets the fly speed; walking: the hotbar.
                    if g.session.is_flying() {
                        g.session.adjust_fly_speed(if up { 1 } else { -1 });
                        return;
                    }
                    let n = sim::inventory::HOTBAR_SLOTS;
                    g.selected = if up {
                        (g.selected + n - 1) % n
                    } else {
                        (g.selected + 1) % n
                    };
                }
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    fn device_event(&mut self, _event_loop: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && self.playing()
            && self.grabbed
        {
            let s = f64::from(self.settings.mouse_sensitivity) / 1000.0;
            if let Some(g) = &mut self.game {
                // Zoomed in, the view turns slower in proportion.
                let s = s / f64::from(g.zoom);
                g.session.look(-delta.0 * s, -delta.1 * s);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // A bench run must end even when no frame is drawn (T1-26).
        let stop = match &mut self.bench {
            Some(b) => b.watchdog(
                self.game.as_ref().map(|g| &g.session),
                self.game.as_ref().and_then(|g| g.playing_since),
            ),
            None => false,
        };
        if stop {
            self.finish_bench(event_loop);
            return;
        }
        // Frame rate cap (T1-30); bench runs are never capped.
        let cap = if self.bench.is_some() {
            0
        } else {
            self.settings.max_fps
        };
        // Vsync through mailbox does not wait for the display, so the cap
        // keeps the display's rate (T1-33).
        let mailbox = self
            .gpu
            .as_ref()
            .is_some_and(|g| g.config.present_mode == wgpu::PresentMode::Mailbox);
        let cap = match (
            mailbox,
            self.window.as_ref().and_then(|w| w.current_monitor()),
        ) {
            (true, Some(m)) => vsync_cap(cap, m.refresh_rate_millihertz()),
            (true, None) => vsync_cap(cap, None),
            _ => cap,
        };
        if cap > 0 {
            let due = self.last_frame + Duration::from_secs_f64(1.0 / f64::from(cap));
            wait_until(due);
        }
        event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(game) = self.game.take()
            && let Err(e) = game.session.close()
        {
            eprintln!("error: saving the world failed: {e}");
        }
    }
}

/// Loads the menu strings for `lang` from `mods` into `menu` (T1-40); on an
/// error the menu keeps its strings and the error is returned.
fn load_strings(menu: &mut Menu, mods: &world::ModSet, lang: &str) -> Option<String> {
    match client::i18n::Strings::load(mods, lang) {
        Ok(s) => {
            menu.set_strings(s);
            None
        }
        Err(e) => Some(e),
    }
}

/// The F3 line with the render graph's GPU time per stage (T1-41) and the
/// screen-space ambient occlusion's (T1-63), e.g.
/// `GPU ms: shadow 1.20 · gbuffer_opaque 3.40 · ssao 0.80`; empty without
/// timestamps.
fn stage_times_line(times: &[render::graph::timing::StageTime], ssao: Option<f32>) -> String {
    let parts: Vec<String> = times
        .iter()
        .map(|t| format!("{} {:.2}", t.stage.name(), t.ms))
        .chain(ssao.map(|ms| format!("ssao {ms:.2}")))
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!("\nGPU ms: {}", parts.join(" · "))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_gpu_line_lists_the_stages_and_the_occlusion() {
        use super::stage_times_line;
        use render::graph::Stage;
        use render::graph::timing::StageTime;
        let times = [StageTime {
            stage: Stage::Shadow,
            ms: 1.2,
        }];
        assert_eq!(stage_times_line(&[], None), "");
        assert_eq!(stage_times_line(&[], Some(0.8)), "\nGPU ms: ssao 0.80");
        assert_eq!(
            stage_times_line(&times, Some(0.8)),
            "\nGPU ms: shadow 1.20 · ssao 0.80"
        );
    }

    use super::{
        FrameTarget, copy_frame, ease_zoom, present_mode, save_frame, vsync_cap, zoom_lod,
        zoomed_fov,
    };
    use wgpu::PresentMode;

    /// A test-mode screenshot through the game's own readback and PNG
    /// writer (T1-66), on whatever adapter there is: software Vulkan in CI
    /// (`REQUIRE_GPU` makes a missing adapter a failure). The width is odd so
    /// the rows are padded, and the frame is BGRA like most swap chains.
    #[test]
    fn a_screenshot_is_read_back_and_written_as_png() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
        let adapter = match pollster::block_on(
            instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
        ) {
            Ok(a) => a,
            Err(_) if std::env::var_os("REQUIRE_GPU").is_some() => {
                panic!("REQUIRE_GPU is set but no GPU adapter was found")
            }
            Err(_) => {
                eprintln!("skipped: no GPU adapter");
                return;
            }
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("device");
        let (w, h) = (67u32, 5u32);
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let size = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        // Memory order B, G, R, A: blue = x, green = y, red = 7.
        let mut texels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                texels.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        queue.write_texture(
            tex.as_image_copy(),
            &texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            size,
        );
        let target = FrameTarget {
            device: &device,
            format,
            size: (w, h),
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        let buf = copy_frame(target, &mut encoder, &tex);
        queue.submit([encoder.finish()]);
        let path = std::env::temp_dir().join(format!("client-shot-{}.png", std::process::id()));
        save_frame(target, &buf, &path);

        let file = std::fs::File::open(&path).expect("the screenshot was written");
        let mut reader = png::Decoder::new(std::io::BufReader::new(file))
            .read_info()
            .expect("a PNG");
        assert_eq!((reader.info().width, reader.info().height), (w, h));
        let mut rgb = vec![0; reader.output_buffer_size().expect("size")];
        let info = reader.next_frame(&mut rgb).expect("pixels");
        assert_eq!(info.color_type, png::ColorType::Rgb);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 3) as usize;
                assert_eq!(rgb[i..i + 3], [7, y as u8, x as u8], "pixel ({x}, {y})");
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_zoom_narrows_the_view_eases_and_refines_the_lod() {
        assert!((zoomed_fov(70.0, 1.0) - 70.0).abs() < 1e-4);
        let z4 = zoomed_fov(70.0, 4.0);
        let ratio = (70f32.to_radians() / 2.0).tan() / (z4.to_radians() / 2.0).tan();
        assert!((ratio - 4.0).abs() < 1e-3, "4x magnification: {ratio}");
        // Eases monotonically and arrives.
        let mut z = 1.0;
        let mut last = z;
        for _ in 0..60 {
            z = ease_zoom(z, 4.0, 1.0 / 60.0);
            assert!(z >= last);
            last = z;
        }
        assert_eq!(z, 4.0);
        assert_eq!(zoom_lod(70.0, 1.6, 1.0).0, 0);
        assert_eq!(zoom_lod(70.0, 1.6, 4.0).0, 2);
        assert_eq!(zoom_lod(70.0, 1.6, 16.0).0, 4);
        let (_, wide) = zoom_lod(70.0, 1.6, 2.0);
        let (_, narrow) = zoom_lod(70.0, 1.6, 8.0);
        assert!(narrow < wide && narrow > 0.0);
    }

    #[test]
    fn vsync_prefers_mailbox_and_caps_at_the_refresh_rate() {
        let both = [PresentMode::Fifo, PresentMode::Mailbox];
        assert_eq!(present_mode(false, true, &both), PresentMode::Mailbox);
        assert_eq!(
            present_mode(false, true, &[PresentMode::Fifo]),
            PresentMode::AutoVsync
        );
        assert_eq!(present_mode(false, false, &both), PresentMode::AutoNoVsync);
        assert_eq!(present_mode(true, true, &both), PresentMode::AutoNoVsync);
        assert_eq!(vsync_cap(0, Some(59_940)), 60);
        assert_eq!(vsync_cap(0, Some(144_000)), 144);
        assert_eq!(vsync_cap(0, None), 60);
        assert_eq!(vsync_cap(40, Some(144_000)), 40, "a lower user cap stays");
        assert_eq!(vsync_cap(250, Some(60_000)), 60);
    }
}
