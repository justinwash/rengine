struct Uniforms {
    view_proj:   mat4x4<f32>,
    light_dir:   vec4<f32>,
    light_color: vec4<f32>,
    ambient:     vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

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
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0)       world_normal:  vec3<f32>,
    @location(1)       color:         vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    out.clip_position = u.view_proj * model * vec4<f32>(in.position, 1.0);
    let q = in.rotation;
    let turn = 2.0 * cross(q.xyz, in.normal);
    out.world_normal = in.normal + q.w * turn + cross(q.xyz, turn);
    out.color         = in.color * in.tint;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let ndotl = max(dot(n, u.light_dir.xyz), 0.0);
    let diffuse = u.light_color.rgb * u.light_color.a * ndotl;
    let ambient = u.ambient.rgb * u.ambient.a;
    let lit = in.color.rgb * (diffuse + ambient);
    return vec4<f32>(lit, in.color.a);
}
