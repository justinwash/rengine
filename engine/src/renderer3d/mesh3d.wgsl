struct Lamp {
    position: vec4<f32>,
    half:     vec4<f32>,
    color:    vec4<f32>,
};

struct Uniforms {
    view_proj:   mat4x4<f32>,
    shadow_proj: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    light_dir:   vec4<f32>,
    light_color: vec4<f32>,
    ambient:     vec4<f32>,
    ground:      vec4<f32>,
    settings:    vec4<f32>,
    eye:         vec4<f32>,
    sky:         vec4<f32>,
    horizon:     vec4<f32>,
    lamps:       array<Lamp, 32>,
    foot_shadows: array<vec4<f32>, 8>,
    detail:      vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(1) @binding(0) var shadow_map: texture_depth_2d;
@group(1) @binding(1) var shadow_sampler: sampler_comparison;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal:   vec3<f32>,
    @location(2) color:    vec4<f32>,
    @location(3) model_0:  vec4<f32>,
    @location(4) model_1:  vec4<f32>,
    @location(5) model_2:  vec4<f32>,
    @location(6) model_3:  vec4<f32>,
    @location(7) rotation: vec4<f32>,
    @location(8) tint:     vec4<f32>,
    @location(9) glow:     vec2<f32>,
    @location(10) surface: vec4<f32>,
    @location(11) flat_at: vec4<f32>,
    @location(12) drawn_surface: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0)       world_normal:  vec3<f32>,
    @location(1)       color:         vec4<f32>,
    @location(2)       world:         vec3<f32>,
    @location(3)       glow:          vec2<f32>,
    @location(4) @interpolate(flat) surface: vec4<f32>,
    @location(5)       flat_at:       vec4<f32>,
    // What the whole mesh is tinted, for light that isn't its own color.
    @location(6) @interpolate(flat) tint: vec3<f32>,
};

fn placed(in: VertexInput) -> vec4<f32> {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    return model * vec4<f32>(in.position, 1.0);
}

// Matches `flat` in surface.rs.
fn laid_flat(at: vec3<f32>, normal: vec3<f32>, size: vec3<f32>, grain: u32) -> vec4<f32> {
    let n = abs(normal);
    var facing = 2u;
    if n.y >= n.x && n.y >= n.z {
        facing = 1u;
    } else if n.x >= n.z {
        facing = 0u;
    }
    var a = grain;
    var b = 3u - facing - grain;
    if facing == grain {
        a = (grain + 1u) % 3u;
        b = (grain + 2u) % 3u;
    }
    return vec4<f32>(at[a], at[b], size[a] * 0.5, size[b] * 0.5);
}

@vertex
fn vs_shadow(in: VertexInput) -> @builtin(position) vec4<f32> {
    return u.shadow_proj * placed(in);
}

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let world = placed(in);
    out.clip_position = u.view_proj * world;
    let q = in.rotation;
    let size = vec3<f32>(length(in.model_0), length(in.model_1), length(in.model_2));
    let normal = in.normal / max(size, vec3<f32>(1e-6));
    let turn = 2.0 * cross(q.xyz, normal);
    out.world_normal = normalize(normal + q.w * turn + cross(q.xyz, turn));
    out.color         = in.color * in.tint;
    out.world         = world.xyz;
    out.tint          = in.tint.rgb;
    out.glow          = in.glow;
    out.surface       = in.surface;
    out.flat_at       = in.flat_at;
    if any(in.drawn_surface != vec4<f32>(0.0)) {
        out.surface = vec4<f32>(in.drawn_surface.xyz, 0.0);
        out.flat_at = laid_flat(in.position * size, normalize(normal), size, u32(in.drawn_surface.w));
    }
    return out;
}

fn sunlit(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let clip = u.shadow_proj * vec4<f32>(world + n * u.settings.y, 1.0);
    let at = vec2<f32>(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5);
    var light = 0.0;
    for (var x = -1; x <= 1; x++) {
        for (var y = -1; y <= 1; y++) {
            let nudge = vec2<f32>(f32(x), f32(y)) * u.settings.x;
            light += textureSampleCompareLevel(shadow_map, shadow_sampler, at + nudge, clip.z);
        }
    }
    let outside = any(abs(clip.xy) > vec2<f32>(1.0)) || clip.z > 1.0 || u.settings.x == 0.0;
    return select(light / 9.0, 1.0, outside);
}

struct Light {
    diffuse: vec3<f32>,
    shine:   vec3<f32>,
};

// A soft highlight: `power` is how small and sharp it is.
fn highlight(n: vec3<f32>, to_light: vec3<f32>, to_eye: vec3<f32>, power: f32) -> f32 {
    let between = normalize(to_light + to_eye);
    return pow(max(dot(n, between), 0.0), power) * (power + 8.0) * 0.04;
}

fn lamplight(world: vec3<f32>, n: vec3<f32>, to_eye: vec3<f32>, power: f32) -> Light {
    var sum = Light(vec3<f32>(0.0), vec3<f32>(0.0));
    for (var i = 0u; i < u32(u.settings.z); i++) {
        let lamp = u.lamps[i];
        let to = lamp.position.xyz - world;
        let past = abs(to) - lamp.half.xyz;
        let inside = 1.0 - smoothstep(0.0, lamp.half.w, max(past.x, max(past.y, past.z)));
        if inside <= 0.0 {
            continue;
        }
        let distance = length(to);
        let toward = to / max(distance, 0.001);
        let facing = max(dot(n, toward) * 0.6 + 0.4, 0.0);
        let spread = distance / lamp.position.w;
        let color = lamp.color.rgb * lamp.color.a * inside / (1.0 + spread * spread);
        sum.diffuse += color * facing;
        if power > 0.0 {
            sum.shine += color * highlight(n, toward, to_eye, power) * max(dot(n, toward), 0.0);
        }
    }
    return sum;
}

fn underfoot(world: vec3<f32>, n: vec3<f32>) -> f32 {
    var light = 1.0;
    for (var i = 0u; i < u32(u.settings.w); i++) {
        let shadow = u.foot_shadows[i];
        let above = shadow.y - world.y;
        let radius = shadow.w * (1.0 + max(above, 0.0) * 0.5);
        let near = 1.0 - smoothstep(0.0, radius, distance(shadow.xz, world.xz));
        let low = select(0.0, 1.0 - smoothstep(0.0, 3.0, above), above > -0.1);
        light -= 0.65 * near * low * max(n.y, 0.0) * light;
    }
    return light;
}

fn hash(at: vec2<f32>) -> f32 {
    var p = fract(vec3<f32>(at.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return fract((p.x + p.y) * p.z);
}

fn corner_hashes(cell: vec2<f32>) -> vec4<f32> {
    let x = fract((cell.x + vec4<f32>(0.0, 1.0, 0.0, 1.0)) * 0.1031);
    let y = fract((cell.y + vec4<f32>(0.0, 0.0, 1.0, 1.0)) * 0.1031);
    let lift = x * (y + 33.33) + y * (x + 33.33) + x * (x + 33.33);
    return fract((x + y + 2.0 * lift) * (x + lift));
}

fn noise(at: vec2<f32>) -> f32 {
    let cell = floor(at);
    let f = at - cell;
    let w = f * f * (3.0 - 2.0 * f);
    let corners = corner_hashes(cell);
    let sides = mix(corners.xz, corners.yw, w.x);
    return mix(sides.x, sides.y, w.y);
}

// 1 where detail this big can still be seen, 0 where it would only flicker.
fn seen(size: f32, pixel: f32) -> f32 {
    return 1.0 - smoothstep(0.2, 0.6, pixel / size);
}

// The dark line between two boards, `half_width` meters each way from 0 and 1.
fn gap(across: f32, size: f32, half_width: f32, pixel: f32) -> f32 {
    let from_edge = min(across, 1.0 - across) * size;
    let width = max(half_width, pixel);
    return (1.0 - smoothstep(width * 0.4, width * 1.4, from_edge)) * min(half_width / width * 1.5, 1.0);
}

struct Relief {
    height: f32,
    shade:  f32,
};

const WOOD: u32 = 1u;
const PLANKS: u32 = 2u;
const STONE: u32 = 3u;
const MASONRY: u32 = 4u;
const PLASTER: u32 = 5u;
const TILES: u32 = 6u;
const TATAMI: u32 = 7u;
const METAL: u32 = 8u;
const CLOTH: u32 = 9u;
const PAPER: u32 = 10u;
const GRASS: u32 = 11u;
const ROOF: u32 = 12u;
const WATER: u32 = 13u;
const EARTH: u32 = 14u;
const THATCH: u32 = 15u;
const ENGRAVED: u32 = 16u;
const HAMMERED: u32 = 17u;
const WRAP: u32 = 18u;

fn is_metal(material: u32) -> bool {
    return material == METAL || material == ENGRAVED || material == HAMMERED;
}

fn wood(at: vec2<f32>, pixel: f32) -> Relief {
    let bend = noise(at * vec2<f32>(0.9, 4.0)) * 0.12;
    let rings = noise(vec2<f32>(at.x * 1.3, (at.y + bend) * 28.0));
    let fine = noise(vec2<f32>(at.x * 7.0, at.y * 150.0)) - 0.5;
    let big = seen(0.05, pixel);
    let small = seen(0.012, pixel);
    let streak = smoothstep(0.25, 0.8, rings) - 0.5;
    return Relief(
        (streak * 0.0012 * big + fine * 0.0006 * small),
        1.0 + streak * 0.2 * big + fine * 0.14 * small,
    );
}

// How high the surface stands, in meters, and how light it is, at a spot
// measured in meters along the grain and across it.
fn relief(material: u32, at: vec2<f32>, pixel: f32) -> Relief {
    switch material {
        case WOOD: {
            return wood(at, pixel);
        }
        case PLANKS: {
            let width = 0.24;
            let row = floor(at.y / width);
            let along = at.x / 2.6 + hash(vec2<f32>(row, 7.0));
            let board = vec2<f32>(floor(along), row);
            let tint = hash(board + 3.0);
            let line = max(
                gap(fract(at.y / width), width, 0.004, pixel),
                gap(fract(along), 2.6, 0.003, pixel),
            );
            let grain = wood(at + vec2<f32>(tint * 40.0, tint * 9.0), pixel);
            return Relief(grain.height * 0.6 - line * 0.005, grain.shade * mix(0.84, 1.1, tint) * (1.0 - line * 0.6));
        }
        case STONE: {
            let blotch = noise(at * 1.7) * 0.6 + noise(at * 5.0) * 0.4;
            let rough = noise(at * 23.0) - 0.5;
            let speck = noise(at * 90.0) - 0.5;
            let big = seen(0.05, pixel);
            let small = seen(0.015, pixel);
            return Relief(
                blotch * 0.012 + rough * 0.004 * big + speck * 0.0012 * small,
                0.86 + blotch * 0.26 + rough * 0.1 * big + speck * 0.16 * small,
            );
        }
        case MASONRY: {
            let course = 0.42;
            let row = floor(at.y / course);
            let along = at.x / 0.86 + fract(row * 0.5) + hash(vec2<f32>(row, 1.0)) * 0.3;
            let tint = hash(vec2<f32>(floor(along), row) + 11.0);
            let line = max(
                gap(fract(at.y / course), course, 0.014, pixel),
                gap(fract(along), 0.86, 0.014, pixel),
            );
            let rough = noise(at * 9.0) - 0.5;
            let speck = noise(at * 60.0) - 0.5;
            let small = seen(0.02, pixel);
            return Relief(
                rough * 0.012 + speck * 0.0016 * small - line * 0.016,
                mix(0.82, 1.1, tint) * (1.0 + rough * 0.16 + speck * 0.12 * small) * (1.0 - line * 0.5),
            );
        }
        case PLASTER: {
            let blotch = noise(at * 0.9) * 0.6 + noise(at * 3.1) * 0.4;
            let turned = vec2<f32>(at.x * 0.8 - at.y * 0.6, at.x * 0.6 + at.y * 0.8);
            let trowel = noise(turned * vec2<f32>(3.0, 7.0)) - 0.5;
            let grit = noise(at * 110.0) - 0.5;
            let small = seen(0.012, pixel);
            return Relief(
                trowel * 0.004 + grit * 0.0003 * small,
                0.92 + blotch * 0.14 + grit * 0.05 * small,
            );
        }
        case TILES: {
            let size = 0.25;
            let cell = floor(at / size);
            let inside = fract(at / size);
            let line = max(gap(inside.x, size, 0.004, pixel), gap(inside.y, size, 0.004, pixel));
            let tint = hash(cell);
            let lean = (inside.x - 0.5) * (hash(cell + 5.0) - 0.5) + (inside.y - 0.5) * (hash(cell + 9.0) - 0.5);
            return Relief(lean * 0.004 - line * 0.004, mix(0.88, 1.06, tint) * (1.0 - line * 0.35));
        }
        case TATAMI: {
            // Two mats to a square meter and a bit, the next pair turned.
            let size = 1.9;
            let square = floor(at / size);
            var p = fract(at / size);
            if abs(square.x + square.y) % 2.0 > 0.5 {
                p = p.yx;
            }
            let mat = vec2<f32>(p.x, fract(p.y * 2.0));
            let which = square * 2.0 + vec2<f32>(0.0, floor(p.y * 2.0));
            let edge = min(mat.y, 1.0 - mat.y) * size * 0.5;
            let soft = max(pixel, 0.002);
            let border = 1.0 - smoothstep(0.034 - soft, 0.034 + soft, edge);
            let line = max(gap(mat.y, size * 0.5, 0.004, pixel), gap(mat.x, size, 0.004, pixel));
            let reed = sin(mat.x * size * 420.0) * seen(0.015, pixel);
            let straw = noise(vec2<f32>(mat.y * size * 160.0, mat.x * size * 9.0)) - 0.5;
            let tint = mix(0.93, 1.06, hash(which));
            let woven = tint * (1.0 + reed * 0.06 + straw * 0.12 * seen(0.012, pixel));
            return Relief(reed * 0.0005 * (1.0 - border) + border * 0.002 - line * 0.004, mix(woven, 0.3, border) * (1.0 - line * 0.4));
        }
        case METAL: {
            let brushed = noise(vec2<f32>(at.x * 6.0, at.y * 420.0)) - 0.5;
            let worn = noise(at * 7.0) - 0.5;
            return Relief(
                brushed * 0.00015 * seen(0.004, pixel) + worn * 0.0008,
                1.0 + brushed * 0.12 * seen(0.004, pixel) + worn * 0.14,
            );
        }
        case CLOTH: {
            let thread = sin(at.x * 700.0) * sin(at.y * 700.0) * seen(0.009, pixel);
            let fold = noise(at * vec2<f32>(2.0, 5.0)) - 0.5;
            return Relief(thread * 0.0003 + fold * 0.01, 1.0 + thread * 0.08 + fold * 0.12);
        }
        case PAPER: {
            let fiber = noise(at * vec2<f32>(16.0, 70.0)) - 0.5;
            let cloud = noise(at * 3.0) - 0.5;
            return Relief(0.0, 1.0 + fiber * 0.05 * seen(0.02, pixel) + cloud * 0.06);
        }
        case GRASS: {
            let blotch = noise(at * 0.7) * 0.5 + noise(at * 2.3) * 0.5;
            let tuft = noise(at * 14.0) - 0.5;
            let blade = noise(at * vec2<f32>(60.0, 130.0)) - 0.5;
            let small = seen(0.02, pixel);
            return Relief(
                tuft * 0.02 * seen(0.08, pixel) + blade * 0.004 * small,
                0.8 + blotch * 0.36 + tuft * 0.16 * seen(0.08, pixel) + blade * 0.3 * small,
            );
        }
        case ROOF: {
            let across = fract(at.x / 0.3);
            let up = at.y / 0.36;
            let round = 1.0 - pow(abs(across * 2.0 - 1.0), 3.0);
            let lap = fract(up);
            let tint = hash(vec2<f32>(floor(at.x / 0.3), floor(up)));
            let big = seen(0.3, pixel);
            return Relief(
                (round * 0.04 + lap * 0.02) * big,
                mix(1.0, mix(0.85, 1.08, tint) * (0.6 + round * 0.4) * (0.75 + 0.25 * smoothstep(0.0, 0.12, lap)), big),
            );
        }
        case WATER: {
            let t = u.eye.w;
            let swell = noise(at * 1.4 + vec2<f32>(t * 0.35, t * 0.2)) + noise(at * 2.3 - vec2<f32>(t * 0.3, -t * 0.25));
            let ripple = noise(at * 7.0 + vec2<f32>(-t * 0.8, t * 0.6));
            // Where two swells meet is a thin bright line.
            let web = 1.0 - abs(noise(at * 1.9 + vec2<f32>(t * 0.25, -t * 0.3)) - noise(at * 1.9 + vec2<f32>(17.0 - t * 0.2, t * 0.3)));
            let lines = smoothstep(0.93, 0.99, web) * seen(0.25, pixel);
            return Relief(swell * 0.05 + ripple * 0.008 * seen(0.15, pixel), 0.82 + swell * 0.14 + lines * 0.5);
        }
        case EARTH: {
            let blotch = noise(at * 0.8) * 0.6 + noise(at * 3.0) * 0.4;
            let clod = noise(at * 17.0) - 0.5;
            let grit = noise(at * 80.0) - 0.5;
            let stone = smoothstep(0.78, 0.86, noise(at * 11.0 + 31.0)) * seen(0.06, pixel);
            let small = seen(0.018, pixel);
            return Relief(
                clod * 0.006 * seen(0.06, pixel) + grit * 0.002 * small + stone * 0.008,
                0.84 + blotch * 0.26 + clod * 0.1 + grit * 0.18 * small + stone * 0.12,
            );
        }
        case THATCH: {
            let up = at.y / 0.55 + (noise(vec2<f32>(at.x * 5.0, 3.0)) - 0.5) * 0.16;
            let lap = fract(up);
            let straw = noise(vec2<f32>(at.x * 90.0, at.y * 5.0)) - 0.5;
            let tuft = noise(vec2<f32>(at.x * 14.0, floor(up) * 7.0)) - 0.5;
            let small = seen(0.03, pixel);
            let big = seen(0.4, pixel);
            return Relief(
                straw * 0.004 * small + tuft * 0.012 * big + lap * 0.03 * big,
                1.0 + straw * 0.4 * small + tuft * 0.16 * big - (1.0 - smoothstep(0.0, 0.2, lap)) * 0.35 * big,
            );
        }
        case ENGRAVED: {
            // Rows of half circles, each row in front of the one above it.
            let size = 0.17;
            let p = at / size;
            var ring = 0.0;
            for (var i = 0; i < 3; i++) {
                let row = floor(p.y * 2.0) - f32(i);
                let across = fract(p.x + row * 0.5) - 0.5;
                let away = length(vec2<f32>(across, p.y - row * 0.5)) * 2.0;
                if away < 1.0 {
                    ring = away;
                    if i > 0 {
                        break;
                    }
                }
            }
            let from_line = min(min(abs(ring - 0.94), abs(ring - 0.62)), abs(ring - 0.3)) * size * 0.5;
            let half_width = max(0.0055, pixel);
            let line = (1.0 - smoothstep(half_width * 0.5, half_width * 1.3, from_line)) * min(0.0055 / half_width * 1.4, 1.0) * seen(0.05, pixel);
            let worn = noise(at * 7.0) - 0.5;
            return Relief(worn * 0.0008 - line * 0.005, 1.0 + worn * 0.14 - line * 0.6);
        }
        case HAMMERED: {
            let p = at / 0.075;
            let cell = floor(p);
            var near = 9.0;
            for (var i = 0; i < 9; i++) {
                let beside = cell + vec2<f32>(f32(i % 3 - 1), f32(i / 3 - 1));
                let dent = beside + 0.2 + 0.6 * vec2<f32>(hash(beside), hash(beside + 17.0));
                near = min(near, distance(p, dent));
            }
            let dish = min(near * near, 1.0);
            let big = seen(0.07, pixel);
            return Relief(dish * 0.014 * big, 0.9 + dish * 0.3 * big + (noise(at * 7.0) - 0.5) * 0.1);
        }
        case WRAP: {
            let size = 0.2;
            let turned = vec2<f32>(at.x + at.y, at.x - at.y) / size;
            let band = fract(turned) / 0.76;
            let round = max(1.0 - pow(abs(band * 2.0 - 1.0), vec2<f32>(3.0)), vec2<f32>(0.0));
            let there = step(band, vec2<f32>(1.0));
            let turn = floor(turned);
            let first_on_top = abs(turn.x + turn.y) % 2.0 < 0.5;
            let height = (0.45 + 0.55 * round) * there * select(vec2<f32>(0.6, 1.0), vec2<f32>(1.0, 0.6), first_on_top);
            let top = max(height.x, height.y);
            let along = select(turned.x, turned.y, height.x > height.y);
            let thread = sin(along * 90.0) * seen(0.02, pixel) * step(0.01, top);
            let big = seen(0.12, pixel);
            return Relief((top * 0.016 + thread * 0.0008) * big, mix(0.8, 0.22 + top * 0.86 + thread * 0.06, big));
        }
        default: {
            return Relief(0.0, 1.0);
        }
    }
}

// Which way up a pixel faces once its pattern and its rounded edges are in, and
// how much lighter or darker the pattern makes it.
fn finish(in: VertexOutput, n: vec3<f32>) -> vec4<f32> {
    let at = in.flat_at.xy;
    let dx = dpdx(in.world);
    let dy = dpdy(in.world);
    let ux = dpdx(at);
    let uy = dpdy(at);
    let material = u32(in.surface.x + 0.5);
    let bevel = in.surface.z;
    let across_x = cross(dy, n);
    let across_y = cross(n, dx);
    let along = across_x * ux.x + across_y * uy.x;
    let aside = across_x * ux.y + across_y * uy.y;
    if (material == 0u && bevel <= 0.0) || dot(along, along) < 1e-20 || dot(aside, aside) < 1e-20 {
        return vec4<f32>(n, 1.0);
    }
    let t = normalize(along);
    let b = normalize(aside);
    let pixel = max(length(ux), length(uy));
    var bent = n;
    var shade = 1.0;
    if material != 0u {
        var place = at + vec2<f32>(in.surface.w * 1.37, in.surface.w * 0.73);
        if material == ROOF || material == TATAMI || material == TILES {
            place = at + in.flat_at.zw;
        }
        let step = max(pixel, 0.002);
        var here = 0.0;
        var slope = vec2<f32>(0.0);
        for (var i = 0u; i < select(1u, 3u, u.detail.x > 0.0); i++) {
            let aside_by = vec2<f32>(f32(i == 1u), f32(i == 2u));
            let spot = relief(material, place + aside_by * step, pixel);
            if i == 0u {
                here = spot.height;
                shade = spot.shade;
            } else {
                slope += aside_by * (spot.height - here) / step;
            }
        }
        bent -= t * clamp(slope.x, -1.5, 1.5) + b * clamp(slope.y, -1.5, 1.5);
    }
    if bevel > 0.0 {
        let from_edge = in.flat_at.zw - abs(at);
        let near = (1.0 - smoothstep(vec2<f32>(0.0), vec2<f32>(bevel), from_edge)) * seen(bevel, pixel * 0.5);
        let out = near * sign(at);
        bent += (t * out.x + b * out.y) * 0.9;
        shade *= 1.0 + max(near.x, near.y) * 0.22;
    }
    return vec4<f32>(normalize(bent), shade);
}

fn sky_toward(direction: vec3<f32>) -> vec3<f32> {
    let up = clamp(direction.y, 0.0, 1.0);
    var color = mix(u.horizon.rgb, u.sky.rgb, pow(up, 0.55));
    let sun = max(dot(direction, u.light_dir.xyz), 0.0);
    color += u.light_color.rgb * (pow(sun, 24.0) * 0.16 + pow(sun, 1800.0) * 6.0);
    return color;
}

fn heap(at: vec2<f32>) -> f32 {
    var sum = noise(at) * 0.5 + noise(at * 2.03 + 7.0) * 0.26;
    sum += noise(at * 4.1 + 19.0) * 0.14 + noise(at * 8.3 + 31.0) * 0.07 + noise(at * 17.0 + 3.0) * 0.03;
    return sum;
}

// Heaped clouds, lit on the side the sun is on.
fn clouded(sky: vec3<f32>, direction: vec3<f32>) -> vec3<f32> {
    var color = sky;
    let high = smoothstep(0.0, 0.16, direction.y);
    if u.ground.w > 0.0 {
        let grid = direction.xz / (direction.y + 0.35) * 46.0;
        let cell = floor(grid);
        let star = hash(cell);
        let spot = 1.0 - smoothstep(0.0, 0.09 + star * 0.1, distance(fract(grid), vec2<f32>(0.3 + 0.4 * hash(cell + 3.0), 0.3 + 0.4 * hash(cell + 7.0))));
        color += vec3<f32>(0.9, 0.95, 1.0) * spot * step(0.86, star) * u.ground.w * high;
    }
    if u.horizon.w <= 0.0 || direction.y <= 0.0 {
        return color;
    }
    let at = direction.xz / (direction.y + 0.16) * 0.95 + vec2<f32>(u.eye.w * 0.004, u.eye.w * 0.0017);
    let floor_at = 0.72 - u.horizon.w * 0.42;
    let here = heap(at);
    let thick = smoothstep(floor_at, floor_at + 0.07, here);
    let toward = normalize(u.light_dir.xz + vec2<f32>(0.001));
    let shade = heap(at + toward * 0.14) - here;
    let deep = smoothstep(floor_at, floor_at + 0.3, here);
    let sun = max(dot(direction, u.light_dir.xyz), 0.0);
    let bright = mix(vec3<f32>(1.0), u.light_color.rgb, 0.55) * (1.02 + pow(sun, 6.0) * 0.5);
    let dim = mix(u.horizon.rgb, u.sky.rgb, 0.35) * 0.82 + 0.1 * u.light_color.rgb;
    let puff = mix(bright, dim, clamp(0.12 + shade * 3.2 + deep * 0.55, 0.0, 1.0));
    return mix(color, mix(puff, u.horizon.rgb, 1.0 - smoothstep(0.02, 0.3, direction.y)), thick * high);
}

struct SkyVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) index: u32) -> SkyVertex {
    let at = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0;
    return SkyVertex(vec4<f32>(at, 1.0, 1.0), at);
}

@fragment
fn fs_sky(in: SkyVertex) -> @location(0) vec4<f32> {
    let far = u.world_from_clip * vec4<f32>(in.at, 1.0, 1.0);
    let direction = normalize(far.xyz / far.w - u.eye.xyz);
    return vec4<f32>(clouded(sky_toward(direction), direction), 1.0);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let made = finish(in, normalize(in.world_normal));
    let flat_n = normalize(in.world_normal);
    let n = made.xyz;
    let glow = in.glow.x;
    let gloss = in.surface.y;
    let to_eye = normalize(u.eye.xyz - in.world);
    let power = select(0.0, exp2(2.0 + gloss * 7.0), gloss > 0.0);

    let ndotl = max(dot(n, u.light_dir.xyz), 0.0) * step(0.0, dot(flat_n, u.light_dir.xyz));
    let sun = u.light_color.rgb * u.light_color.a * ndotl * sunlit(in.world, flat_n);
    let lamps = lamplight(in.world, n, to_eye, power);
    let around = mix(u.ground.rgb, u.ambient.rgb, n.y * 0.5 + 0.5) * u.ambient.a;
    let shaded = underfoot(in.world, flat_n);
    let light = sun + (around + lamps.diffuse) * shaded;

    let head_on = max(dot(n, to_eye), 0.0);
    let edge = 1.0 - head_on;
    let bright = mix(light, vec3<f32>(1.0), min(glow, 1.0)) + max(glow - 1.0, 0.0);
    var lit = in.color.rgb * made.w * (bright + in.glow.y * edge * edge * edge);

    if gloss > 0.0 && glow < 1.0 {
        let metal = f32(is_metal(u32(in.surface.x + 0.5)));
        let tint = mix(vec3<f32>(1.0), in.color.rgb, metal);
        let slant = pow(edge, 5.0);
        let mirror = mix(0.04 + 0.4 * metal, 1.0, slant * gloss) * gloss;
        let back = reflect(-to_eye, n);
        let seen_there = mix(u.ground.rgb, u.ambient.rgb, smoothstep(-0.3, 0.5, back.y)) * u.ambient.a + lamps.diffuse * 0.5;
        let spots = sun * highlight(n, u.light_dir.xyz, to_eye, power) + lamps.shine;
        lit = lit * (1.0 - mirror * 0.6) + tint * (seen_there * shaded * mirror + spots * (0.05 + 0.5 * metal) * gloss);
    }
    if u.sky.w > 0.0 {
        let away = distance(u.eye.xyz, in.world);
        let faded = 1.0 - exp(-pow(away / u.sky.w, 1.5));
        lit = mix(lit, u.horizon.rgb, faded);
    }
    return vec4<f32>(lit, step(0.5, in.color.a));
}

@group(2) @binding(0) var world_depth: texture_depth_multisampled_2d;

fn waves(at: vec2<f32>, pixel: f32) -> f32 {
    let t = u.eye.w;
    let swell = noise(at * vec2<f32>(0.9, 1.6) + vec2<f32>(0.0, t * 0.22)) + noise(at * vec2<f32>(1.7, 2.6) - vec2<f32>(t * 0.3, t * 0.25));
    let ripple = noise(at * vec2<f32>(4.0, 7.0) + vec2<f32>(-t * 0.7, t * 0.5)) + noise(at * 9.0 - vec2<f32>(t * 0.5, t * 0.8));
    return swell * 0.045 + ripple * 0.009 * seen(0.12, pixel);
}

// Thin wandering lines, bright where waves gather the sun.
fn web(at: vec2<f32>) -> f32 {
    let t = u.eye.w;
    let a = noise(at * 1.9 + vec2<f32>(t * 0.3, -t * 0.34));
    let b = noise(at * 1.9 + vec2<f32>(17.0 - t * 0.26, t * 0.36));
    return smoothstep(0.86, 0.99, 1.0 - abs(a - b));
}

// Water you can see into. The bevel of its surface is how many meters it flows
// per second, toward +X.
@fragment
fn fs_water(in: VertexOutput) -> @location(0) vec4<f32> {
    if in.world_normal.y < 0.5 {
        discard;
    }
    let pixel = max(length(dpdx(in.world)), length(dpdy(in.world)));
    // Laid along world axes, so nothing jumps between two pieces of it.
    let flow = in.surface.z * u.eye.w;
    let place = in.world.xz - vec2<f32>(flow, 0.0);
    let apart = max(pixel, 0.03);
    let here = waves(place, pixel);
    let slope = vec2<f32>(waves(place + vec2<f32>(apart, 0.0), pixel) - here, waves(place + vec2<f32>(0.0, apart), pixel) - here) / apart;
    let n = normalize(vec3<f32>(-slope.x, 1.0, -slope.y));

    let to_eye = normalize(u.eye.xyz - in.world);
    let size = vec2<f32>(textureDimensions(world_depth));
    let depth = textureLoad(world_depth, vec2<i32>(in.clip_position.xy), 0);
    let clip = vec4<f32>(in.clip_position.xy / size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), depth, 1.0);
    let far = u.world_from_clip * clip;
    let bed = far.xyz / far.w;
    let through = distance(bed, in.world);

    let lit_here = sunlit(in.world, vec3<f32>(0.0, 1.0, 0.0));
    let sun = u.light_color.rgb * u.light_color.a * lit_here;
    let light = sun * max(u.light_dir.y, 0.0) + u.ambient.rgb * u.ambient.a + lamplight(in.world, n, to_eye, 0.0).diffuse;

    // The deeper you look into it, the more of its own color it has.
    let murk = 1.0 - exp(-through * 0.62);
    let body = in.color.rgb * light * 0.5;
    // Light dancing on the bottom, and white water around whatever stands in it.
    let dance = web(bed.xz - vec2<f32>(flow * 0.5, 0.0)) * exp(-through * 0.8) * smoothstep(0.05, 0.3, through);
    let runs = step(0.001, in.surface.z);
    let rough = noise(place * 6.0 + slope) * 0.6 + noise(place * 17.0) * 0.4;
    let foam = smoothstep(0.35, 0.65, rough + (1.0 - smoothstep(0.0, 0.3, through)) * 0.62 - 0.32) * (1.0 - smoothstep(0.1, 0.34, through)) * runs;
    let streak = smoothstep(0.62, 0.95, noise(place * vec2<f32>(0.5, 2.6) + 5.0)) * smoothstep(0.4, 0.75, noise(place * vec2<f32>(3.0, 11.0) + slope * 2.0)) * 0.24 * runs;

    let edge = 1.0 - max(dot(n, to_eye), 0.0);
    let mirror = 0.03 + 0.75 * pow(edge, 4.0);
    var back = reflect(-to_eye, n);
    back.y = abs(back.y);
    let bank = u.ground.rgb * u.ambient.a * 0.6;
    let seen_there = mix(bank, sky_toward(back), smoothstep(0.02, 0.45, back.y));
    let glints = sun * highlight(n, u.light_dir.xyz, to_eye, 260.0) * 0.12;

    let white = clamp(foam + streak, 0.0, 0.85);
    var color = body * murk + in.tint * sun * dance * 0.16 * (1.0 - murk);
    color = mix(color, in.tint * seen_there, mirror) + in.tint * glints;
    var cover = 1.0 - (1.0 - murk) * (1.0 - mirror);
    color = mix(color, in.tint * light * 0.85, white);
    cover = mix(cover, 1.0, white);
    if u.sky.w > 0.0 {
        let faded = 1.0 - exp(-pow(distance(u.eye.xyz, in.world) / u.sky.w, 1.5));
        color = mix(color, u.horizon.rgb * cover, faded);
    }
    return vec4<f32>(color, cover);
}
