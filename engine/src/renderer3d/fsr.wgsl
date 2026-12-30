// AMD FidelityFX Super Resolution 1 (EASU and RCAS), ported from ffx_fsr1.h.
//
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

const RCAS_LIMIT: f32 = 0.1875;
const RCAS_SHARPNESS: f32 = 0.87;

// Both filters expect a picture encoded for the eye. The square root is close.
fn fsr_load(at: vec2<i32>) -> vec3<f32> {
    let last = vec2<i32>(textureDimensions(picture)) - 1;
    return sqrt(textureLoad(picture, clamp(at, vec2<i32>(0), last), 0).rgb);
}

fn fsr_luma(color: vec3<f32>) -> f32 {
    return color.b * 0.5 + (color.r * 0.5 + color.g);
}

// The gradient's direction in xy and how much of an edge it is in z.
fn easu_edge(share: f32, up: f32, left: f32, here: f32, right: f32, down: f32) -> vec3<f32> {
    let across = right - left;
    let along = down - up;
    let steepest_x = max(max(abs(right - here), abs(here - left)), 0.00001);
    let steepest_y = max(max(abs(down - here), abs(here - up)), 0.00001);
    let x = clamp(abs(across) / steepest_x, 0.0, 1.0);
    let y = clamp(abs(along) / steepest_y, 0.0, 1.0);
    return vec3<f32>(across, along, x * x + y * y) * share;
}

struct Kernel {
    dir:  vec2<f32>,
    len:  vec2<f32>,
    lobe: f32,
    clip: f32,
};

fn easu_tap(off: vec2<f32>, kernel: Kernel, color: vec3<f32>) -> vec4<f32> {
    let turned = vec2<f32>(dot(off, kernel.dir), dot(off, vec2<f32>(-kernel.dir.y, kernel.dir.x)));
    let v = turned * kernel.len;
    let d2 = min(dot(v, v), kernel.clip);
    let base = 0.4 * d2 - 1.0;
    let window = kernel.lobe * d2 - 1.0;
    let weight = (1.5625 * base * base - 0.5625) * window * window;
    return vec4<f32>(color * weight, weight);
}

@fragment
fn fs_easu(in: Corner) -> @location(0) vec4<f32> {
    let place = in.at * vec2<f32>(textureDimensions(picture)) - 0.5;
    let base = floor(place);
    let p = place - base;
    let at = vec2<i32>(base);

    let b = fsr_load(at + vec2<i32>(0, -1));
    let c = fsr_load(at + vec2<i32>(1, -1));
    let e = fsr_load(at + vec2<i32>(-1, 0));
    let f = fsr_load(at);
    let g = fsr_load(at + vec2<i32>(1, 0));
    let h = fsr_load(at + vec2<i32>(2, 0));
    let i = fsr_load(at + vec2<i32>(-1, 1));
    let j = fsr_load(at + vec2<i32>(0, 1));
    let k = fsr_load(at + vec2<i32>(1, 1));
    let l = fsr_load(at + vec2<i32>(2, 1));
    let n = fsr_load(at + vec2<i32>(0, 2));
    let o = fsr_load(at + vec2<i32>(1, 2));
    let fl = fsr_luma(f);
    let gl = fsr_luma(g);
    let jl = fsr_luma(j);
    let kl = fsr_luma(k);

    let edge = easu_edge((1.0 - p.x) * (1.0 - p.y), fsr_luma(b), fsr_luma(e), fl, gl, jl)
        + easu_edge(p.x * (1.0 - p.y), fsr_luma(c), fl, gl, fsr_luma(h), kl)
        + easu_edge((1.0 - p.x) * p.y, fl, fsr_luma(i), jl, kl, fsr_luma(n))
        + easu_edge(p.x * p.y, gl, jl, kl, fsr_luma(l), fsr_luma(o));

    let steep = dot(edge.xy, edge.xy);
    var kernel: Kernel;
    kernel.dir = vec2<f32>(1.0, 0.0);
    if steep >= 1.0 / 32768.0 {
        kernel.dir = edge.xy * inverseSqrt(steep);
    }
    let much = edge.z * 0.5 * edge.z * 0.5;
    let stretch = 1.0 / max(abs(kernel.dir.x), abs(kernel.dir.y));
    kernel.len = vec2<f32>(1.0 + (stretch - 1.0) * much, 1.0 - 0.5 * much);
    kernel.lobe = 0.5 - 0.29 * much;
    kernel.clip = 1.0 / kernel.lobe;

    let sum = easu_tap(vec2<f32>(0.0, -1.0) - p, kernel, b)
        + easu_tap(vec2<f32>(1.0, -1.0) - p, kernel, c)
        + easu_tap(vec2<f32>(-1.0, 1.0) - p, kernel, i)
        + easu_tap(vec2<f32>(0.0, 1.0) - p, kernel, j)
        + easu_tap(-p, kernel, f)
        + easu_tap(vec2<f32>(-1.0, 0.0) - p, kernel, e)
        + easu_tap(vec2<f32>(1.0, 1.0) - p, kernel, k)
        + easu_tap(vec2<f32>(2.0, 1.0) - p, kernel, l)
        + easu_tap(vec2<f32>(2.0, 0.0) - p, kernel, h)
        + easu_tap(vec2<f32>(1.0, 0.0) - p, kernel, g)
        + easu_tap(vec2<f32>(1.0, 2.0) - p, kernel, o)
        + easu_tap(vec2<f32>(0.0, 2.0) - p, kernel, n);
    let color = clamp(sum.rgb / sum.w, min(min(f, g), min(j, k)), max(max(f, g), max(j, k)));
    return vec4<f32>(color * color, 1.0);
}

@fragment
fn fs_rcas(in: Corner) -> @location(0) vec4<f32> {
    // Not `in.clip`, which counts from the window's corner, not the picture's.
    let at = vec2<i32>(in.at * vec2<f32>(textureDimensions(picture)));
    let b = fsr_load(at + vec2<i32>(0, -1));
    let d = fsr_load(at + vec2<i32>(-1, 0));
    let e = fsr_load(at);
    let f = fsr_load(at + vec2<i32>(1, 0));
    let h = fsr_load(at + vec2<i32>(0, 1));
    let low = min(min(b, d), min(f, h));
    let high = max(max(b, d), max(f, h));
    let from_low = min(low, e) / max(4.0 * high, vec3<f32>(0.00001));
    let from_high = (1.0 - max(high, e)) / min(4.0 * low - 4.0, vec3<f32>(-0.00001));
    let lobes = max(-from_low, from_high);
    let lobe = max(-RCAS_LIMIT, min(max(lobes.r, max(lobes.g, lobes.b)), 0.0)) * RCAS_SHARPNESS;
    let color = clamp((lobe * (b + d + f + h) + e) / (4.0 * lobe + 1.0), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(color * color, 1.0);
}
