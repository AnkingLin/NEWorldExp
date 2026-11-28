// Entity shader — instanced cuboid models for non-player entities.
//
// The deferred world pass only renders static chunks, so entities are
// forward-drawn in the overlay pass against the G-buffer depth. Every
// cuboid of every model is one instance of a shared unit cube:
//
//   * `offset`    world-space centre of this cuboid
//   * `size`      cuboid edge lengths
//   * `basis`     three column vectors — the cuboid's orientation,
//                 pre-composed on the CPU (entity yaw × limb swing)
//   * `color`     flat palette colour
//
// The CPU does the model-space pivot/limb math; the vertex stage only
// scales the unit cube, rotates it by `basis`, and translates. Lighting
// matches the player-avatar shader (one Lambert sun term plus generous
// ambient) so entities sit in the same visual language as remote players.

struct FrameUniforms {
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    shadow_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    screen_size: vec2<f32>,
    time: f32,
    fog_start: f32,
    fog_end: f32,
    render_distance: f32,
    _pad_scalars: vec2<f32>,
    material_layers: vec4<u32>,
    shadow_params: vec4<f32>,
    player_coord_int: vec4<i32>,
    player_coord_mod: vec4<i32>,
    player_coord_frac: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> frame: FrameUniforms;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) offset: vec3<f32>,
    @location(3) size: vec3<f32>,
    @location(4) color: vec3<f32>,
    @location(5) basis_0: vec3<f32>,
    @location(6) basis_1: vec3<f32>,
    @location(7) basis_2: vec3<f32>,
) -> VsOut {
    let local = position * size;
    let world = offset
        + basis_0 * local.x
        + basis_1 * local.y
        + basis_2 * local.z;
    let world_normal = normalize(
        basis_0 * normal.x + basis_1 * normal.y + basis_2 * normal.z,
    );

    var out: VsOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.normal = world_normal;
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let sun = normalize(frame.sun_dir.xyz);
    let lambert = max(dot(normalize(in.normal), sun), 0.0);
    // Ambient-heavy like the player avatar shader: animals stay
    // recognisable in caves, under trees and at dawn/dusk.
    let shade = 0.55 + 0.45 * lambert;
    return vec4<f32>(in.color * shade, 1.0);
}
