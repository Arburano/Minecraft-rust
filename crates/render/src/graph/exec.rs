//! Runs a validated render graph (ADR-0015) on the GPU: allocates the
//! targets, builds the pipelines of the pack's passes, and records a frame:
//! the opaque geometry (the pack's G-buffer pass or the built-in forward
//! pass), the full-screen deferred and composite passes, and the final pass
//! into the output view.
//!
//! The engine keeps the geometry: quad decoding, culling and draw
//! submission are [`TerrainRenderer`]'s. A pack supplies hooks and the
//! wiring of targets. Any error while building names the pass, so the
//! caller can fall back to the built-in look.

use std::collections::BTreeMap;

use glam::{Mat4, Vec3};

use super::timing::{BudgetWatch, StageTime, StageTimer, writes};
use super::{
    GraphError, GraphLimits, GraphManifest, PackSetting, PackSettings, ShadowDecl, Stage,
    ValidGraph,
};
use crate::entities::BoxRenderer;
use crate::ssao::{SsaoPass, SsaoQuality, SsaoView};
use crate::terrain::camera::{look_to, orthographic};
use crate::terrain::hooks::{ReadKind, compose_fullscreen, shadow_sampler_binding, validate};
use crate::terrain::renderer::{CameraParams, DEPTH_FORMAT, SHADOW_FORMAT, TerrainRenderer};

/// A version 2 pack: its manifest and the WGSL files it names.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphPack {
    /// `shaderpack.toml`.
    pub manifest: GraphManifest,
    /// File name → WGSL source.
    pub files: BTreeMap<String, String>,
}

/// What changes every frame besides the camera.
#[derive(Clone, Copy, Debug)]
pub struct FrameParams {
    /// The camera (same as for the terrain renderer).
    pub camera: CameraParams,
    /// Seconds since the world opened.
    pub time: f32,
    /// Direction towards the sun (normalized by the engine).
    pub sun: Vec3,
    /// Option values (up to 32).
    pub options: [f32; 32],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct PackFrameUniform {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    prev_view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    prev_camera: [f32; 4],
    viewport: [f32; 4],
    frame: [f32; 4],
    fog: [f32; 4],
    sky: [f32; 4],
    sun: [f32; 4],
    options: [[f32; 4]; 8],
    shadow: [[[f32; 4]; 4]; 4],
    shadow_splits: [f32; 4],
    shadow_info: [f32; 4],
    jitter: [f32; 4],
    /// x: `PackSettings::bits`; yzw pad the struct to 16 bytes.
    settings: [u32; 4],
}

/// Blocks above a cascade's sphere whose casters still throw shadows into it.
const SHADOW_CASTER_REACH: f32 = 192.0;

/// The shadow cascades of a frame: light view-projections, where each
/// cascade ends (blocks from the camera) and the world size of a texel of
/// the first one.
#[derive(Clone, Debug, PartialEq)]
pub struct Cascades {
    /// World → shadow clip space, one per cascade.
    pub view_projs: Vec<Mat4>,
    /// The end of each cascade, in blocks from the camera.
    pub splits: [f32; 4],
    /// World size of a texel of the first cascade.
    pub texel: f32,
}

/// Fits `decl.cascades` shadow cascades to the camera's view: the view
/// slices up to `decl.distance` (split between logarithmic and uniform),
/// each covered by an orthographic box towards `sun` around the slice's
/// bounding sphere. The box moves in whole texels, so shadows do not
/// shimmer while the camera moves.
#[must_use]
pub fn fit_cascades(camera: &CameraParams, sun: Vec3, decl: &ShadowDecl) -> Cascades {
    let inv = camera.view_proj.inverse();
    let eye = camera.position;
    let far: Vec<Vec3> = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
        .iter()
        .map(|&(x, y)| inv.project_point3(Vec3::new(x, y, 1.0)))
        .collect();
    let far_center = far.iter().copied().sum::<Vec3>() / 4.0;
    let forward = (far_center - eye).normalize_or_zero();
    let far_depth = (far_center - eye).dot(forward).max(1.0);
    let reach = decl.distance.min(far_depth);
    let n = decl.cascades.clamp(1, super::MAX_CASCADES) as usize;
    let mut splits = [0.0f32; 4];
    for (k, split) in splits.iter_mut().enumerate().take(n) {
        let t = (k + 1) as f32 / n as f32;
        let log = reach.powf(t);
        let uniform = reach * t;
        *split = 0.75 * log + 0.25 * uniform;
    }
    let light = sun.normalize_or(Vec3::Y);
    let up = if light.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let rotation = look_to(Vec3::ZERO, -light, up);
    let res = decl.resolution as f32;
    let mut view_projs = Vec::with_capacity(n);
    let mut texel = 0.0;
    let mut start = 0.0f32;
    for (k, &end) in splits.iter().enumerate().take(n) {
        let points: Vec<Vec3> = [start, end]
            .iter()
            .flat_map(|&d| far.iter().map(move |&c| eye + (c - eye) * (d / far_depth)))
            .collect();
        let center = points.iter().copied().sum::<Vec3>() / points.len() as f32;
        let radius = points
            .iter()
            .map(|p| p.distance(center))
            .fold(0.0f32, f32::max);
        // Whole sixteenths of a block: the box size does not wobble.
        let radius = (radius * 16.0).ceil() / 16.0;
        let step = 2.0 * radius / res;
        if k == 0 {
            texel = step;
        }
        // Move the center in whole texels of the light's view.
        let mut c = rotation.transform_point3(center);
        c.x = (c.x / step).round() * step;
        c.y = (c.y / step).round() * step;
        let center = rotation.inverse().transform_point3(c);
        let view = look_to(center + light * (radius + SHADOW_CASTER_REACH), -light, up);
        let proj = orthographic(
            -radius,
            radius,
            -radius,
            radius,
            0.0,
            2.0 * radius + SHADOW_CASTER_REACH,
        );
        view_projs.push(proj * view);
        start = end;
    }
    Cascades {
        view_projs,
        splits,
        texel,
    }
}

/// The TAA jitter of frame `index`: a sub-pixel offset in pixels from the
/// Halton (2, 3) sequence, 8 frames long, centered on zero.
#[must_use]
pub fn jitter_pixels(index: u32) -> [f32; 2] {
    let halton = |mut i: u32, base: u32| {
        let (mut f, mut r) = (1.0f32, 0.0f32);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    };
    let i = index % 8 + 1;
    [halton(i, 2) - 0.5, halton(i, 3) - 0.5]
}

/// A pack's `gbuffer_opaque` pass: terrain, entity boxes and the slots it
/// writes.
struct GeometryPass {
    terrain: wgpu::RenderPipeline,
    entities: wgpu::RenderPipeline,
    targets: Vec<usize>,
}

/// The shadow maps and how they are drawn.
struct ShadowMaps {
    decl: ShadowDecl,
    pipeline: wgpu::RenderPipeline,
    layers: Vec<wgpu::TextureView>,
    array: wgpu::TextureView,
    compare: wgpu::Sampler,
}

/// A full-screen pass, built.
struct FullscreenPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// Per read: `Some(slot)` or an engine target (`None`, see `kinds`).
    reads: Vec<Option<usize>>,
    kinds: Vec<ReadKind>,
    /// Slots written (empty: the output view, final pass).
    writes: Vec<usize>,
    /// Uniform of this pass (its own viewport size).
    frame_buf: wgpu::Buffer,
    scale: f32,
}

/// The target textures at the current size.
struct Targets {
    slots: Vec<(wgpu::Texture, wgpu::TextureView)>,
    depth: wgpu::TextureView,
    width: u32,
    height: u32,
}

/// A render graph ready to draw frames.
pub struct GraphRenderer {
    graph: ValidGraph,
    max_displacement: f32,
    targets: Targets,
    geometry: Vec<GeometryPass>,
    /// `gbuffer_translucent` passes: blended, after the deferred passes.
    translucent: Vec<(wgpu::RenderPipeline, Vec<usize>)>,
    /// How many of `fullscreen` are deferred passes (they run before the
    /// translucent ones).
    deferred_count: usize,
    builtin: Option<(wgpu::RenderPipeline, wgpu::RenderPipeline)>,
    /// Entity boxes of the built-in opaque pass.
    builtin_entities: Option<wgpu::RenderPipeline>,
    fullscreen: Vec<FullscreenPass>,
    /// The stage of each of `fullscreen`.
    fullscreen_stages: Vec<Stage>,
    blit: Option<FullscreenPass>,
    sampler: wgpu::Sampler,
    output_format: wgpu::TextureFormat,
    frame_index: u32,
    prev: Option<(Mat4, Vec3)>,
    /// History slots swapped this frame.
    flipped: bool,
    shadow: Option<ShadowMaps>,
    /// With shadows off: whether the maps still have to be cleared to
    /// "no occluder".
    shadows_to_clear: bool,
    /// The last frame's jitter in NDC.
    prev_jitter: [f32; 2],
    /// GPU timestamps per stage, when enabled and supported.
    timer: Option<StageTimer>,
    /// Whether the measured frames stay over the GPU budget, and the
    /// readbacks it has seen.
    budget: (BudgetWatch, u64),
    /// Screen-space ambient occlusion over the built-in opaque pass (T1-63).
    ssao: Option<(SsaoQuality, SsaoView, SsaoPass)>,
}

const BLIT: &str = "
fn pack_fullscreen(uv: vec2<f32>) -> PackTargets {
    var t: PackTargets;
    t.screen = textureSample(colortex0, pack_sampler, uv);
    return t;
}
";

fn scaled(size: u32, scale: f32) -> u32 {
    ((f64::from(size) * f64::from(scale)).ceil() as u32).max(1)
}

impl GraphRenderer {
    /// Validates `pack` and builds its passes for an output of
    /// `output_format` at `width`×`height`. The terrain renderer's culling
    /// margin is set to the pack's `max_displacement`.
    pub fn new(
        device: &wgpu::Device,
        terrain: &mut TerrainRenderer,
        pack: &GraphPack,
        output_format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        limits: &GraphLimits,
    ) -> Result<Self, GraphError> {
        Self::new_with(
            device,
            terrain,
            pack,
            output_format,
            (width, height),
            limits,
            PackSettings::ALL,
        )
    }

    /// [`Self::new`] for the given engine settings (ADR-0021): passes whose
    /// `when` setting is off do not run, no casters are drawn with shadows
    /// off (`shadowtex0` then holds no occluder), and the jitter is zero with
    /// anti-aliasing off. A change of settings needs a new renderer.
    pub fn new_with(
        device: &wgpu::Device,
        terrain: &mut TerrainRenderer,
        pack: &GraphPack,
        output_format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        limits: &GraphLimits,
        settings: PackSettings,
    ) -> Result<Self, GraphError> {
        let graph = pack.manifest.validate_with(limits, settings)?;
        let file = |p: &super::PassDecl| {
            pack.files.get(&p.file).ok_or_else(|| GraphError {
                pass: Some(p.label()),
                message: format!("the pack has no file {}", p.file),
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pack sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mut geometry = Vec::new();
        let mut translucent = Vec::new();
        let mut fullscreen = Vec::new();
        let mut fullscreen_stages = Vec::new();
        let deferred_count = graph
            .passes
            .iter()
            .filter(|p| p.stage == Stage::Deferred)
            .count();
        let mut final_pass = None;
        let mut shadow_pipeline = None;
        for (p, io) in graph.passes.iter().zip(&graph.io) {
            let code = file(p)?;
            let err = |message: String| GraphError {
                pass: Some(p.label()),
                message,
            };
            match p.stage {
                Stage::GbufferOpaque | Stage::GbufferTranslucent => {
                    let blend = p.stage == Stage::GbufferTranslucent;
                    let targets: Vec<(String, wgpu::TextureFormat)> = p
                        .writes
                        .iter()
                        .zip(&io.writes)
                        .map(|(name, &slot)| (name.clone(), graph.slots[slot].format.wgpu()))
                        .collect();
                    let pipeline = terrain
                        .geometry_pipeline(device, code, &targets, blend)
                        .map_err(err)?;
                    if blend {
                        translucent.push((pipeline, io.writes.clone()));
                    } else {
                        let entities = terrain
                            .entity_pipeline(device, Some(code), &targets)
                            .map_err(err)?;
                        geometry.push(GeometryPass {
                            terrain: pipeline,
                            entities,
                            targets: io.writes.clone(),
                        });
                    }
                }
                Stage::Deferred | Stage::Composite | Stage::Final => {
                    let reads: Vec<(&str, ReadKind)> = p
                        .reads
                        .iter()
                        .zip(&io.reads)
                        .map(|(n, slot)| {
                            (
                                n.as_str(),
                                match (slot, n.as_str()) {
                                    (Some(_), _) => ReadKind::Color,
                                    (None, "shadowtex0") => ReadKind::Shadow,
                                    (None, _) => ReadKind::Depth,
                                },
                            )
                        })
                        .collect();
                    let (writes, formats): (Vec<&str>, Vec<wgpu::TextureFormat>) =
                        if p.stage == Stage::Final {
                            (vec!["screen"], vec![output_format])
                        } else {
                            (
                                p.writes.iter().map(String::as_str).collect(),
                                io.writes
                                    .iter()
                                    .map(|&s| graph.slots[s].format.wgpu())
                                    .collect(),
                            )
                        };
                    let source = compose_fullscreen(code, &reads, &writes);
                    validate(&source).map_err(err)?;
                    let scale = io.writes.first().map_or(1.0, |&s| graph.slots[s].scale);
                    let pass = build_fullscreen(
                        device,
                        &source,
                        &reads.iter().map(|r| r.1).collect::<Vec<_>>(),
                        &formats,
                        io.reads.clone(),
                        if p.stage == Stage::Final {
                            Vec::new()
                        } else {
                            io.writes.clone()
                        },
                        scale,
                    );
                    if p.stage == Stage::Final {
                        final_pass = Some(pass);
                    } else {
                        fullscreen.push(pass);
                        fullscreen_stages.push(p.stage);
                    }
                }
                Stage::Shadow => {
                    shadow_pipeline =
                        Some(terrain.shadow_pipeline(device, Some(code)).map_err(err)?);
                }
                other => {
                    return Err(err(format!(
                        "the {} stage is not implemented",
                        other.name()
                    )));
                }
            }
        }
        let shadow = match &graph.shadow {
            None => None,
            Some(decl) => {
                let pipeline = match shadow_pipeline {
                    Some(p) => p,
                    None => {
                        terrain
                            .shadow_pipeline(device, None)
                            .map_err(|message| GraphError {
                                pass: Some("shadow/built-in".into()),
                                message,
                            })?
                    }
                };
                Some(make_shadow_maps(device, decl, pipeline))
            }
        };
        // The built-in opaque pass draws into colortex0's first version.
        let builtin = graph.builtin_color.map(|slot| {
            let format = graph.slots[slot].format.wgpu();
            (
                terrain.builtin_pipeline(device, format),
                terrain.builtin_translucent_pipeline(device, format),
            )
        });
        let builtin_entities = match graph.builtin_color {
            None => None,
            Some(slot) => {
                let format = graph.slots[slot].format.wgpu();
                Some(
                    terrain
                        .entity_pipeline(device, None, &[("colortex0".into(), format)])
                        .map_err(|message| GraphError {
                            pass: Some("gbuffer_opaque/built-in".into()),
                            message,
                        })?,
                )
            }
        };
        // The built-in final pass copies colortex0 to the output.
        let blit = match (final_pass, graph.output) {
            (Some(p), _) => Some(p),
            (None, Some(slot)) => {
                let source =
                    compose_fullscreen(BLIT, &[("colortex0", ReadKind::Color)], &["screen"]);
                validate(&source).map_err(|message| GraphError {
                    pass: None,
                    message,
                })?;
                Some(build_fullscreen(
                    device,
                    &source,
                    &[ReadKind::Color],
                    &[output_format],
                    vec![Some(slot)],
                    Vec::new(),
                    1.0,
                ))
            }
            (None, None) => None,
        };
        terrain.set_cull_margin(pack.manifest.max_displacement);
        let targets = make_targets(device, &graph, width, height);
        Ok(Self {
            max_displacement: pack.manifest.max_displacement,
            graph,
            targets,
            geometry,
            translucent,
            deferred_count,
            builtin,
            builtin_entities,
            fullscreen,
            fullscreen_stages,
            blit,
            sampler,
            output_format,
            frame_index: 0,
            prev: None,
            flipped: false,
            shadow,
            shadows_to_clear: true,
            prev_jitter: [0.0; 2],
            timer: None,
            budget: (BudgetWatch::default(), 0),
            ssao: None,
        })
    }

    /// Turns GPU timestamps per stage on (`true`) when the device was
    /// created with `wgpu::Features::TIMESTAMP_QUERY`; otherwise returns
    /// `false` and nothing is measured. After each frame's submission call
    /// [`Self::after_submit`]; [`Self::stage_times`] gives the last
    /// measured frame.
    pub fn enable_timestamps(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.timer.is_none() {
            self.timer = StageTimer::new(device, queue);
        }
        self.timer.is_some()
    }

    /// Starts reading back this frame's timestamps; call after submitting
    /// the encoder passed to [`Self::render`]. Does nothing without
    /// timestamps.
    pub fn after_submit(&mut self) {
        if let Some(t) = &mut self.timer {
            t.after_submit();
        }
        if let Some((_, _, p)) = &mut self.ssao {
            p.after_submit();
        }
    }

    /// GPU milliseconds of the screen-space ambient occlusion in the last
    /// measured frame (not part of [`Self::stage_times`]).
    pub fn ssao_ms(&mut self) -> Option<f32> {
        self.ssao.as_mut().and_then(|(_, _, p)| p.gpu_ms())
    }

    /// GPU milliseconds per stage of the last measured frame (empty without
    /// timestamps or before the first readback finishes; the device must be
    /// polled for readbacks to finish).
    pub fn stage_times(&mut self) -> &[StageTime] {
        match &mut self.timer {
            Some(t) => t.last(),
            None => &[],
        }
    }

    /// Whether the GPU time of the graph's passes has stayed over
    /// [`super::timing::GPU_BUDGET_MS`] (always `false` without
    /// timestamps).
    #[must_use]
    pub fn over_budget(&self) -> bool {
        self.budget.0.over_budget()
    }

    /// The validated graph (passes, slots, memory).
    #[must_use]
    pub fn graph(&self) -> &ValidGraph {
        &self.graph
    }

    /// The vertex displacement the pack declared (culling margin).
    #[must_use]
    pub fn max_displacement(&self) -> f32 {
        self.max_displacement
    }

    /// Recreates the targets for a new output size (history is lost).
    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if (width, height) != (self.targets.width, self.targets.height) {
            self.targets = make_targets(device, &self.graph, width, height);
            self.prev = None;
        }
    }

    /// The slot a logical slot index refers to this frame (history pairs
    /// alternate).
    fn phys(&self, slot: usize) -> usize {
        if !self.flipped {
            return slot;
        }
        for &[a, b] in self.graph.history.values() {
            if slot == a {
                return b;
            }
            if slot == b {
                return a;
            }
        }
        slot
    }

    /// The scene depth of the last frame (1.0 where nothing was drawn):
    /// the far LOD is drawn behind it after the graph (T1-31).
    #[must_use]
    pub fn depth_view(&self) -> &wgpu::TextureView {
        &self.targets.depth
    }

    /// The size of the targets (the output's).
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.targets.width, self.targets.height)
    }

    /// Screen-space ambient occlusion (T1-63) for the next frames (`None`:
    /// off). It runs where the engine draws the opaque color itself, after
    /// that pass and before the translucent layer and the pack's passes. A
    /// pack with its own `gbuffer_opaque` pass gets none: its targets are
    /// not lit color, and it owns its look.
    pub fn set_ssao(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ssao: Option<(SsaoQuality, SsaoView)>,
    ) {
        let Some((quality, view)) = ssao.filter(|_| !self.graph.custom_gbuffer) else {
            self.ssao = None;
            return;
        };
        if self.ssao.as_ref().is_none_or(|(q, ..)| *q != quality) {
            let format = match (self.graph.builtin_color, &self.builtin) {
                (Some(slot), Some(_)) => self.graph.slots[slot].format.wgpu(),
                _ => self.output_format,
            };
            let mut pass = SsaoPass::new(device, format, quality);
            pass.enable_timing(device, queue);
            self.ssao = Some((quality, view, pass));
        }
        if let Some((_, v, pass)) = &mut self.ssao {
            *v = view;
            pass.set_view(queue, v);
        }
    }

    /// [`Self::render_with_entities`] without entities.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        terrain: &mut TerrainRenderer,
        frame: &FrameParams,
        output: &wgpu::TextureView,
    ) {
        self.render_with_entities(device, queue, encoder, terrain, frame, None, output);
    }

    /// Records one frame into `encoder`, ending in `output`. The terrain
    /// renderer must have been prepared for this frame's camera, and
    /// `entities` (the boxes drawn after the terrain in every opaque pass;
    /// they cast no shadows) too.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_entities(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        terrain: &mut TerrainRenderer,
        frame: &FrameParams,
        entities: Option<&BoxRenderer>,
        output: &wgpu::TextureView,
    ) {
        if let Some(t) = &mut self.timer {
            t.begin_frame();
            if t.measured() != self.budget.1 {
                self.budget.1 = t.measured();
                let total = t.last().iter().map(|s| s.ms).sum();
                self.budget.0.observe(total);
            }
        }
        let cam = &frame.camera;
        let (prev_vp, prev_pos) = self.prev.unwrap_or((cam.view_proj, cam.position));
        let sun = frame.sun.normalize_or_zero();
        // Shadows: fit the cascades and draw them first.
        let mut shadow_mats = [[[0f32; 4]; 4]; 4];
        let (mut splits, mut shadow_info) = ([0f32; 4], [0f32; 4]);
        if let Some(sm) = &self.shadow {
            let c = fit_cascades(cam, sun, &sm.decl);
            // Shadows off (ADR-0021): no caster culling and no drawing; the
            // maps are cleared once to "no occluder".
            let on = self.graph.settings.on(PackSetting::Shadows);
            if on {
                terrain.prepare_shadows(device, queue, &c.view_projs, sun);
            }
            let draw = on || std::mem::take(&mut self.shadows_to_clear);
            for (i, vp) in c.view_projs.iter().enumerate() {
                shadow_mats[i] = vp.to_cols_array_2d();
                if !draw {
                    continue;
                }
                let timed = self.timer.as_mut().and_then(|t| t.pass(Stage::Shadow));
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("shadow cascade"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &sm.layers[i],
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: writes(timed.as_ref()),
                    ..Default::default()
                });
                if on {
                    terrain.render_shadow(&mut pass, &sm.pipeline, i);
                }
            }
            splits = c.splits;
            shadow_info = [
                c.view_projs.len() as f32,
                sm.decl.resolution as f32,
                c.texel,
                0.0,
            ];
        }
        // TAA jitter: the geometry is drawn a sub-pixel off, the pack sees
        // the offset (this frame's and the last one's) in `pack_frame.jitter`.
        let (tw, th) = (self.targets.width.max(1), self.targets.height.max(1));
        let jitter = if self.graph.jitter && self.graph.settings.on(PackSetting::AntiAliasing) {
            let [jx, jy] = jitter_pixels(self.frame_index);
            [2.0 * jx / tw as f32, 2.0 * jy / th as f32]
        } else {
            [0.0; 2]
        };
        if self.graph.jitter {
            terrain.set_jitter(queue, jitter);
        }
        let prev_jitter = self.prev_jitter;
        let mut options = [[0f32; 4]; 8];
        for (i, v) in frame.options.iter().enumerate() {
            options[i / 4][i % 4] = *v;
        }
        let frame_index = self.frame_index;
        let settings = self.graph.settings.bits();
        let uniform = |w: u32, h: u32| PackFrameUniform {
            view_proj: cam.view_proj.to_cols_array_2d(),
            inv_view_proj: cam.view_proj.inverse().to_cols_array_2d(),
            prev_view_proj: prev_vp.to_cols_array_2d(),
            camera: [cam.position.x, cam.position.y, cam.position.z, cam.daylight],
            prev_camera: [prev_pos.x, prev_pos.y, prev_pos.z, 0.0],
            viewport: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
            frame: [frame_index as f32, frame.time, 0.0, 0.0],
            fog: [cam.fog.0, cam.fog.1, 0.0, 0.0],
            sky: [cam.sky[0], cam.sky[1], cam.sky[2], 1.0],
            sun: [sun.x, sun.y, sun.z, 0.0],
            options,
            shadow: shadow_mats,
            shadow_splits: splits,
            shadow_info,
            jitter: [jitter[0], jitter[1], prev_jitter[0], prev_jitter[1]],
            settings: [settings, 0, 0, 0],
        };
        let (w, h) = (self.targets.width, self.targets.height);
        let clear_sky = wgpu::Color {
            r: f64::from(cam.sky[0]),
            g: f64::from(cam.sky[1]),
            b: f64::from(cam.sky[2]),
            a: 1.0,
        };
        // Opaque geometry.
        let depth_attachment = || {
            Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            })
        };

        if self.graph.custom_gbuffer {
            for GeometryPass {
                terrain: pipeline,
                entities: entity_pipeline,
                targets,
            } in &self.geometry
            {
                let timed = self
                    .timer
                    .as_mut()
                    .and_then(|t| t.pass(Stage::GbufferOpaque));
                let attachments: Vec<_> = targets
                    .iter()
                    .map(|&s| {
                        color(
                            &self.targets.slots[self.phys(s)].1,
                            wgpu::Color::TRANSPARENT,
                        )
                    })
                    .collect();
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("pack gbuffer_opaque"),
                    color_attachments: &attachments,
                    depth_stencil_attachment: depth_attachment(),
                    timestamp_writes: writes(timed.as_ref()),
                    ..Default::default()
                });
                terrain.render_with(&mut pass, pipeline);
                if let Some(boxes) = entities {
                    terrain.render_entities(&mut pass, entity_pipeline, boxes);
                }
                // A pack without `gbuffer_translucent` draws the translucent
                // layer through its opaque pipeline, as before the split
                // (T1-41).
                if !self.graph.custom_translucent {
                    terrain.render_translucent_with(&mut pass, pipeline);
                }
            }
        } else {
            let view = match (self.graph.builtin_color, &self.builtin) {
                (Some(slot), Some(_)) => &self.targets.slots[self.phys(slot)].1,
                _ => output,
            };
            let timed = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(Stage::GbufferOpaque));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("built-in opaque"),
                color_attachments: &[color(view, clear_sky)],
                depth_stencil_attachment: depth_attachment(),
                timestamp_writes: writes(timed.as_ref()),
                ..Default::default()
            });
            match &self.builtin {
                Some((p, _)) => terrain.render_with(&mut pass, p),
                None => terrain.render(&mut pass),
            }
            if let (Some(p), Some(boxes)) = (&self.builtin_entities, entities) {
                terrain.render_entities(&mut pass, p, boxes);
            }
            let own_translucent = self.graph.custom_translucent;
            let translucent = |pass: &mut wgpu::RenderPass<'_>| {
                if own_translucent {
                    return;
                }
                match &self.builtin {
                    Some((_, t)) => terrain.render_translucent_with(pass, t),
                    None => terrain.render_translucent(pass),
                }
            };
            match &mut self.ssao {
                None => translucent(&mut pass),
                // Occlusion reads the opaque depth, so the pass ends here
                // and the translucent layer goes on top of the result.
                Some((_, _, ssao)) => {
                    drop(pass);
                    ssao.render(device, encoder, &self.targets.depth, view);
                    if !own_translucent {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("built-in translucent"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: Some(
                                wgpu::RenderPassDepthStencilAttachment {
                                    view: &self.targets.depth,
                                    depth_ops: Some(wgpu::Operations {
                                        load: wgpu::LoadOp::Load,
                                        store: wgpu::StoreOp::Store,
                                    }),
                                    stencil_ops: None,
                                },
                            ),
                            ..Default::default()
                        });
                        translucent(&mut pass);
                    }
                }
            }
        }
        // Full-screen passes, then the final one; the translucent passes
        // come after the deferred ones.
        let mut translucent_done = false;
        let count = self.fullscreen.len() + usize::from(self.blit.is_some());
        for k in 0..count {
            if k == self.deferred_count {
                self.draw_translucent(encoder, terrain);
                translucent_done = true;
            }
            let is_final = k == self.fullscreen.len();
            let Some(p) = self.fullscreen.get(k).or(self.blit.as_ref()) else {
                break;
            };
            let stage = match self.fullscreen_stages.get(k) {
                Some(&s) => s,
                None => Stage::Final,
            };
            let timed = self.timer.as_mut().and_then(|t| t.pass(stage));
            let (pw, ph) = (scaled(w, p.scale), scaled(h, p.scale));
            let (pw, ph) = if is_final { (w, h) } else { (pw, ph) };
            queue.write_buffer(&p.frame_buf, 0, bytemuck::bytes_of(&uniform(pw, ph)));
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: p.frame_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ];
            for (i, (r, kind)) in p.reads.iter().zip(&p.kinds).enumerate() {
                let view = match (r, kind, &self.shadow) {
                    (Some(s), _, _) => &self.targets.slots[self.phys(*s)].1,
                    (None, ReadKind::Shadow, Some(sm)) => &sm.array,
                    (None, _, _) => &self.targets.depth,
                };
                entries.push(wgpu::BindGroupEntry {
                    binding: i as u32 + 2,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            if let (true, Some(sm)) = (p.kinds.contains(&ReadKind::Shadow), &self.shadow) {
                entries.push(wgpu::BindGroupEntry {
                    binding: shadow_sampler_binding(p.kinds.len()),
                    resource: wgpu::BindingResource::Sampler(&sm.compare),
                });
            }
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pack pass"),
                layout: &p.layout,
                entries: &entries,
            });
            let attachments: Vec<_> = if p.writes.is_empty() {
                vec![color(output, wgpu::Color::BLACK)]
            } else {
                p.writes
                    .iter()
                    .map(|&s| {
                        color(
                            &self.targets.slots[self.phys(s)].1,
                            wgpu::Color::TRANSPARENT,
                        )
                    })
                    .collect()
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pack full-screen"),
                color_attachments: &attachments,
                timestamp_writes: writes(timed.as_ref()),
                ..Default::default()
            });
            pass.set_pipeline(&p.pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        if !translucent_done {
            self.draw_translucent(encoder, terrain);
        }
        if let Some(t) = &mut self.timer {
            t.end_frame(encoder);
        }
        self.prev = Some((cam.view_proj, cam.position));
        self.prev_jitter = jitter;
        self.frame_index = self.frame_index.wrapping_add(1);
        if !self.graph.history.is_empty() {
            self.flipped = !self.flipped;
        }
    }

    /// Records the `gbuffer_translucent` passes: the translucent layer
    /// blended onto their targets (loaded, not cleared), depth-tested
    /// against the opaque depth without writing it, so `depth1` equals
    /// `depth0` in this engine version.
    fn draw_translucent(&mut self, encoder: &mut wgpu::CommandEncoder, terrain: &TerrainRenderer) {
        for (pipeline, targets) in &self.translucent {
            let timed = self
                .timer
                .as_mut()
                .and_then(|t| t.pass(Stage::GbufferTranslucent));
            let attachments: Vec<_> = targets
                .iter()
                .map(|&s| {
                    Some(wgpu::RenderPassColorAttachment {
                        view: &self.targets.slots[self.phys(s)].1,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })
                })
                .collect();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pack gbuffer_translucent"),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: writes(timed.as_ref()),
                ..Default::default()
            });
            terrain.render_translucent_with(&mut pass, pipeline);
        }
    }

    /// The output format the final pass writes.
    #[must_use]
    pub fn output_format(&self) -> wgpu::TextureFormat {
        self.output_format
    }
}

fn color(
    view: &wgpu::TextureView,
    clear: wgpu::Color,
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(clear),
            store: wgpu::StoreOp::Store,
        },
    })
}

fn make_targets(device: &wgpu::Device, graph: &ValidGraph, width: u32, height: u32) -> Targets {
    let slots = graph
        .slots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let t = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(&format!("pack target slot {i}")),
                size: wgpu::Extent3d {
                    width: scaled(width, s.scale),
                    height: scaled(height, s.scale),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: s.format.wgpu(),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            (t, v)
        })
        .collect();
    let depth = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("graph depth0"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    Targets {
        slots,
        depth,
        width,
        height,
    }
}

fn build_fullscreen(
    device: &wgpu::Device,
    source: &str,
    kinds: &[ReadKind],
    formats: &[wgpu::TextureFormat],
    reads: Vec<Option<usize>>,
    writes: Vec<usize>,
    scale: f32,
) -> FullscreenPass {
    let mut entries = vec![
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ];
    for (i, k) in kinds.iter().enumerate() {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: i as u32 + 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: match k {
                    ReadKind::Color => wgpu::TextureSampleType::Float { filterable: true },
                    ReadKind::Depth | ReadKind::Shadow => wgpu::TextureSampleType::Depth,
                },
                view_dimension: if *k == ReadKind::Shadow {
                    wgpu::TextureViewDimension::D2Array
                } else {
                    wgpu::TextureViewDimension::D2
                },
                multisampled: false,
            },
            count: None,
        });
    }
    if kinds.contains(&ReadKind::Shadow) {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: shadow_sampler_binding(kinds.len()),
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            count: None,
        });
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("pack pass"),
        entries: &entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pack pass"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pack pass"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let targets: Vec<Option<wgpu::ColorTargetState>> = formats
        .iter()
        .map(|&format| {
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        })
        .collect();
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pack pass"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_full"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_full"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    });
    let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pack frame"),
        size: std::mem::size_of::<PackFrameUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    FullscreenPass {
        pipeline,
        layout,
        reads,
        kinds: kinds.to_vec(),
        writes,
        frame_buf,
        scale,
    }
}

fn make_shadow_maps(
    device: &wgpu::Device,
    decl: &ShadowDecl,
    pipeline: wgpu::RenderPipeline,
) -> ShadowMaps {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shadowtex0"),
        size: wgpu::Extent3d {
            width: decl.resolution,
            height: decl.resolution,
            depth_or_array_layers: decl.cascades,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SHADOW_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let layers = (0..decl.cascades)
        .map(|i| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some("shadow cascade"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i,
                array_layer_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    let array = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("shadowtex0 array"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let compare = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("pack shadow sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    });
    ShadowMaps {
        decl: decl.clone(),
        pipeline,
        layers,
        array,
        compare,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(eye: Vec3, dir: Vec3) -> CameraParams {
        let proj = crate::terrain::camera::perspective(70f32.to_radians(), 16.0 / 9.0, 0.1, 288.0);
        CameraParams {
            relative: None,
            view_proj: proj * look_to(eye, dir, Vec3::Y),
            position: eye,
            daylight: 1.0,
            fog: (200.0, 256.0),
            sky: [0.5, 0.7, 0.9],
        }
    }

    #[test]
    fn cascades_cover_their_slices_and_move_in_whole_texels() {
        let decl = ShadowDecl {
            resolution: 2048,
            cascades: 3,
            color: false,
            distance: 128.0,
        };
        let sun = Vec3::new(0.45, 0.8, 0.35);
        let eye = Vec3::new(100.0, 80.0, -40.0);
        let dir = Vec3::new(1.0, -0.2, 0.3).normalize();
        let c = fit_cascades(&camera(eye, dir), sun, &decl);
        assert_eq!(c.view_projs.len(), 3);
        assert!(c.splits[0] < c.splits[1] && c.splits[1] < c.splits[2]);
        assert!((c.splits[2] - 128.0).abs() < 1e-3);
        // Points in view, nearer than a cascade's end, land inside that
        // cascade's map (and inside its depth range).
        for (k, vp) in c.view_projs.iter().enumerate() {
            for d in [1.0, c.splits[k] * 0.5, c.splits[k] * 0.99] {
                let p = vp.project_point3(eye + dir * d);
                assert!(
                    p.x.abs() <= 1.0 && p.y.abs() <= 1.0,
                    "cascade {k} at {d}: {p}"
                );
                assert!((0.0..=1.0).contains(&p.z), "depth {p}");
            }
            // Casters up to 150 blocks above the slice towards the sun too.
            let caster =
                vp.project_point3(eye + dir * (c.splits[k] * 0.5) + sun.normalize() * 150.0);
            assert!((0.0..=1.0).contains(&caster.z), "caster depth {caster}");
        }
        assert!(
            c.texel > 0.0 && c.texel < 0.1,
            "first cascade texel {}",
            c.texel
        );
        // A small camera move keeps the projection of a fixed world point
        // on the same sub-texel position (no shimmer): the box moves in
        // whole texels.
        let moved = fit_cascades(&camera(eye + Vec3::new(0.013, 0.0, 0.007), dir), sun, &decl);
        let probe = eye + dir * 5.0;
        let a = c.view_projs[0].project_point3(probe);
        let b = moved.view_projs[0].project_point3(probe);
        let texels = |v: f32| v * 0.5 * decl.resolution as f32;
        let frac = |v: f32| v - v.round();
        assert!((frac(texels(a.x) - texels(b.x))).abs() < 1e-2, "{a} vs {b}");
        assert!((frac(texels(a.y) - texels(b.y))).abs() < 1e-2, "{a} vs {b}");
    }

    #[test]
    fn jitter_is_sub_pixel_centered_and_repeats_every_8_frames() {
        let mut sum = [0.0f32; 2];
        for i in 0..8 {
            let [x, y] = jitter_pixels(i);
            assert!(x.abs() < 0.5 && y.abs() < 0.5);
            sum[0] += x;
            sum[1] += y;
            assert_eq!(jitter_pixels(i), jitter_pixels(i + 8));
        }
        assert!(sum[0].abs() < 0.5 && sum[1].abs() < 0.5, "{sum:?}");
        assert_ne!(jitter_pixels(0), jitter_pixels(1));
    }
}
