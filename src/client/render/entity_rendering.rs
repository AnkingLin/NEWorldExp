//! Entity rendering — instanced cuboid models for non-player entities.
//!
//! Remote players already have a hand-built box avatar in
//! [`super::player_rendering`]; this module is the generic version used by
//! the simulation's animals. A species declares a small list of cuboid
//! [`Part`]s in entity-local space (feet at origin, `-Z` forward, matching
//! the player/camera heading convention), and the renderer instantiates the
//! shared unit cube once per part per visible entity.
//!
//! ## Animation
//!
//! All model-space transforms are pre-composed on the CPU per frame: each
//! instance carries a world-space centre plus a 3×3 basis
//! (`entity yaw × limb swing`). That keeps the shader trivial and lets the
//! leg/head/tail animation be unit-tested without a GPU. With a dozen
//! animals at ~12 boxes each the per-frame rebuild is a few hundred
//! instances — the same order as the remote-player mesh.
//!
//! ## Integration
//!
//! Entities are opaque, depth-writing forward overlays. `Game` culls them
//! against the camera frustum, calls [`EntityMesh::rebuild`], and draws the
//! mesh in the same overlay pass as particles, player avatars, and the
//! selection wireframe — after the deferred composition pass, against the
//! G-buffer depth. They do not cast into the shadow map yet; see
//! `docs/entities.md` for the known limitations.

use bytemuck::{Pod, Zeroable};
use cgmath::{Matrix3, Rad, SquareMatrix, Vector3};
use wgpu::util::DeviceExt;

use crate::client::render::uniforms::{FrameUniforms, UniformBuffer};
use crate::core::game::entity::{EntityKind, EntityView};

const SHADER_SRC: &str = include_str!("../../../shaders/entity.wgsl");

/// Vertices in the shared unit cube (12 triangles, flat normals).
const CUBE_VERTICES: u32 = 36;

/// One vertex of the shared unit cube.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct CubeVertex {
    position: [f32; 3],
    normal: [f32; 3],
}

/// One cuboid instance. `basis` is column-major:
/// `[0..3]` = image of local +X, `[3..6]` = +Y, `[6..9]` = +Z.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct EntityInstance {
    offset: [f32; 3],
    size: [f32; 3],
    color: [f32; 3],
    basis: [f32; 9],
}

/// Which anatomical part a cuboid belongs to, for animation. The phase is
/// stored per leg so diagonal pairs swing together.
#[derive(Clone, Copy, Debug)]
enum PartAnim {
    /// Rigid; only the entity yaw is applied.
    Static,
    /// Swings about local X at the part's pivot. `phase` offsets the gait.
    Leg { phase: f32 },
    /// Gentle walking nod plus a slow idle sway.
    Head,
    /// Slow side-to-side wag about local Y.
    Tail,
}

/// One cuboid of an entity model, in entity-local space.
#[derive(Clone, Copy, Debug)]
struct Part {
    /// Cuboid centre relative to the feet origin (blocks).
    center: [f32; 3],
    /// Cuboid edge lengths (blocks).
    size: [f32; 3],
    /// Flat palette colour (linear-ish, same convention as player avatars).
    color: [f32; 3],
    /// Joint the animation rotates around. Ignored by [`PartAnim::Static`].
    pivot: [f32; 3],
    anim: PartAnim,
}

// ----------------------------------------------------------------------
//   Pig palette + model
// ----------------------------------------------------------------------

const PIG_BODY: [f32; 3] = [0.82, 0.40, 0.44];
const PIG_HEAD: [f32; 3] = [0.86, 0.44, 0.48];
const PIG_SNOUT: [f32; 3] = [0.64, 0.26, 0.30];
const PIG_EYE: [f32; 3] = [0.04, 0.03, 0.03];
const PIG_EAR: [f32; 3] = [0.72, 0.32, 0.36];
const PIG_LEG: [f32; 3] = [0.68, 0.29, 0.33];
const PIG_TAIL: [f32; 3] = [0.74, 0.34, 0.38];

/// Pig model: one body, head, snout, two eyes, two ears, four legs, tail.
///
/// Proportions are tuned to sit on the `EntityKind::Pig` collision box
/// (`0.8 × 0.9 × 0.8`). The body is 1.0 long and the snout/tail
/// intentionally overhang the collision box (Minecraft-style); frustum
/// culling therefore uses [`visual_half_extents`], not the physics AABB. The
/// model is 0.62 wide and ~0.92 tall at the ear tips, and forward is `-Z`
/// at yaw 0, so the head sits at negative z.
const PIG_PARTS: [Part; 12] = [
    // body
    Part {
        center: [0.0, 0.55, 0.0],
        size: [0.62, 0.50, 1.00],
        color: PIG_BODY,
        pivot: [0.0, 0.0, 0.0],
        anim: PartAnim::Static,
    },
    // head
    Part {
        center: [0.0, 0.62, -0.66],
        size: [0.52, 0.46, 0.44],
        color: PIG_HEAD,
        pivot: [0.0, 0.52, -0.44],
        anim: PartAnim::Head,
    },
    // snout
    Part {
        center: [0.0, 0.55, -0.94],
        size: [0.26, 0.18, 0.10],
        color: PIG_SNOUT,
        pivot: [0.0, 0.55, -0.88],
        anim: PartAnim::Static,
    },
    // left eye
    Part {
        center: [0.17, 0.72, -0.86],
        size: [0.075, 0.07, 0.04],
        color: PIG_EYE,
        pivot: [0.0, 0.0, 0.0],
        anim: PartAnim::Static,
    },
    // right eye
    Part {
        center: [-0.17, 0.72, -0.86],
        size: [0.075, 0.07, 0.04],
        color: PIG_EYE,
        pivot: [0.0, 0.0, 0.0],
        anim: PartAnim::Static,
    },
    // left ear
    Part {
        center: [0.20, 0.86, -0.58],
        size: [0.12, 0.12, 0.08],
        color: PIG_EAR,
        pivot: [0.0, 0.0, 0.0],
        anim: PartAnim::Static,
    },
    // right ear
    Part {
        center: [-0.20, 0.86, -0.58],
        size: [0.12, 0.12, 0.08],
        color: PIG_EAR,
        pivot: [0.0, 0.0, 0.0],
        anim: PartAnim::Static,
    },
    // front-left leg
    Part {
        center: [0.20, 0.16, -0.34],
        size: [0.15, 0.32, 0.15],
        color: PIG_LEG,
        pivot: [0.20, 0.32, -0.34],
        anim: PartAnim::Leg { phase: 0.0 },
    },
    // front-right leg
    Part {
        center: [-0.20, 0.16, -0.34],
        size: [0.15, 0.32, 0.15],
        color: PIG_LEG,
        pivot: [-0.20, 0.32, -0.34],
        anim: PartAnim::Leg {
            phase: std::f32::consts::PI,
        },
    },
    // back-left leg
    Part {
        center: [0.20, 0.16, 0.34],
        size: [0.15, 0.32, 0.15],
        color: PIG_LEG,
        pivot: [0.20, 0.32, 0.34],
        anim: PartAnim::Leg {
            phase: std::f32::consts::PI,
        },
    },
    // back-right leg
    Part {
        center: [-0.20, 0.16, 0.34],
        size: [0.15, 0.32, 0.15],
        color: PIG_LEG,
        pivot: [-0.20, 0.32, 0.34],
        anim: PartAnim::Leg { phase: 0.0 },
    },
    // tail
    Part {
        center: [0.0, 0.68, 0.53],
        size: [0.07, 0.07, 0.16],
        color: PIG_TAIL,
        pivot: [0.0, 0.68, 0.44],
        anim: PartAnim::Tail,
    },
];

/// Model for one species. The match is exhaustive on purpose: adding an
/// `EntityKind` without a model is a compile error, not an invisible mob.
fn model_parts(kind: EntityKind) -> &'static [Part] {
    match kind {
        EntityKind::Pig => &PIG_PARTS,
    }
}

/// Conservative world-space half-extents `(horizontal, height)` for
/// camera-frustum culling.
///
/// This is deliberately larger than `EntityKind::half_width()`: the visual
/// model's snout and tail overhang the physics box, and culling with the
/// small box would pop the head/rump out at the screen edge. Horizontal is
/// measured on both x and z, so one number covers the long axis.
pub fn visual_half_extents(kind: EntityKind) -> (f32, f32) {
    match kind {
        // Snout reaches z = -0.99; 1.05 leaves a margin for leg swing.
        EntityKind::Pig => (1.05, 0.95),
    }
}

// ----------------------------------------------------------------------
//   Per-frame instance build
// ----------------------------------------------------------------------

/// Build the flat instance list for a set of visible entities. Public to
/// the crate for tests (the GPU upload path calls it via [`EntityMesh`]).
fn build_instances(views: &[EntityView]) -> Vec<EntityInstance> {
    let mut instances = Vec::new();
    for view in views {
        let parts = model_parts(view.kind);
        instances.reserve(parts.len());
        let yaw = Matrix3::from_angle_y(Rad(view.yaw as f32));
        for part in parts {
            let limb = part_rotation(part.anim, view);
            // Model-space centre after rotating around the part's joint.
            let center = Vector3::from(part.pivot)
                + limb * (Vector3::from(part.center) - Vector3::from(part.pivot));
            // Whole-model yaw, then translate to the entity's feet position.
            let world = Vector3::new(
                view.coord.x as f32,
                view.coord.y as f32,
                view.coord.z as f32,
            ) + yaw * center;
            let basis = yaw * limb;
            instances.push(EntityInstance {
                offset: [world.x, world.y, world.z],
                size: part.size,
                color: part.color,
                // Matrix3 stores columns; flatten them in shader order.
                basis: [
                    basis.x.x, basis.x.y, basis.x.z, basis.y.x, basis.y.y, basis.y.z, basis.z.x,
                    basis.z.y, basis.z.z,
                ],
            });
        }
    }
    instances
}

/// Limb rotation for one part, in entity-local space.
fn part_rotation(anim: PartAnim, view: &EntityView) -> Matrix3<f32> {
    let gait = view.walk_amount.clamp(0.0, 1.0);
    match anim {
        PartAnim::Static => Matrix3::identity(),
        PartAnim::Leg { phase } => {
            // ±0.65 rad at full stride; the `walk_amount` weight eases the
            // legs to rest when the pig stops instead of snapping.
            let swing = (view.walk_phase + phase).sin() * 0.65 * gait;
            Matrix3::from_angle_x(Rad(swing))
        }
        PartAnim::Head => {
            // A small double-frequency nod while walking plus a very slow
            // idle sway so a grazing pig never looks frozen.
            let nod = (view.walk_phase * 2.0).sin() * 0.05 * gait + (view.age * 1.7).sin() * 0.02;
            Matrix3::from_angle_x(Rad(nod))
        }
        PartAnim::Tail => {
            let wag = (view.age * 3.5 + view.walk_phase).sin() * 0.35;
            Matrix3::from_angle_y(Rad(wag))
        }
    }
}

// ----------------------------------------------------------------------
//   GPU resources
// ----------------------------------------------------------------------

/// Per-frame cuboid instance buffer for every visible entity.
#[derive(Default)]
pub struct EntityMesh {
    buffer: Option<wgpu::Buffer>,
    instance_count: u32,
}

impl EntityMesh {
    /// Replace the instance buffer with the cuboid list for `views`. Empty
    /// input drops the buffer so the draw is skipped.
    pub fn rebuild(&mut self, device: &wgpu::Device, views: &[EntityView]) {
        let instances = build_instances(views);
        if instances.is_empty() {
            self.buffer = None;
            self.instance_count = 0;
            return;
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("entity_mesh instances"),
            contents: bytemuck::cast_slice(&instances),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.instance_count = instances.len() as u32;
        self.buffer = Some(buffer);
    }

    /// Number of cuboid instances in the last rebuild (0 when idle).
    pub fn instance_count(&self) -> u32 {
        self.instance_count
    }

    /// True when the last rebuild produced no instances.
    pub fn is_empty(&self) -> bool {
        self.instance_count == 0
    }
}

/// Render pipeline for [`EntityMesh`].
pub struct EntityPipeline {
    pipeline: wgpu::RenderPipeline,
    frame_bg: wgpu::BindGroup,
    cube: wgpu::Buffer,
}

impl EntityPipeline {
    pub fn new(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        frame_uniforms: &UniformBuffer<FrameUniforms>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("entity_pipeline shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SRC.into()),
        });

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("entity_pipeline frame_bgl"),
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
            label: Some("entity_pipeline frame_bg"),
            layout: &frame_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniforms.binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("entity_pipeline layout"),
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
            array_stride: std::mem::size_of::<EntityInstance>() as wgpu::BufferAddress,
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
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 36,
                    shader_location: 5,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 48,
                    shader_location: 6,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 60,
                    shader_location: 7,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("entity_pipeline"),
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
                // Boxes are closed and single-sided-ish; no culling keeps
                // the hand-built model visible from odd angles (inside an
                // entity, underwater, etc.) at negligible cost.
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            // Solid bodies: write depth so particles/selection drawn later
            // are hidden correctly. Reversed-Z `Greater`, matching the
            // player avatars and the rest of the renderer.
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
            label: Some("entity_pipeline unit cube"),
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
    pub fn render<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, mesh: &'a EntityMesh) {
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
    use crate::core::math::Vec3d;
    use cgmath::InnerSpace;

    fn view(yaw: f64, walk_phase: f32, walk_amount: f32) -> EntityView {
        EntityView {
            id: 1,
            kind: EntityKind::Pig,
            coord: Vec3d::new(10.0, 64.0, 10.0),
            yaw,
            age: 0.0,
            walk_phase,
            walk_amount,
        }
    }

    #[test]
    fn unit_cube_has_expected_vertex_count() {
        assert_eq!(unit_cube_vertices().len(), CUBE_VERTICES as usize);
    }

    #[test]
    fn gpu_layout_sizes_match_the_shader_offsets() {
        assert_eq!(std::mem::size_of::<CubeVertex>(), 24);
        // 3 (offset) + 3 (size) + 3 (colour) + 9 (basis) floats, tightly
        // packed so the hard-coded attribute offsets stay valid.
        assert_eq!(std::mem::size_of::<EntityInstance>(), 72);
        // Lock the exact attribute offsets the pipeline descriptor and
        // `entity.wgsl` locations assume.
        assert_eq!(std::mem::offset_of!(EntityInstance, offset), 0);
        assert_eq!(std::mem::offset_of!(EntityInstance, size), 12);
        assert_eq!(std::mem::offset_of!(EntityInstance, color), 24);
        assert_eq!(std::mem::offset_of!(EntityInstance, basis), 36);
    }

    #[test]
    fn builds_one_instance_per_part() {
        let views = [view(0.0, 0.0, 0.0), view(1.0, 0.0, 0.0)];
        let instances = build_instances(&views);
        assert_eq!(instances.len(), 2 * PIG_PARTS.len());
        assert_eq!(instances.len(), 2 * 12);
        assert_eq!(EntityKind::Pig.display_name(), "Pig");
    }

    #[test]
    fn empty_views_build_no_instances() {
        assert!(build_instances(&[]).is_empty());
    }

    #[test]
    fn pig_geometry_fits_its_visual_culling_bounds() {
        // The model intentionally overhangs the 0.8 × 0.9 × 0.8 collision
        // box (snout/tail), so culling uses `visual_half_extents`. Every
        // part must fit inside those bounds, or a pig could pop out at the
        // screen edge while its AABB is still considered visible.
        let (half, height) = visual_half_extents(EntityKind::Pig);
        for part in PIG_PARTS {
            let h = [part.size[0] / 2.0, part.size[1] / 2.0, part.size[2] / 2.0];
            assert!(part.center[1] - h[1] >= -0.01, "part below feet");
            assert!(
                part.center[0].abs() + h[0] <= half,
                "part pokes outside culling width"
            );
            assert!(
                part.center[2].abs() + h[2] <= half,
                "part pokes outside culling length"
            );
            assert!(
                part.center[1] + h[1] <= height,
                "part pokes above culling height"
            );
            assert!(part.size[0] > 0.0 && part.size[1] > 0.0 && part.size[2] > 0.0);
        }
        // The tallest point (ear tops) and the snout define the extents.
        let top = PIG_PARTS
            .iter()
            .map(|p| p.center[1] + p.size[1] / 2.0)
            .fold(0.0_f32, f32::max);
        assert!((top - 0.92).abs() < 0.05, "pig top height {top}");
    }

    #[test]
    fn head_is_forward_on_negative_z_at_yaw_zero() {
        let instances = build_instances(&[view(0.0, 0.0, 0.0)]);
        // The snout is the most negative-z part; the tail is the most
        // positive. Both must sit in front of / behind the body origin.
        let min_z = instances
            .iter()
            .map(|i| i.offset[2])
            .fold(f32::INFINITY, f32::min);
        let max_z = instances
            .iter()
            .map(|i| i.offset[2])
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(min_z < 10.0 - 0.8, "snout should point toward -Z");
        assert!(max_z > 10.0 + 0.4, "tail should point toward +Z");
    }

    #[test]
    fn yaw_rotates_the_model_around_y() {
        let instances = build_instances(&[view(std::f64::consts::FRAC_PI_2, 0.0, 0.0)]);
        // Yaw +90° maps forward -Z onto -X.
        let min_x = instances
            .iter()
            .map(|i| i.offset[0])
            .fold(f32::INFINITY, f32::min);
        assert!(min_x < 10.0 - 0.8, "snout should point toward -X");
        // Every instance stays at the entity's y (no shearing).
        for instance in &instances {
            assert!((instance.offset[1] - 64.0).abs() < 1.0);
        }
    }

    #[test]
    fn instance_basis_is_orthonormal() {
        let instances = build_instances(&[view(0.7, 1.3, 1.0)]);
        for instance in &instances {
            let b = instance.basis;
            let col = |i: usize| Vector3::new(b[i * 3], b[i * 3 + 1], b[i * 3 + 2]);
            let (x, y, z) = (col(0), col(1), col(2));
            assert!((x.dot(y)).abs() < 1e-5, "basis not orthogonal");
            assert!((x.dot(z)).abs() < 1e-5, "basis not orthogonal");
            assert!((y.dot(z)).abs() < 1e-5, "basis not orthogonal");
            assert!((x.magnitude() - 1.0).abs() < 1e-5);
            assert!((y.magnitude() - 1.0).abs() < 1e-5);
            assert!((z.magnitude() - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn walk_animation_swings_the_legs_but_not_the_body() {
        let still = build_instances(&[view(0.0, 0.0, 0.0)]);
        let walking = build_instances(&[view(0.0, std::f32::consts::FRAC_PI_2, 1.0)]);
        // Body is index 0 and static: identical transform.
        assert_eq!(still[0].offset, walking[0].offset);
        assert_eq!(still[0].basis, walking[0].basis);
        // At least one leg (indices 7..=10) moved.
        let moved = (7..=10)
            .filter(|&i| still[i].offset != walking[i].offset || still[i].basis != walking[i].basis)
            .count();
        assert!(moved >= 2, "expected legs to swing, moved {moved}");
    }

    #[test]
    fn colours_are_in_displayable_range() {
        let instances = build_instances(&[view(0.0, 0.0, 0.0)]);
        for instance in &instances {
            for channel in instance.color {
                assert!((0.0..=1.0).contains(&channel));
            }
        }
    }
}
