// Dark corners, and sprites of light, fire and smoke. Appended to mesh3d.wgsl's
// uniforms and noise by world.rs.

@group(1) @binding(0) var world_depth: texture_depth_multisampled_2d;
@group(1) @binding(1) var corners: texture_2d<f32>;

struct Cover {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
};

@vertex
fn vs_cover(@builtin(vertex_index) index: u32) -> Cover {
    let at = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return Cover(vec4<f32>(at * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), at);
}

fn place(pixel: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(world_depth));
    let held = clamp(pixel, vec2<i32>(0), size - 1);
    let depth = textureLoad(world_depth, held, 0);
    let at = (vec2<f32>(held) + 0.5) / vec2<f32>(size) * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let world = u.world_from_clip * vec4<f32>(at, depth, 1.0);
    return vec4<f32>(world.xyz / world.w, depth);
}

const REACH: f32 = 0.9;
const TAPS: i32 = 14;

// How open each spot is, from 0 in a tight corner to 1, and how far away it is.
@fragment
fn fs_corners(in: Cover) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.clip.xy) * 2;
    let here = place(pixel);
    if here.w >= 1.0 {
        return vec4<f32>(1.0, 1000.0, 0.0, 1.0);
    }
    let left = here.xyz - place(pixel - vec2<i32>(1, 0)).xyz;
    let right = place(pixel + vec2<i32>(1, 0)).xyz - here.xyz;
    let up = here.xyz - place(pixel - vec2<i32>(0, 1)).xyz;
    let down = place(pixel + vec2<i32>(0, 1)).xyz - here.xyz;
    let across = select(right, left, dot(left, left) < dot(right, right));
    let along = select(down, up, dot(up, up) < dot(down, down));
    let n = normalize(cross(along, across));
    let away = distance(here.xyz, u.eye.xyz);
    let size = vec2<f32>(textureDimensions(world_depth));
    // One meter at this distance, in pixels.
    let meter = length(vec3<f32>(u.view_proj[0].y, u.view_proj[1].y, u.view_proj[2].y)) * size.y * 0.5 / away;
    let reach = clamp(meter * REACH, 6.0, size.y * 0.22);
    let turn = f32((pixel.x / 2 & 3) * 4 + (pixel.y / 2 & 3)) * 0.392699;
    var hidden = 0.0;
    for (var i = 0; i < TAPS; i++) {
        let far = (f32(i) + 0.6) / f32(TAPS);
        let angle = f32(i) * 2.399963 + turn;
        let to = place(pixel + vec2<i32>(vec2<f32>(cos(angle), sin(angle)) * reach * far * far)).xyz - here.xyz;
        let gap = length(to);
        let rise = max(dot(to, n) - 0.012 - away * 0.0015, 0.0) / max(gap, 0.001);
        hidden += rise * (1.0 - smoothstep(REACH * 0.5, REACH * 1.5, gap));
    }
    let open = 1.0 - clamp(hidden / f32(TAPS) * 2.6, 0.0, 1.0);
    return vec4<f32>(mix(open, 1.0, smoothstep(35.0, 80.0, away)), away, 0.0, 1.0);
}

// Multiplies the picture. Corners go cool as well as dark.
@fragment
fn fs_darken(in: Cover) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.clip.xy);
    let away = distance(place(pixel).xyz, u.eye.xyz);
    let last = vec2<i32>(textureDimensions(corners)) - 1;
    var sum = 0.0;
    var weights = 0.0001;
    for (var x = -2; x < 2; x++) {
        for (var y = -2; y < 2; y++) {
            let near = textureLoad(corners, clamp(pixel / 2 + vec2<i32>(x, y), vec2<i32>(0), last), 0);
            let weight = 1.0 / (0.01 + abs(near.g - away) / away);
            sum += near.r * weight;
            weights += weight;
        }
    }
    let open = mix(1.0, sum / weights, u.light_dir.w);
    return vec4<f32>(pow(vec3<f32>(open), vec3<f32>(1.25, 1.08, 0.85)), 1.0);
}

struct SpriteIn {
    @builtin(vertex_index) index: u32,
    @location(0) middle: vec4<f32>,
    @location(1) right:  vec4<f32>,
    @location(2) up:     vec4<f32>,
    @location(3) color:  vec4<f32>,
};

struct SpriteOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
    @location(3) @interpolate(flat) kind: u32,
    @location(4) @interpolate(flat) seed: f32,
    @location(5) @interpolate(flat) life: f32,
    @location(6) @interpolate(flat) soft: f32,
};

@vertex
fn vs_sprite(in: SpriteIn) -> SpriteOut {
    let corner = vec2<f32>(f32((0x16u >> in.index) & 1u), f32((0x34u >> in.index) & 1u)) * 2.0 - 1.0;
    let world = in.middle.xyz + in.right.xyz * corner.x + in.up.xyz * corner.y;
    var out: SpriteOut;
    out.clip = u.view_proj * vec4<f32>(world, 1.0);
    out.at = corner;
    out.color = in.color;
    out.world = world;
    out.kind = u32(in.middle.w + 0.5);
    out.seed = in.right.w;
    out.life = in.up.w;
    out.soft = min(length(in.right.xyz), length(in.up.xyz)) * 0.5;
    return out;
}

const GLOW: u32 = 0u;
const SPARK: u32 = 1u;
const RING: u32 = 2u;
const SMOKE: u32 = 3u;
const FIRE: u32 = 4u;
const FLASH: u32 = 5u;
const SHAFT: u32 = 6u;

fn billow(at: vec2<f32>) -> f32 {
    return noise(at * 1.6) * 0.55 + noise(at * 3.7 + 9.0) * 0.3 + noise(at * 8.1 + 23.0) * 0.15;
}

// Color already multiplied by how much it covers. Nothing covered adds light.
fn sprite(in: SpriteOut) -> vec4<f32> {
    let r = length(in.at);
    let rgb = in.color.rgb;
    let cover = in.color.a;
    let seeded = in.at + vec2<f32>(in.seed * 17.3, in.seed * 5.9);
    switch in.kind {
        case GLOW: {
            let a = pow(max(1.0 - r, 0.0), 2.2) * (1.0 - in.life);
            return vec4<f32>(rgb * a, a * cover);
        }
        case SPARK: {
            let wide = (1.0 - in.at.y * in.at.y) * (0.65 + 0.35 * in.at.y);
            let across = abs(in.at.x) / max(wide, 0.001);
            let a = pow(max(1.0 - across, 0.0), 1.4) * (1.0 - in.life * in.life);
            let hot = smoothstep(0.45, 0.95, 1.0 - across);
            return vec4<f32>((rgb + hot * max(rgb.r, max(rgb.g, rgb.b)) * 0.7) * a, a * cover);
        }
        case RING: {
            let thick = mix(0.34, 0.03, in.life);
            let rough = (billow(normalize(in.at + 0.0001) * 2.0 + in.seed * 7.0) - 0.5) * 0.16;
            let inward = (0.94 - thick + rough * in.life - r) / thick;
            let a = select(pow(max(1.0 + inward * 4.0, 0.0), 2.0), pow(max(1.0 - inward * 0.8, 0.0), 2.0), inward > 0.0);
            let kept = clamp(a, 0.0, 1.0) * (1.0 - in.life);
            return vec4<f32>(rgb * kept, kept * cover);
        }
        case SMOKE: {
            let rise = vec2<f32>(0.0, in.life * 0.5);
            let puff = 1.0 - r * 1.05 + (billow(seeded - rise) - 0.5) * 1.1;
            let edge = in.life * 0.75;
            let a = smoothstep(edge, edge + 0.22, puff) * (1.0 - smoothstep(0.96, 1.0, r)) * cover;
            let lump = billow(seeded - rise + vec2<f32>(0.1, 0.16)) - billow(seeded - rise);
            let lit = 0.78 + in.at.y * 0.24 - lump * 1.5;
            return vec4<f32>(rgb * clamp(lit, 0.45, 1.35) * a, a);
        }
        case FIRE: {
            let rise = vec2<f32>(0.0, in.life * 0.9);
            let heat = 1.02 - r + (billow(seeded * 1.1 - rise) - 0.5) * 1.5 - in.life * 1.05;
            let a = smoothstep(0.0, 0.10, heat) * (1.0 - smoothstep(0.96, 1.0, r));
            let deep = rgb * vec3<f32>(0.75, 0.32, 0.22);
            let top = max(rgb.r, max(rgb.g, rgb.b));
            var color = mix(deep, rgb, smoothstep(0.02, 0.24, heat));
            color = mix(color, vec3<f32>(top, top * 0.86, top * 0.55) * 1.5, smoothstep(0.3, 0.62, heat));
            return vec4<f32>(color * a, a * cover);
        }
        case FLASH: {
            let angle = atan2(in.at.y, in.at.x) + in.seed * 6.0;
            let teeth = pow(abs(cos(angle * 2.5)), 7.0) * 0.8 + pow(abs(cos(angle * 3.5 + in.seed * 9.0)), 12.0) * 0.5;
            let reach = (0.26 + teeth * 0.7) * (1.0 - in.life * 0.5);
            let a = smoothstep(0.0, 0.3, 1.0 - r / reach) * (1.0 - in.life);
            let hot = smoothstep(0.1, 0.8, 1.0 - r / reach);
            return vec4<f32>((rgb + hot * max(rgb.r, max(rgb.g, rgb.b)) * 0.9) * a, a * cover);
        }
        default: {
            // A slanted beam of sun, brightest where it comes in at the top.
            let side = 1.0 - smoothstep(0.35, 1.0, abs(in.at.x));
            let ends = smoothstep(-1.0, 0.1, in.at.y) * (1.0 - smoothstep(0.85, 1.0, in.at.y));
            let dust = 0.55 + 0.45 * noise(vec2<f32>(in.at.x * 5.0 + in.seed * 11.0, in.at.y * 0.4 + u.eye.w * 0.05));
            let a = side * ends * dust;
            return vec4<f32>(rgb * a, a * cover);
        }
    }
}

@fragment
fn fs_sprite(in: SpriteOut) -> @location(0) vec4<f32> {
    let away = distance(in.world, u.eye.xyz);
    let behind = distance(place(vec2<i32>(in.clip.xy)).xyz, u.eye.xyz) - away;
    // No hard line where it meets a wall, and nothing blinds whoever stands in it.
    let fade = clamp(behind / clamp(in.soft, 0.02, 0.6), 0.0, 1.0) * smoothstep(0.15, 1.1, away);
    return sprite(in) * fade;
}

@fragment
fn fs_held_sprite(in: SpriteOut) -> @location(0) vec4<f32> {
    return sprite(in);
}
