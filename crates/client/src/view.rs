//! The world on screen: the T1-11 terrain renderer fed from a session, with
//! block textures (own installation or fallback), cave culling and the camera.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use client::session::Session;
use client::textures::BlockTextures;
use glam::{IVec3, Vec3};
use mesh::MeshChunkBuilder;
use mesh::grid::mesh_sections;
use render::entities::{BoxCamera, BoxInstance, BoxRenderer, player_boxes};
use render::grids::{GridDraw, GridRenderer};
use render::ssao::{self, SsaoPass, SsaoQuality, SsaoView};
use render::terrain::camera::{look_to, perspective};
use render::terrain::culling::{Frustum, cave_visible};
use render::terrain::profiles::RenderSettings;
use render::terrain::renderer::{
    CameraParams, DEFAULT_FOLIAGE_TINT, DEFAULT_GRASS_TINT, FrameStats, RelativeView, TerrainPath,
    TerrainRenderer, TerrainTextures,
};

/// Quads the shared buffer holds (8 bytes each, 96 MiB). Measured need
/// (`capacity_probe`, classic_plus): 1.9 M quads at 16 chunks, 4.1 M at 24;
/// ≈ 7.2 M expected at 32 (area × (65/49)²).
const QUAD_CAPACITY: u32 = 12 << 20;

/// Hands the far renderer the texture detail its vertices name (T1-44).
fn set_far_materials(
    far: &mut render::far::LodRenderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    textures: &BlockTextures,
) {
    let states = textures.layer_table.len() / 6;
    let (_, m) = client::textures::lod_materials(textures, states);
    far.set_materials(device, queue, m.size, m.layers, &m.levels);
}

/// Sky color (linear RGB), also the fog color and the clear color.
pub const SKY: [f32; 3] = [0.55, 0.72, 0.95];
/// How strongly screen-space ambient occlusion darkens (T1-63); the near
/// terrain already has vertex AO, so well below full.
const SSAO_STRENGTH: f32 = 0.7;

/// GPU state of the world being played.
pub struct WorldView {
    terrain: TerrainRenderer,
    /// Moving grids (T4-06), and the mesher for their sections.
    grids: GridRenderer,
    grid_mesher: MeshChunkBuilder,
    boxes: BoxRenderer,
    /// The targeted block's outline (T1-38).
    outline: render::outline::OutlineRenderer,
    box_list: Vec<BoxInstance>,
    visible: HashSet<IVec3>,
    /// The loader's cave-culling visibility, re-keyed for `cave_visible`
    /// (kept between frames so the copy does not allocate).
    visibility: HashMap<IVec3, mesh::ChunkVisibility>,
    prepare_cost: PrepareCost,
    /// Far-LOD tiles (T1-28).
    far: render::far::LodRenderer,
    /// Whether the far pass draws this frame.
    far_on: bool,
    /// The far renderer's ready mask needs rebuilding (T1-32).
    mask_dirty: bool,
    mask_center: Option<(i32, i32)>,
    /// Mesh chunks per mesh column (scratch for the mask).
    mesh_columns: HashMap<(i32, i32), i32>,
    upload_errors: u32,
    /// The camera of the last `prepare` (render graphs need it).
    last_camera: Option<CameraParams>,
    /// The projection ambient occlusion reads the depth with (T1-63).
    ssao_view: Option<SsaoView>,
    ssao: Option<(SsaoQuality, wgpu::TextureFormat, SsaoPass)>,
}

/// The most a shader pack's render targets may take (T1-22).
const GRAPH_TARGET_BUDGET: u64 = 256 << 20;

/// Where the last [`WorldView::prepare`] spent its time (T1-26).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PrepareCost {
    /// Copying the loader's visibility for cave culling.
    pub visibility: Duration,
    /// Cave culling and the frustum (the visible mesh chunks).
    pub cull: Duration,
    /// Other players' boxes.
    pub boxes: Duration,
    /// The terrain renderer: draw lists, the light index and their uploads.
    pub terrain: Duration,
    /// Mesh chunks found visible.
    pub visible: u32,
}

/// What one [`WorldView::sync`] uploaded and how long it took.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SyncCost {
    /// Collecting re-packed batches and writing them to the GPU.
    pub batch_time: Duration,
    /// Light atlas removals and writes.
    pub light_time: Duration,
    /// Batches written (an empty one removes a batch).
    pub batches: u32,
    /// Quads in those batches.
    pub quads: u32,
    /// Sections whose light was written.
    pub light_sections: u32,
    /// Sections whose light was dropped (their column unloaded).
    pub removed_sections: u32,
}

impl WorldView {
    /// Creates the renderer with the block textures built for this world.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: TerrainPath,
        format: wgpu::TextureFormat,
        textures: &BlockTextures,
    ) -> Self {
        let layer_table = &textures.layer_table;
        let empty: Vec<Vec<u8>> = Vec::new();
        let (size, layers, levels) = textures
            .set
            .arrays()
            .first()
            .map_or((16, 0, empty.as_slice()), |a| {
                (a.size(), a.layers() as u32, a.levels())
            });
        let terrain = TerrainRenderer::new(
            device,
            queue,
            path,
            format,
            &TerrainTextures {
                size,
                layers,
                levels,
            },
            layer_table,
            QUAD_CAPACITY,
        );
        let mut far = render::far::LodRenderer::new(device, format);
        set_far_materials(&mut far, device, queue, textures);
        Self {
            terrain,
            grids: GridRenderer::new(device, format),
            grid_mesher: MeshChunkBuilder::new(),
            boxes: BoxRenderer::new(device, format),
            outline: render::outline::OutlineRenderer::new(device, format),
            box_list: Vec::new(),
            visible: HashSet::new(),
            visibility: HashMap::new(),
            prepare_cost: PrepareCost::default(),
            far,
            far_on: false,
            mask_dirty: true,
            mask_center: None,
            mesh_columns: HashMap::new(),
            upload_errors: 0,
            last_camera: None,
            ssao_view: None,
            ssao: None,
        }
    }

    /// Uploads what changed in the session since the last frame and reports
    /// how much it was (T1-25 spike attribution).
    pub fn sync(&mut self, queue: &wgpu::Queue, session: &mut Session) -> SyncCost {
        let t0 = Instant::now();
        let mut cost = SyncCost::default();
        let (terrain, errors) = (&mut self.terrain, &mut self.upload_errors);
        let mut pending_light = Vec::new();
        let mut removed = Vec::new();
        let (batches, quads) = (&mut cost.batches, &mut cost.quads);
        session.render_updates(
            |sp| removed.push(IVec3::new(sp.x, sp.y, sp.z)),
            |pos, packed| {
                *batches += 1;
                *quads += packed.len() as u32;
                if terrain.upload_batch(queue, pos, packed).is_err() {
                    *errors += 1;
                }
            },
            |sp, l| pending_light.push((IVec3::new(sp.x, sp.y, sp.z), l.clone())),
        );
        let terrain = &self.terrain;
        session.tint_updates(|c, t| terrain.upload_tints(queue, c.x, c.z, &t.grass, &t.foliage));
        let t1 = Instant::now();
        cost.batch_time = t1 - t0;
        cost.removed_sections = removed.len() as u32;
        if cost.batches > 0 || !removed.is_empty() {
            self.mask_dirty = true;
        }
        cost.light_sections = pending_light.len() as u32;
        // Free unloaded sections' bricks before new light takes slots.
        for sp in removed {
            self.terrain.remove_section_light(queue, sp);
        }
        for (sp, l) in pending_light {
            if self.terrain.set_section_light(queue, sp, &l).is_err() {
                self.upload_errors += 1;
            }
        }
        cost.light_time = t1.elapsed();
        cost
    }

    /// Replaces the block textures (resource packs changed).
    pub fn set_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        textures: &BlockTextures,
    ) {
        let empty: Vec<Vec<u8>> = Vec::new();
        let (size, layers, levels) = textures
            .set
            .arrays()
            .first()
            .map_or((16, 0, empty.as_slice()), |a| {
                (a.size(), a.layers() as u32, a.levels())
            });
        self.terrain.set_textures(
            device,
            queue,
            &TerrainTextures {
                size,
                layers,
                levels,
            },
            &textures.layer_table,
        );
        set_far_materials(&mut self.far, device, queue, textures);
    }

    /// Block textures in the far view (T1-44) on or off.
    pub fn set_far_textures(&mut self, on: bool) {
        self.far.set_textured(on);
    }

    /// Texture filtering (mip levels) on or off (T1-50); cheap when unchanged.
    pub fn set_mipmaps(&mut self, device: &wgpu::Device, on: bool) {
        self.terrain.set_mipmaps(device, on);
    }

    /// Uses a shader pack's terrain hooks (`None` = built-in); errors leave
    /// the current look in place.
    pub fn set_shader(&mut self, device: &wgpu::Device, shade: Option<&str>) -> Result<(), String> {
        self.terrain.set_shader_pack(device, shade)
    }

    /// Shader pack option values (up to 32) and time.
    pub fn set_pack_params(&self, queue: &wgpu::Queue, options: &[f32; 32], time: f32) {
        self.terrain.set_pack_params_v2(queue, options, time);
    }

    /// Builds a hook version 2 pack's render graph for this view (T1-22).
    pub fn build_graph(
        &mut self,
        device: &wgpu::Device,
        pack: &render::graph::exec::GraphPack,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        settings: render::graph::PackSettings,
    ) -> Result<render::graph::exec::GraphRenderer, render::graph::GraphError> {
        let limits = render::graph::GraphLimits {
            width: size.0,
            height: size.1,
            max_target_bytes: GRAPH_TARGET_BUDGET,
            max_color_attachments: device.limits().max_color_attachments,
            supported: &render::graph::SUPPORTED_STAGES,
        };
        let result = render::graph::exec::GraphRenderer::new_with(
            device,
            &mut self.terrain,
            pack,
            format,
            size,
            &limits,
            settings,
        );
        if result.is_err() {
            self.terrain.set_cull_margin(0.0);
        }
        result
    }

    /// The `block_id` of every state for a version 2 pack's `block_ids`
    /// (from the session's block names and tags).
    pub fn set_pack_block_ids(
        &mut self,
        queue: &wgpu::Queue,
        registry: &world::Registry,
        entries: &[String],
    ) {
        let states = (0..registry.len())
            .filter_map(|i| u16::try_from(i).ok())
            .map(|i| {
                let id = world::BlockStateId(i);
                (registry.name(id).unwrap_or_default(), registry.tags(id))
            });
        let ids = render::graph::pack_block_ids(entries, states);
        self.terrain.set_pack_block_ids(queue, &ids);
    }

    /// Back to the built-in look's culling (no vertex displacement).
    pub fn drop_graph(&mut self) {
        self.terrain.set_cull_margin(0.0);
    }

    /// Records the frame through a render graph into `output`, after
    /// [`Self::prepare`], with the entity boxes, then the far LOD behind it.
    pub fn render_graph(
        &mut self,
        graph: &mut render::graph::exec::GraphRenderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        (time, options): (f32, [f32; 32]),
        output: &wgpu::TextureView,
    ) {
        let Some(camera) = self.last_camera else {
            return;
        };
        let ssao = self.ssao.as_ref().map(|(q, ..)| *q).zip(self.ssao_view);
        graph.set_ssao(device, queue, ssao);
        graph.render_with_entities(
            device,
            queue,
            encoder,
            &mut self.terrain,
            &render::graph::exec::FrameParams {
                camera,
                time,
                sun: glam::Vec3::new(0.45, 0.8, 0.35),
                options,
            },
            Some(&self.boxes),
            output,
        );
        // The far LOD where the pack drew nothing (T1-31): graphs clear
        // their own targets, so it cannot go first as in the built-in look.
        if self.far_on {
            let size = graph.size();
            self.far
                .render_behind(device, encoder, output, size, graph.depth_view());
        }
    }

    /// Applies the session's far-LOD meshes and removals (T1-28): height
    /// tiles and squares of voxel sections, then the mask of the squares
    /// drawn from sections, which hides the tiles under them (T1-59).
    pub fn sync_far(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, session: &mut Session) {
        let far = &mut self.far;
        session.lod_updates(|c| match c {
            client::far::LodChange::Mesh(k, v) => far.set_mesh(device, queue, k, v),
            client::far::LodChange::Remove(k) => far.remove(k),
        });
        far.set_selected(session.far_selection());
        if let Some(center) = session.voxel_mask() {
            far.set_owned(queue, center, session.voxel_owned());
        }
    }

    /// Far-LOD tiles on the GPU.
    #[must_use]
    pub fn far_tiles(&self) -> usize {
        self.far.tile_count()
    }

    /// Squares of voxel LOD sections on the GPU (T1-59).
    #[must_use]
    pub fn far_squares(&self) -> usize {
        self.far.square_count()
    }

    /// The far meshes' vertex arena (T1-60, debug screen).
    #[must_use]
    pub fn far_arena(&self) -> render::arena::ArenaStats {
        self.far.arena_stats()
    }

    /// Records the far pass into `target`, cleared to `clear` first, when
    /// the far view is on; returns whether it did (then the terrain pass
    /// must load the target instead of clearing it).
    pub fn render_far(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: (u32, u32),
        clear: wgpu::Color,
    ) -> bool {
        if self.far_on {
            self.far.render(device, encoder, target, size, clear);
        }
        self.far_on
    }

    /// After [`Self::render_far`] drew: writes the LOD's depth into the
    /// terrain's depth buffer, which the world pass then loads (T1-39).
    pub fn write_far_depth(&self, encoder: &mut wgpu::CommandEncoder, depth: &wgpu::TextureView) {
        self.far.write_terrain_depth(encoder, depth);
    }

    /// Tells the far renderer which columns the terrain draws (all their
    /// mesh chunks are ready), when the meshes or the player's column
    /// changed (T1-32).
    fn update_ready_mask(&mut self, queue: &wgpu::Queue, session: &Session) {
        let p = session.player().pos;
        let center = ((p.x / 16.0).floor() as i32, (p.z / 16.0).floor() as i32);
        if !self.mask_dirty && self.mask_center == Some(center) {
            return;
        }
        self.mask_dirty = false;
        self.mask_center = Some(center);
        let b = session.map().bounds();
        let levels = (b.min_section_y + b.section_count as i32 - 1).div_euclid(2)
            - b.min_section_y.div_euclid(2)
            + 1;
        self.mesh_columns.clear();
        for m in session.loader().meshes().keys() {
            *self.mesh_columns.entry((m.x, m.z)).or_insert(0) += 1;
        }
        let ready = self
            .mesh_columns
            .iter()
            .filter(|&(_, &n)| n >= levels)
            .flat_map(|(&(mx, mz), _)| {
                [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, k)| (mx * 2 + i, mz * 2 + k))
            });
        self.far.set_ready(queue, Some(center), ready);
    }

    /// Culls and prepares a frame; returns the camera used.
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        session: &Session,
        settings: &RenderSettings,
        fov_degrees: f32,
        aspect: f32,
        alpha: f64,
    ) -> FrameStats {
        let (eye_f64, dir) = session.camera(alpha);
        let (eye, dir) = (eye_f64.as_vec3(), dir.as_vec3());
        let far = settings.render_distance as f32 * 16.0;
        // The far plane reaches every loaded block: the render distance
        // horizontally and the whole world height vertically, so the terrain
        // stays when the camera is high above it (T1-47).
        let bounds = session.map().bounds();
        let rows = (
            bounds.min_y().div_euclid(32),
            (bounds.max_y() - 1).div_euclid(32),
        );
        let height = (eye.y - bounds.min_y() as f32)
            .abs()
            .max((eye.y - bounds.max_y() as f32).abs());
        let terrain_far = (far + 32.0).hypot(height);
        let proj = perspective(fov_degrees.to_radians(), aspect, 0.1, terrain_far);
        let view_proj = proj * look_to(eye, dir, Vec3::Y);
        // Camera-relative drawing (T4-07): precise far from the origin.
        let relative = RelativeView::new(proj, eye_f64, dir);
        // With the far view on, the fog moves out to its end: the terrain
        // edge meets the LOD instead of fading into the sky (T1-28).
        let lod_far = session.far_view() as f32;
        self.far_on = lod_far > far;
        let fog = if self.far_on {
            let fog = if settings.fog {
                (lod_far * 0.6, lod_far)
            } else {
                (lod_far * 4.0, lod_far * 4.0 + 1.0)
            };
            // Reversed depth (near and far swapped): precise from 1 block
            // to 16 km, so the LOD can stand in for columns right next to
            // the player that are not ready yet (T1-32).
            let lod_proj = perspective(fov_degrees.to_radians(), aspect, lod_far + 256.0, 1.0)
                * look_to(eye, dir, Vec3::Y);
            self.update_ready_mask(queue, session);
            self.far
                .set_planes((1.0, lod_far + 256.0), (0.1, terrain_far));
            self.far.prepare(queue, lod_proj, eye, fog, SKY);
            fog
        } else if settings.fog {
            (far * settings.fog_start, far)
        } else {
            // No fog (T1-48): it starts past everything drawn.
            (terrain_far * 4.0, terrain_far * 4.0 + 1.0)
        };
        let camera = CameraParams {
            relative: Some(relative),
            view_proj,
            position: eye,
            daylight: 1.0,
            fog,
            sky: SKY,
        };
        self.last_camera = Some(camera);
        self.ssao_view = Some(SsaoView {
            fov_y: fov_degrees.to_radians(),
            aspect,
            near: 0.1,
            far: terrain_far,
            strength: SSAO_STRENGTH,
            // Fogged surfaces must not darken.
            fade_end: fog.0.min(ssao::FADE_END),
        });
        let mut cost = PrepareCost::default();
        self.terrain.set_smooth_light(settings.smooth_light);
        self.terrain
            .set_ambient_occlusion(settings.ambient_occlusion);
        self.terrain.set_translucent(settings.translucent_water);
        self.terrain.set_brightness(settings.brightness);
        let t0 = Instant::now();
        let visible = if settings.cave_culling {
            self.visibility.clear();
            self.visibility.extend(
                session
                    .loader()
                    .visibility()
                    .iter()
                    .map(|(m, v)| (IVec3::new(m.x, m.y, m.z), *v)),
            );
            let t1 = Instant::now();
            cost.visibility = t1 - t0;
            let frustum = Frustum::from_view_proj(view_proj);
            let cam = (eye / 32.0).floor().as_ivec3();
            let radius = (far / 32.0).ceil() as i32 + 1;
            self.visible.clear();
            for c in cave_visible(cam, &self.visibility, Some(&frustum), radius, rows, 32.0) {
                self.visible.insert(c.div_euclid(IVec3::splat(2)));
            }
            cost.cull = t1.elapsed();
            cost.visible = self.visible.len() as u32;
            Some(&self.visible)
        } else {
            None
        };
        let t2 = Instant::now();
        // Other players on a server, as boxes until models exist.
        self.box_list.clear();
        for o in session.others() {
            let color = if o.kind == 0 {
                // Players: a stable color from the ID.
                let h = (o.id.0.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as u32;
                let hue = |shift: u32| 0.25 + f32::from(((h >> shift) & 0xff) as u8) / 255.0 * 0.6;
                [hue(0), hue(8), hue(16)]
            } else {
                // Test entities (T2-07): green.
                [0.2, 0.75, 0.25]
            };
            self.box_list
                .extend(player_boxes(o.pos.as_vec3(), o.yaw, color));
        }
        self.boxes.prepare(
            queue,
            &BoxCamera {
                view_proj,
                eye,
                fog: camera.fog,
                sky: SKY,
            },
            &self.box_list,
        );
        // The targeted block's outline (T1-38), a full block for now.
        let target = session.target().map(|hit| {
            let b = hit.block;
            render::outline::outline_box(
                glam::Vec3::new(b.x as f32, b.y as f32, b.z as f32),
                glam::Vec3::ONE,
            )
        });
        // Cracks only on the outlined block (they reset when it changes).
        let crack = session
            .crack()
            .zip(session.target())
            .filter(|((dug, _), hit)| *dug == hit.block)
            .map(|((_, stage), _)| stage);
        self.outline.prepare(queue, view_proj, target, crack);
        let t3 = Instant::now();
        cost.boxes = t3 - t2;
        let stats = self.terrain.prepare(queue, &camera, visible);
        cost.terrain = t3.elapsed();
        self.prepare_cost = cost;
        stats
    }

    /// Meshes the grids the server changed and places all of them for this
    /// frame (T4-05). Call after [`Self::prepare`].
    pub fn sync_grids(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        session: &mut Session,
    ) {
        let now = Instant::now();
        let changed = session.take_changed_grids();
        let registry = session.registry();
        for id in changed {
            let Some(g) = session.grids().get(id) else {
                self.grids.remove(id);
                continue;
            };
            let sections = g
                .grid
                .sections()
                .map(|(p, s)| (p, s.blocks.clone()))
                .collect();
            let meshed = mesh_sections(&mut self.grid_mesher, &sections, |b| {
                registry.props(b).transparent
            });
            let chunks: Vec<_> = meshed.iter().map(|(p, q)| ([p.x, p.y, p.z], q)).collect();
            self.grids.upload(device, id, &chunks, GridDraw::default());
        }
        let tint = |c: [u8; 3]| c.map(|v| (f32::from(v) / 255.0).powf(2.2));
        for (id, g) in session.grids().iter() {
            let pose = g.pose(now);
            // The world's light where the grid's center of mass is.
            let center = g
                .grid
                .mass()
                .props()
                .map_or(glam::DVec3::ZERO, |m| m.center);
            let at = pose.to_world(center).floor().as_ivec3();
            let (block_light, sky_light) = session
                .light_at(world::coords::BlockPos::new(at.x, at.y, at.z))
                .unwrap_or((0, 15));
            self.grids.set_draw(
                id,
                GridDraw {
                    position: pose.position,
                    rotation: pose.rotation,
                    block_light,
                    sky_light,
                    grass: tint(DEFAULT_GRASS_TINT),
                    foliage: tint(DEFAULT_FOLIAGE_TINT),
                },
            );
        }
        if let Some(camera) = self.last_camera {
            self.grids.prepare(device, queue, &self.terrain, &camera);
        }
    }

    /// Where the last [`Self::prepare`] spent its time.
    #[must_use]
    pub fn last_prepare_cost(&self) -> PrepareCost {
        self.prepare_cost
    }

    /// Records the world: [`Self::render_opaque`], then [`Self::render_over`].
    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.render_opaque(pass);
        self.render_over(pass);
    }

    /// The opaque terrain and boxes.
    pub fn render_opaque(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.terrain.render(pass);
        self.grids.render(pass);
        self.boxes.render(pass);
    }

    /// What goes over them: blended water back to front (T1-41) and the
    /// targeted block's outline.
    pub fn render_over(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.terrain.render_translucent(pass);
        self.outline.render(pass);
    }

    /// Screen-space ambient occlusion (T1-63) from the next frame on
    /// (`None`: off), for targets of `format`. Call after [`Self::prepare`].
    pub fn set_ssao(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        quality: Option<SsaoQuality>,
    ) {
        let Some(quality) = quality else {
            self.ssao = None;
            return;
        };
        if self
            .ssao
            .as_ref()
            .is_none_or(|(q, f, _)| (*q, *f) != (quality, format))
        {
            let mut pass = SsaoPass::new(device, format, quality);
            pass.enable_timing(device, queue);
            self.ssao = Some((quality, format, pass));
        }
        if let (Some((_, _, pass)), Some(view)) = (&self.ssao, &self.ssao_view) {
            pass.set_view(queue, view);
        }
    }

    /// Whether [`Self::render_ssao`] draws anything.
    #[must_use]
    pub fn ssao_on(&self) -> bool {
        self.ssao.is_some()
    }

    /// Call after submitting a frame: starts the ambient occlusion's GPU
    /// time readback.
    pub fn after_submit(&mut self) {
        if let Some((_, _, pass)) = &mut self.ssao {
            pass.after_submit();
        }
    }

    /// GPU milliseconds of the ambient occlusion in the built-in look.
    pub fn ssao_ms(&mut self) -> Option<f32> {
        self.ssao.as_mut().and_then(|(_, _, pass)| pass.gpu_ms())
    }

    /// Darkens `target` by the occlusion found in the opaque `depth`.
    pub fn render_ssao(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::TextureView,
        target: &wgpu::TextureView,
    ) {
        if let Some((_, _, pass)) = &mut self.ssao {
            pass.render(device, encoder, depth, target);
        }
    }

    /// Batches or light sections that did not fit (shown in the debug overlay).
    #[must_use]
    pub fn upload_errors(&self) -> u32 {
        self.upload_errors
    }
}
