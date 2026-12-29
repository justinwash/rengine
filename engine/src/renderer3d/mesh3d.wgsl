struct Lamp {
    position: vec4<f32>,
    half:     vec4<f32>,
    color:    vec4<f32>,
};

struct Uniforms {
    view_proj:   mat4x4<f32>,
    shadow_proj: mat4x4<f32>,
    light_dir:   vec4<f32>,
    light_color: vec4<f32>,
    ambient:     vec4<f32>,
    ground:      vec4<f32>,
    settings:    vec4<f32>,
    eye:         vec4<f32>,
    lamps:       array<Lamp, 32>,
    foot_shadows: array<vec4<f32>, 8>,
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
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0)       world_normal:  vec3<f32>,
    @location(1)       color:         vec4<f32>,
    @location(2)       world:         vec3<f32>,
    @location(3)       glow:          vec2<f32>,
};

fn placed(in: VertexInput) -> vec4<f32> {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    return model * vec4<f32>(in.position, 1.0);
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
    out.glow          = in.glow;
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

fn lamplight(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < u32(u.settings.z); i++) {
        let lamp = u.lamps[i];
        let to = lamp.position.xyz - world;
        let past = abs(to) - lamp.half.xyz;
        let inside = 1.0 - smoothstep(0.0, lamp.half.w, max(past.x, max(past.y, past.z)));
        if inside <= 0.0 {
            continue;
        }
        let distance = length(to);
        let facing = dot(n, to / max(distance, 0.001)) * 0.6 + 0.4;
        let spread = distance / lamp.position.w;
        sum += lamp.color.rgb * lamp.color.a * inside * max(facing, 0.0) / (1.0 + spread * spread);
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

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let ndotl = max(dot(n, u.light_dir.xyz), 0.0);
    let diffuse = u.light_color.rgb * u.light_color.a * ndotl * sunlit(in.world, n);
    let ambient = mix(u.ground.rgb, u.ambient.rgb, n.y * 0.5 + 0.5) * u.ambient.a;
    let light = diffuse + (ambient + lamplight(in.world, n)) * underfoot(in.world, n);
    let glow = in.glow.x;
    let shine = mix(light, vec3<f32>(1.0), min(glow, 1.0)) + max(glow - 1.0, 0.0);
    let edge = 1.0 - max(dot(n, normalize(u.eye.xyz - in.world)), 0.0);
    let lit = in.color.rgb * (shine + in.glow.y * edge * edge * edge);
    return vec4<f32>(lit, in.color.a);
}
