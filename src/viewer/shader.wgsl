const CASCADES: u32 = 4u;

struct Uniforms {
    view_projection: mat4x4<f32>,
    // From the screen to the directions seen there.
    view_directions: mat4x4<f32>,
    // w: distance at which the fog hides everything.
    camera_position: vec4<f32>,
    // w: how bright glowing blocks are.
    towards_sun: vec4<f32>,
    // w: how much the stars show.
    towards_light: vec4<f32>,
    // w: 1 with shadows, else 0.
    direct_light: vec4<f32>,
    sky_light: vec4<f32>,
    block_light: vec4<f32>,
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    sun_glow: vec4<f32>,
    cascades: array<mat4x4<f32>, CASCADES>,
    // For each cascade, x: size of a pixel in blocks, y: depth in blocks.
    cascade_sizes: array<vec4<f32>, CASCADES>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var shadow_maps: texture_depth_2d_array;
@group(0) @binding(4) var shadow_sampler: sampler_comparison;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) layer: u32,
    // rgb: tint, a: how open the corner is.
    @location(3) color: vec4<f32>,
    // x: light from the blocks around, y: 1 for blocks that glow, zw: normal.
    @location(4) light: vec4<f32>,
};

struct VertexOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) world_position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) layer: u32,
    @location(4) light: vec2<f32>,
    @location(5) @interpolate(flat) normal: vec3<f32>,
};

// Reverse of `pack_normal` in mesh.rs.
fn unpack_normal(packed: vec2<f32>) -> vec3<f32> {
    let p = (packed * 255.0 - 127.0) / 127.0;
    var normal = vec3<f32>(p.x, 1.0 - abs(p.x) - abs(p.y), p.y);
    let fold = max(-normal.y, 0.0);
    normal.x += select(fold, -fold, normal.x >= 0.0);
    normal.z += select(fold, -fold, normal.z >= 0.0);
    return normalize(normal);
}

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip_position = u.view_projection * vec4<f32>(v.position, 1.0);
    // Vertex colours are sRGB, like the textures; the sRGB surface converts the result back.
    out.color = pow(v.color, vec4<f32>(2.2));
    out.world_position = v.position;
    out.uv = v.uv;
    out.layer = v.layer;
    out.light = v.light.xy;
    out.normal = unpack_normal(v.light.zw);
    return out;
}

// From 0 in the shadow to 1 in the light, smoothed over a few pixels of the map.
fn light_reaching(cascade: u32, position: vec3<f32>, normal: vec3<f32>, facing: f32) -> f32 {
    let size = u.cascade_sizes[cascade];
    // Steps off the face, or it would shade itself.
    let offset = size.x * (0.4 + 2.6 * sqrt(1.0 - facing * facing));
    let clip = u.cascades[cascade] * vec4<f32>(position + normal * offset, 1.0);
    let uv = clip.xy * vec2<f32>(0.5, -0.5) + 0.5;
    let depth = clip.z - (0.01 + 0.5 * size.x) / size.y;
    let pixel = 1.0 / vec2<f32>(textureDimensions(shadow_maps));
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let at = uv + vec2<f32>(f32(x), f32(y)) * pixel;
            sum += textureSampleCompareLevel(shadow_maps, shadow_sampler, at, cascade, depth);
        }
    }
    return sum / 9.0;
}

fn sunlight(position: vec3<f32>, normal: vec3<f32>) -> f32 {
    let facing = dot(normal, u.towards_light.xyz);
    if facing <= 0.0 {
        return 0.0;
    }
    if u.direct_light.w == 0.0 {
        return facing;
    }
    // The sharpest map holding this point, melted into the next one at its edge.
    var lit = 0.0;
    var remaining = 1.0;
    for (var cascade = 0u; cascade < CASCADES && remaining > 0.0; cascade++) {
        let clip = u.cascades[cascade] * vec4<f32>(position, 1.0);
        let edge = max(abs(clip.x), abs(clip.y));
        let share = remaining * (1.0 - smoothstep(0.88, 0.97, edge));
        if share > 0.0 {
            lit += share * light_reaching(cascade, position, normal, facing);
            remaining -= share;
        }
    }
    return facing * (lit + remaining);
}

// Sides differ even in the shade, so that shapes stay readable.
fn sky_seen(normal: vec3<f32>) -> f32 {
    let share = normal * normal;
    let vertical = select(0.50, 1.0, normal.y > 0.0);
    return share.x * 0.80 + share.y * vertical + share.z * 0.68;
}

fn lit(in: VertexOut, color: vec3<f32>) -> vec3<f32> {
    let openness = in.color.a;
    let sky = u.sky_light.rgb * sky_seen(in.normal) * openness;
    let sun = u.direct_light.rgb * sunlight(in.world_position, in.normal) * mix(openness, 1.0, 0.5);
    let blocks = u.block_light.rgb * in.light.x * in.light.x * openness;
    return color * mix(sky + sun + blocks, vec3<f32>(u.towards_sun.w), in.light.y);
}

fn sky_color(direction: vec3<f32>) -> vec3<f32> {
    // The sky goes on below the horizon, less deep: worlds may float in the air.
    let height = max(direction.y, -0.35 * direction.y);
    let towards_sun = max(dot(direction, u.towards_sun.xyz), 0.0);
    let glow = u.sun_glow.rgb * pow(towards_sun, 6.0) * exp(-height * 3.0);
    return mix(u.horizon.rgb, u.zenith.rgb, pow(height, 0.55)) + glow;
}

fn fogged(in: VertexOut, color: vec3<f32>) -> vec3<f32> {
    let from_camera = in.world_position - u.camera_position.xyz;
    let far = u.camera_position.w;
    let fog = smoothstep(far * 0.6, far, length(from_camera.xz));
    return mix(color, sky_color(normalize(from_camera)), fog);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let texel = textureSample(block_textures, block_sampler, in.uv, in.layer);
    // Holes in glass, between the leaves of a flower.
    if texel.a < 0.5 {
        discard;
    }
    return vec4<f32>(fogged(in, lit(in, texel.rgb * in.color.rgb)), 1.0);
}

@fragment
fn fs_water(in: VertexOut) -> @location(0) vec4<f32> {
    let texel = textureSample(block_textures, block_sampler, in.uv, in.layer);
    return vec4<f32>(fogged(in, lit(in, texel.rgb * in.color.rgb)), 0.67);
}

struct SkyOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) direction: vec3<f32>,
};

// One triangle over the whole screen, behind everything.
@vertex
fn vs_sky(@builtin(vertex_index) index: u32) -> SkyOut {
    var out: SkyOut;
    let corner = vec2<f32>(f32(index & 1u) * 4.0 - 1.0, f32(index >> 1u) * 4.0 - 1.0);
    out.clip_position = vec4<f32>(corner, 1.0, 1.0);
    // Close to the camera, where numbers are the most precise.
    out.direction = (u.view_directions * vec4<f32>(corner, 0.0, 1.0)).xyz;
    return out;
}

fn random(cell: vec3<f32>) -> f32 {
    return fract(sin(dot(cell, vec3<f32>(127.1, 311.7, 74.7))) * 43758.5453);
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    let direction = normalize(in.direction);
    var color = sky_color(direction);

    // The sky's own axes, turning with the sun.
    let sun = u.towards_sun.xyz;
    let across = normalize(cross(sun, vec3<f32>(0.0, 0.0, 1.0)));
    let turned = vec3<f32>(dot(direction, across), dot(direction, sun), dot(direction, cross(sun, across)));
    let above_horizon = smoothstep(-0.02, 0.04, direction.y);

    // Stars: small squares, one for some of the cells of a cube around the world.
    let side = abs(turned);
    let widest = max(side.x, max(side.y, side.z));
    let on_cube = turned / widest * 60.0;
    let across_face = side == vec3<f32>(widest);
    let cell = select(floor(on_cube), round(on_cube), across_face);
    let from_center = select(abs(on_cube - cell - 0.5), vec3<f32>(0.0), across_face);
    let shine = random(cell);
    let is_star = shine > 0.965
        && max(from_center.x, max(from_center.y, from_center.z)) < 0.12 + 5.0 * (shine - 0.965);
    if is_star {
        color += u.towards_light.w * above_horizon * (shine - 0.95) * 16.0 * vec3<f32>(0.85, 0.92, 1.0);
    }

    // A square sun, and a square moon facing it.
    let place = abs(turned.xz / turned.y);
    let from_middle = max(place.x, place.y);
    if turned.y > 0.0 && from_middle < 0.075 {
        color = mix(color, vec3<f32>(1.6, 1.35, 0.95), above_horizon);
    } else if turned.y < 0.0 && from_middle < 0.055 {
        let crater = random(floor(turned.xzx / turned.y * 75.0));
        color = mix(color, vec3<f32>(0.62, 0.68, 0.80) * (0.8 + 0.2 * crater), above_horizon * smoothstep(0.15, -0.1, sun.y));
    }
    return vec4<f32>(color, 1.0);
}
