// Depth of the blocks seen from the sun.

@group(0) @binding(0) var<uniform> view_projection: mat4x4<f32>;
@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;

struct VertexOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
};

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>, @location(2) layer: u32) -> VertexOut {
    return VertexOut(view_projection * vec4<f32>(position, 1.0), uv, layer);
}

// Light goes through the holes of leaves and glass.
@fragment
fn fs_main(in: VertexOut) {
    if textureSample(block_textures, block_sampler, in.uv, in.layer).a < 0.5 {
        discard;
    }
}
