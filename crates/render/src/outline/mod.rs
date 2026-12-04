//! The outline of the targeted block (T1-38): the 12 edges of its box as
//! lines, drawn after the terrain into the same pass and depth buffer.
//! Only a uniform, no vertex buffers, so it works on render paths B, Bi and
//! C alike.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

use crate::terrain::renderer::DEPTH_FORMAT;

/// How far the outline sits outside the block, in blocks, so the lines are
/// not hidden by the block's own faces in the depth test.
pub const INFLATE: f32 = 0.002;

/// The outline color: dark and mostly opaque.
pub const COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.6];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct OutlineBlock {
    view_proj: [[f32; 4]; 4],
    min: [f32; 4],
    max: [f32; 4],
    color: [f32; 4],
}

/// The box an outline is drawn around: `min` to `max` in world blocks
/// (relative to the same origin as the camera's `view_proj`).
#[must_use]
pub fn outline_box(block_min: Vec3, size: Vec3) -> (Vec3, Vec3) {
    (
        block_min - Vec3::splat(INFLATE),
        block_min + size + Vec3::splat(INFLATE),
    )
}

/// The outline renderer.
pub struct OutlineRenderer {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    visible: bool,
}

impl OutlineRenderer {
    /// Creates the pipeline for `color_format` and the terrain's depth format.
    #[must_use]
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("block outline"),
            source: wgpu::ShaderSource::Wgsl(include_str!("outline.wgsl").into()),
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block outline"),
            size: std::mem::size_of::<OutlineBlock>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("block outline"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("block outline"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("block outline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("block outline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            uniform,
            bind_group,
            visible: false,
        }
    }

    /// Uploads this frame's camera and box; `None` hides the outline.
    pub fn prepare(&mut self, queue: &wgpu::Queue, view_proj: Mat4, outline: Option<(Vec3, Vec3)>) {
        self.visible = outline.is_some();
        let Some((min, max)) = outline else {
            return;
        };
        let block = OutlineBlock {
            view_proj: view_proj.to_cols_array_2d(),
            min: min.extend(1.0).to_array(),
            max: max.extend(1.0).to_array(),
            color: COLOR,
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&block));
    }

    /// Draws the outline into a pass that uses the terrain's depth buffer.
    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if !self.visible {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..24, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_validates() {
        let module = naga::front::wgsl::parse_str(include_str!("outline.wgsl")).expect("parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("valid");
    }

    #[test]
    fn the_box_encloses_the_block() {
        let (min, max) = outline_box(Vec3::new(1.0, 2.0, 3.0), Vec3::ONE);
        assert!(min.cmplt(Vec3::new(1.0, 2.0, 3.0)).all());
        assert!(max.cmpgt(Vec3::new(2.0, 3.0, 4.0)).all());
        assert!((max - min - Vec3::ONE).max_element() <= 2.0 * INFLATE + 1e-6);
    }
}
