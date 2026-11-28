//! Remote-player avatar pipeline — draws one box-built humanoid per
//! other player in the LAN session.
//!
//! The deferred world pass only renders static chunks; entities are
//! forward-drawn in the overlay pass against the G-buffer depth, exactly
//! like particles. A shared unit cube is instanced once per body part
//! (torso / head / two arms / two legs / nose), with per-instance
//! offset, scale, and flat color. The nose box is what makes the avatar's
//! facing direction legible without animating limbs.
//!
//! Instances are rebuilt every frame in [`PlayerMesh::rebuild`] — with at
//! most `MAX_PLAYERS - 1` players the upload is a few KiB.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::client::game::net::RemotePlayerView;
use crate::client::render::uniforms::{FrameUniforms, UniformBuffer};

const SHADER_SRC: &str = include_str!("../../../shaders/player.wgsl");

/// Vertices in a unit cube (12 triangles, flat normals).
const CUBE_VERTICES: u32 = 36;

/// One vertex of the shared unit cube.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct CubeVertex {
    position: [f32; 3],
    normal: [f32; 3],
}

/// One body-part instance.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct PlayerInstance {
    offset: [f32; 3],
    scale: [f32; 3],
    color: [f32; 3],
}

/// Per-frame instance buffer for every remote body part.
#[derive(Default)]
pub struct PlayerMesh {
    buffer: Option<wgpu::Buffer>,
    instance_count: u32,
}

impl PlayerMesh {
    /// Replace the instance buffer with one box per body part of each
    /// player. Empty input drops the buffer so the draw is skipped.
    pub fn rebuild(&mut self, device: &wgpu::Device, players: &[RemotePlayerView]) {
        if players.is_empty() {
            self.buffer = None;
            self.instance_count = 0;
            return;
        }
        let mut instances = Vec::with_capacity(players.len() * 7);
        for player in players {
            let base = [
                player.pos[0] as f32,
                player.pos[1] as f32,
                player.pos[2] as f32,
            ];
            let shirt = player_color(player.id);
            let pants = [shirt[0] * 0.42, shirt[1] * 0.42, shirt[2] * 0.48];
            let skin = [0.87, 0.72, 0.56];
            let forward = [-player.heading.sin() as f32, -player.heading.cos() as f32];

            // legs
            for side in [-1.0f32, 1.0] {
                instances.push(PlayerInstance {
                    offset: [base[0] + side * 0.16, base[1] + 0.34, base[2]],
                    scale: [0.26, 0.68, 0.30],
                    color: pants,
                });
            }
            // torso
            instances.push(PlayerInstance {
                offset: [base[0], base[1] + 1.06, base[2]],
                scale: [0.62, 1.06, 0.36],
                color: shirt,
            });
            // arms
            for side in [-1.0f32, 1.0] {
                instances.push(PlayerInstance {
                    offset: [base[0] + side * 0.42, base[1] + 1.02, base[2]],
                    scale: [0.18, 0.92, 0.24],
                    color: shirt,
                });
            }
            // head
            instances.push(PlayerInstance {
                offset: [base[0], base[1] + 1.80, base[2]],
                scale: [0.56, 0.56, 0.56],
                color: skin,
            });
            // nose / facing marker
            instances.push(PlayerInstance {
                offset: [
                    base[0] + forward[0] * 0.31,
                    base[1] + 1.76,
                    base[2] + forward[1] * 0.31,
                ],
                scale: [0.16, 0.14, 0.18],
                color: [0.72, 0.52, 0.42],
            });
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("player_mesh instances"),
            contents: bytemuck::cast_slice(&instances),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.buffer = Some(buffer);
        self.instance_count = instances.len() as u32;
    }
}

/// Stable, readable shirt color from a peer id. Golden-ratio hue spacing
/// keeps adjacent ids far apart on the wheel.
fn player_color(id: u64) -> [f32; 3] {
    let hue = ((id as f64) * 0.618_033_988_749_895 % 1.0) as f32;
    hsv_to_rgb(hue, 0.55, 0.82)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h6 = (h.rem_euclid(1.0)) * 6.0;
    let i = h6.floor() as i32;
    let f = h6 - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i.rem_euclid(6) {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Render pipeline for [`PlayerMesh`].
pub struct PlayerPipeline {
    pipeline: wgpu::RenderPipeline,
    frame_bg: wgpu::BindGroup,
    cube: wgpu::Buffer,
}

impl PlayerPipeline {
    pub fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        frame_uniforms: &UniformBuffer<FrameUniforms>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("player_pipeline shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SRC.into()),
        });

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("player_pipeline frame_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("player_pipeline frame_bg"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniforms.binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("player_pipeline layout"),
            bind_group_layouts: &[Some(&frame_bgl)],
            immediate_size: 0,
        });

        let cube_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<CubeVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 1,
                },
            ],
        };
        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<PlayerInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 2,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 3,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 24,
                    shader_location: 4,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("player_pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[cube_layout, instance_layout],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            // Solid bodies: write depth so later overlays (particles,
            // selection) are correctly hidden behind them. Reversed-Z
            // `Greater`, matching the rest of the renderer.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let cube = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("player_pipeline unit cube"),
            contents: bytemuck::cast_slice(&unit_cube_vertices()),
            usage: wgpu::BufferUsages::VERTEX,
        });

        Self {
            pipeline,
            frame_bg,
            cube,
        }
    }

    /// Bind state and draw every instance. No-op on an empty mesh.
    pub fn render<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, mesh: &'a PlayerMesh) {
        let Some(instances) = mesh.buffer.as_ref() else {
            return;
        };
        if mesh.instance_count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.frame_bg, &[]);
        pass.set_vertex_buffer(0, self.cube.slice(..));
        pass.set_vertex_buffer(1, instances.slice(..));
        pass.draw(0..CUBE_VERTICES, 0..mesh.instance_count);
    }
}

/// 36 verts = 6 faces × 2 triangles × 3 verts, each corner at ±0.5.
fn unit_cube_vertices() -> Vec<CubeVertex> {
    // (normal, four corners in CCW order when viewed from outside)
    const FACES: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [
                [-0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
            ],
        ),
        (
            [0.0, 0.0, -1.0],
            [
                [0.5, -0.5, -0.5],
                [-0.5, -0.5, -0.5],
                [-0.5, 0.5, -0.5],
                [0.5, 0.5, -0.5],
            ],
        ),
        (
            [1.0, 0.0, 0.0],
            [
                [0.5, -0.5, 0.5],
                [0.5, -0.5, -0.5],
                [0.5, 0.5, -0.5],
                [0.5, 0.5, 0.5],
            ],
        ),
        (
            [-1.0, 0.0, 0.0],
            [
                [-0.5, -0.5, -0.5],
                [-0.5, -0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, 0.5, -0.5],
            ],
        ),
        (
            [0.0, 1.0, 0.0],
            [
                [-0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, -0.5],
                [-0.5, 0.5, -0.5],
            ],
        ),
        (
            [0.0, -1.0, 0.0],
            [
                [-0.5, -0.5, -0.5],
                [0.5, -0.5, -0.5],
                [0.5, -0.5, 0.5],
                [-0.5, -0.5, 0.5],
            ],
        ),
    ];
    let mut out = Vec::with_capacity(CUBE_VERTICES as usize);
    for (normal, corners) in FACES {
        for index in [0usize, 1, 2, 0, 2, 3] {
            out.push(CubeVertex {
                position: corners[index],
                normal,
            });
        }
    }
    debug_assert_eq!(out.len(), CUBE_VERTICES as usize);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_cube_has_expected_vertex_count() {
        assert_eq!(unit_cube_vertices().len(), CUBE_VERTICES as usize);
    }

    #[test]
    fn player_colors_are_distinct_and_in_range() {
        let a = player_color(2);
        let b = player_color(3);
        assert!((a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs() > 0.05);
        for c in a {
            assert!((0.0..=1.0).contains(&c));
        }
    }

    #[test]
    fn instance_size_matches_layout_stride() {
        assert_eq!(std::mem::size_of::<PlayerInstance>(), 36);
        assert_eq!(std::mem::size_of::<CubeVertex>(), 24);
    }
}
