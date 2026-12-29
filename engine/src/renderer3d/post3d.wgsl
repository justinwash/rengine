struct Look {
    bloom:      f32,
    bloom_from: f32,
    soft:       f32,
    saturation: f32,
};

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var haze: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;
@group(0) @binding(3) var<uniform> look: Look;

struct Corner {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
};

@vertex
fn vs_cover(@builtin(vertex_index) index: u32) -> Corner {
    let at = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var out: Corner;
    out.clip = vec4<f32>(at * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.at = at;
    return out;
}

fn spread(at: vec2<f32>, reach: f32) -> vec3<f32> {
    let step = reach / vec2<f32>(textureDimensions(picture));
    var sum = textureSampleLevel(picture, smooth_sampler, at, 0.0).rgb * 4.0;
    for (var i = 0; i < 4; i++) {
        let side = vec2<f32>(f32(i & 1) * 2.0 - 1.0, f32(i >> 1u) * 2.0 - 1.0);
        sum += textureSampleLevel(picture, smooth_sampler, at + side * step, 0.0).rgb * 2.0;
        let straight = select(vec2<f32>(0.0, side.x), vec2<f32>(side.x, 0.0), i > 1) * 2.0;
        sum += textureSampleLevel(picture, smooth_sampler, at + straight * step, 0.0).rgb;
    }
    return sum / 16.0;
}

@fragment
fn fs_bright(in: Corner) -> @location(0) vec4<f32> {
    let color = min(spread(in.at, 1.0), vec3<f32>(16.0));
    let brightest = max(color.r, max(color.g, color.b));
    let over = max(brightest - look.bloom_from, 0.0) / max(brightest, 0.0001);
    return vec4<f32>(color * over, 1.0);
}

@fragment
fn fs_shrink(in: Corner) -> @location(0) vec4<f32> {
    return vec4<f32>(spread(in.at, 1.0), 1.0);
}

@fragment
fn fs_grow(in: Corner) -> @location(0) vec4<f32> {
    return vec4<f32>(spread(in.at, 1.0), 1.0);
}

const KNEE: f32 = 0.7;

@fragment
fn fs_finish(in: Corner) -> @location(0) vec4<f32> {
    let seen = textureLoad(picture, vec2<i32>(in.clip.xy), 0);
    var color = seen.rgb;
    if look.bloom > 0.0 {
        color += textureSampleLevel(haze, smooth_sampler, in.at, 0.0).rgb * look.bloom;
    }
    let gray = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    color = max(mix(vec3<f32>(gray), color, look.saturation), vec3<f32>(0.0));
    let brightest = max(color.r, max(color.g, color.b));
    if look.soft > 0.0 && brightest > KNEE {
        let over = (brightest - KNEE) / (1.0 - KNEE);
        let held = KNEE + (1.0 - KNEE) * (1.0 - exp(-over));
        let paler = 1.0 - exp(-max(brightest - 1.5, 0.0) * 0.12);
        color = mix(color * held / brightest, vec3<f32>(held), paler);
    }
    return vec4<f32>(color, seen.a);
}
