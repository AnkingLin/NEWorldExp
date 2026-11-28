// Remote-player avatar shader.
//
// Draws a small articulated box body per remote player (torso, head,
// arms, legs, and a nose that reveals the facing direction). Each box is
// one instance of a shared unit cube; the vertex stage scales it by the
// per-instance size and translates it to the part's world position.
//
// Lighting is a single directional Lambert term from `SunDir` plus a
// generous ambient — matching the flat, readable look of the rest of the
// forward overlays. The world is a deferred renderer, so this shader is
// drawn in the forward overlay pass against the G-buffer depth.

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
    @location(3) scale: vec3<f32>,
    @location(4) color: vec3<f32>,
) -> VsOut {
    let world = position * scale + offset;
    var out: VsOut;
    out.clip = frame.view_proj * vec4<f32>(world, 1.0);
    out.normal = normal;
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let sun = normalize(frame.sun_dir.xyz);
    let lambert = max(dot(normalize(in.normal), sun), 0.0);
    // Ambient-heavy so bodies stay recognisable in shadowed caves.
    let shade = 0.55 + 0.45 * lambert;
    return vec4<f32>(in.color * shade, 1.0);
}
