/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The locations must match FilterInstance in filter.rs.
struct FilterInput {
    @location(0) clip_rect: vec4<f32>,
    @location(1) origin: vec2<i32>,
    @location(2) offset0: vec2<i32>,
    @location(3) offset1: vec2<i32>,
    @location(4) rect0: vec4<i32>,
    @location(5) rect1: vec4<i32>,
    @location(6) params: vec4<u32>,
    @location(7) values: vec4<f32>,
    @location(8) extra: vec4<f32>,
}

@group(0) @binding(0) var input0: texture_2d<f32>;
@group(0) @binding(1) var bilinear_sampler: sampler;
@group(1) @binding(0) var input1: texture_2d<f32>;
// The image entry point binds the image group at group 0.
@group(0) @binding(1) var image_mips: texture_2d<f32>;
@group(0) @binding(2) var linear_clamp: sampler;
@group(0) @binding(3) var linear_repeat_x: sampler;
@group(0) @binding(4) var linear_repeat_y: sampler;
@group(0) @binding(5) var linear_repeat_xy: sampler;
// The data of the list: color operations and the lattices of turbulence. The binding is the one of the gradient
// texture, whose bind group layout the passes share.
@group(2) @binding(2) var data: texture_2d<f32>;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) origin: vec2<i32>,
    @location(1) @interpolate(flat) offset0: vec2<i32>,
    @location(2) @interpolate(flat) offset1: vec2<i32>,
    @location(3) @interpolate(flat) rect0: vec4<i32>,
    @location(4) @interpolate(flat) rect1: vec4<i32>,
    @location(5) @interpolate(flat) params: vec4<u32>,
    @location(6) @interpolate(flat) values: vec4<f32>,
    @location(7) @interpolate(flat) extra: vec4<f32>,
}

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32, input: FilterInput) -> Varyings {
    var right = array<bool, 6>(false, true, false, false, true, true);
    var bottom = array<bool, 6>(false, false, true, true, false, true);
    let rect = input.clip_rect;
    let position = vec4<f32>(select(rect.x, rect.z, right[vertex]), select(rect.y, rect.w, bottom[vertex]), 0.0, 1.0);
    return Varyings(
        position,
        input.origin,
        input.offset0,
        input.offset1,
        input.rect0,
        input.rect1,
        input.params,
        input.values,
        input.extra,
    );
}

fn local_texel(varyings: Varyings) -> vec2<i32> {
    return vec2<i32>(floor(varyings.position.xy)) - varyings.origin;
}

fn load0(texel: vec2<i32>, rect: vec4<i32>) -> vec4<f32> {
    if any(texel < rect.xy) || any(texel >= rect.zw) {
        return vec4<f32>(0.0);
    }
    return textureLoad(input0, texel, 0);
}

fn load1(texel: vec2<i32>, rect: vec4<i32>) -> vec4<f32> {
    if any(texel < rect.xy) || any(texel >= rect.zw) {
        return vec4<f32>(0.0);
    }
    return textureLoad(input1, texel, 0);
}

// The texture of data is 2^10 = 1024 texels wide, as GRADIENT_TEXTURE_WIDTH in renderer.rs.
const DATA_WIDTH_BITS: u32 = 10u;

fn data_texel(index: u32) -> vec4<f32> {
    let width_mask = (1u << DATA_WIDTH_BITS) - 1u;
    return textureLoad(data, vec2<u32>(index & width_mask, index >> DATA_WIDTH_BITS), 0);
}

fn conversion_texel(index: u32) -> vec4<f32> {
    return data_texel(index);
}

@fragment
fn color_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let premultiplied = load0(local_texel(varyings) + varyings.offset0, varyings.rect0);
    return apply_colors(premultiplied, varyings.params.x);
}

@fragment
fn copy_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    return load0(local_texel(varyings) + varyings.offset0, varyings.rect0);
}

// The first input is the background, the second the foreground, as the destination and the source of the blend mode params.x, see blend.wgsl.
@fragment
fn blend_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let texel = local_texel(varyings);
    let background = load0(texel + varyings.offset0, varyings.rect0);
    let foreground = load1(texel + varyings.offset1, varyings.rect1);
    return composite(foreground, 1.0, 1.0, background, varyings.params.x);
}

// The arithmetic operator uses premultiplied colors. The result is clamped, and no channel exceeds the alpha.
@fragment
fn arithmetic_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let texel = local_texel(varyings);
    let i2 = load0(texel + varyings.offset0, varyings.rect0);
    let i1 = load1(texel + varyings.offset1, varyings.rect1);
    let k = varyings.values;
    let result = clamp(k.x * i1 * i2 + k.y * i1 + k.z * i2 + k.w, vec4<f32>(0.0), vec4<f32>(1.0));
    return vec4<f32>(min(result.rgb, vec3<f32>(result.a)), result.a);
}

// The minimum (erode) or the maximum (dilate) of each channel over params.y texels on either side along one axis:
// params.x is 1 for the vertical axis, params.z 1 to dilate. Transparent texels outside the rect take part.
@fragment
fn morphology_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let center = local_texel(varyings) + varyings.offset0;
    let step = select(vec2<i32>(1, 0), vec2<i32>(0, 1), varyings.params.x != 0u);
    let radius = i32(varyings.params.y);
    let dilate = varyings.params.z != 0u;
    var result = load0(center, varyings.rect0);
    for (var distance = 1; distance <= radius; distance++) {
        let a = load0(center + step * distance, varyings.rect0);
        let b = load0(center - step * distance, varyings.rect0);
        if dilate {
            result = max(result, max(a, b));
        } else {
            result = min(result, min(a, b));
        }
    }
    return result;
}

fn channel(color: vec4<f32>, index: u32) -> f32 {
    return color[index & 3u];
}

// The displacement map gives the channels without premultiplication. The first input gives the nearest texel at the displaced position.
@fragment
fn displacement_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let texel = local_texel(varyings);
    let map = load1(texel + varyings.offset1, varyings.rect1);
    var unpremultiplied = vec4<f32>(0.0);
    if map.a > 0.0 {
        unpremultiplied = vec4<f32>(map.rgb / map.a, map.a);
    }
    let shift = varyings.values.xy * (vec2<f32>(channel(unpremultiplied, varyings.params.x), channel(unpremultiplied, varyings.params.y)) - 0.5);
    let point = vec2<f32>(texel + varyings.offset0) + 0.5 + shift;
    return load0(vec2<i32>(floor(point)), varyings.rect0);
}

// The lattice holds the gradients of the red and green channels, then those of blue and alpha, then the lattice selector.
const LATTICE_SIZE: u32 = 256u;
const LATTICE_MASK: i32 = 255;
const PERLIN_N: f32 = 4096.0;

struct Stitch {
    width: i32,
    height: i32,
    wrap_x: i32,
    wrap_y: i32,
}

fn lattice(index: i32, first: u32) -> i32 {
    return i32(data_texel(first + 2u * (2u * LATTICE_SIZE + 2u) + u32(index)).x);
}

fn gradient(channel_index: u32, index: i32, first: u32) -> vec2<f32> {
    let texel = data_texel(first + (channel_index / 2u) * (2u * LATTICE_SIZE + 2u) + u32(index));
    return select(texel.xy, texel.zw, (channel_index & 1u) != 0u);
}

fn s_curve(t: f32) -> f32 {
    return t * t * (3.0 - 2.0 * t);
}

fn noise2(channel_index: u32, vector: vec2<f32>, stitching: bool, stitch: Stitch, first: u32) -> f32 {
    let t = vector + PERLIN_N;
    var b00 = i32(t.x);
    var b10 = b00 + 1;
    var b01 = i32(t.y);
    var b11 = b01 + 1;
    let r0 = t - floor(t);
    let r1 = r0 - 1.0;
    if stitching {
        if b00 >= stitch.wrap_x {
            b00 -= stitch.width;
        }
        if b10 >= stitch.wrap_x {
            b10 -= stitch.width;
        }
        if b01 >= stitch.wrap_y {
            b01 -= stitch.height;
        }
        if b11 >= stitch.wrap_y {
            b11 -= stitch.height;
        }
    }
    b00 &= LATTICE_MASK;
    b10 &= LATTICE_MASK;
    b01 &= LATTICE_MASK;
    b11 &= LATTICE_MASK;
    let i = lattice(b00, first);
    let j = lattice(b10, first);
    let c00 = lattice(i + b01, first);
    let c10 = lattice(j + b01, first);
    let c01 = lattice(i + b11, first);
    let c11 = lattice(j + b11, first);
    let sx = s_curve(r0.x);
    let sy = s_curve(r0.y);
    let u0 = dot(vec2<f32>(r0.x, r0.y), gradient(channel_index, c00, first));
    let v0 = dot(vec2<f32>(r1.x, r0.y), gradient(channel_index, c10, first));
    let a = mix(u0, v0, sx);
    let u1 = dot(vec2<f32>(r0.x, r1.y), gradient(channel_index, c01, first));
    let v1 = dot(vec2<f32>(r1.x, r1.y), gradient(channel_index, c11, first));
    let b = mix(u1, v1, sx);
    return mix(a, b, sy);
}

@fragment
fn turbulence_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let first = varyings.params.x;
    let octaves = varyings.params.y;
    let fractal = varyings.params.z != 0u;
    let stitching = varyings.params.w != 0u;
    let texel = vec2<f32>(local_texel(varyings));
    let map = varyings.extra;
    let point = vec2<f32>(map.x * texel.x + map.z * texel.y, map.y * texel.x + map.w * texel.y) + varyings.values.zw;
    var frequency = varyings.values.xy;
    var stitch = Stitch(varyings.rect0.x, varyings.rect0.z, varyings.rect0.y, varyings.rect0.w);
    var sum = vec4<f32>(0.0);
    var ratio = 1.0;
    for (var octave = 0u; octave < octaves; octave++) {
        let vector = point * frequency;
        // One call per channel, without a loop: FXC cannot compile a loop that writes a component of a vector at an index that the loop counts.
        let value = vec4<f32>(
            noise2(0u, vector, stitching, stitch, first),
            noise2(1u, vector, stitching, stitch, first),
            noise2(2u, vector, stitching, stitch, first),
            noise2(3u, vector, stitching, stitch, first),
        );
        sum += select(abs(value), value, fractal) / ratio;
        frequency *= 2.0;
        ratio *= 2.0;
        if stitching {
            stitch.width *= 2;
            stitch.wrap_x = 2 * stitch.wrap_x - i32(PERLIN_N);
            stitch.height *= 2;
            stitch.wrap_y = 2 * stitch.wrap_y - i32(PERLIN_N);
        }
    }
    var color = sum;
    if fractal {
        color = (sum + 1.0) / 2.0;
    }
    color = clamp(color, vec4<f32>(0.0), vec4<f32>(1.0));
    return vec4<f32>(color.rgb * color.a, color.a);
}

// Draws the texels of rect0 of the first input into a rect of filter space, as an image draw does: values holds the
// scale and the offset from a point of filter space to a point of the input. The input is placed at the origin of
// filter space, so offset0 gives the place of a texel of the target in filter space. params.x is 1 for a bilinear
// filter, or 2 more for a tiled image. The low 2 bits of params.y are the alpha type of the texture (0 premultiplied, 1 unpremultiplied, 2 opaque),
// and the bits above them the first texel of the data of the conversion of its color space plus 1, or 0 for sRGB.
// extra holds the edges of the rect from the origin, as (left, top, right, bottom), which are antialiased. With mip
// levels, params.z is the first level to read and params.w the bits of the weight of the next level. For a tiled
// image, params.z holds the signed length of the image in texels.
@fragment
fn image_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    // The part of the pixel inside the rect.
    let edges = varyings.extra;
    let pixel = vec2<f32>(local_texel(varyings));
    let covered = max(min(pixel + 1.0, edges.zw) - max(pixel, edges.xy), vec2<f32>(0.0));
    let coverage = covered.x * covered.y;
    if coverage <= 0.0 {
        discard;
    }
    let point = (vec2<f32>(local_texel(varyings) + varyings.offset0) + 0.5) * varyings.values.xy + varyings.values.zw;
    let rect = vec4<f32>(varyings.rect0);
    let alpha_type = varyings.params.y & 3u;
    let conversion = varyings.params.y >> 2u;
    let modes = vec2<u32>(CLAMP);
    let period = vec2<f32>(0.0);
    var color: vec4<f32>;
    if (varyings.params.x & 2u) != 0u {
        color = tiled_image_color(
            input0, point, vec4<i32>(rect), modes, alpha_type, bitcast<i32>(varyings.params.z),
            (varyings.params.x & 1u) != 0u,
        );
    } else if varyings.params.x != 0u {
        color = linear_color(
            input0, image_mips, point, rect, modes, period, alpha_type, varyings.params.z, bitcast<f32>(varyings.params.w),
        );
    } else {
        color = nearest_color(input0, point, rect, modes, period, alpha_type);
    }
    if conversion != 0u {
        // The conversion reads the color without premultiplication.
        if alpha_type != UNPREMULTIPLIED {
            color = vec4<f32>(select(vec3<f32>(0.0), color.rgb / color.a, color.a > 0.0), color.a);
        }
        let linear = source_to_linear(color.rgb, conversion - 1u);
        let srgb = select(linear_to_srgb(linear), linear, conversion_texel(conversion - 1u).w > 0.5);
        return color_in_target_range(vec4<f32>(srgb * color.a, color.a)) * coverage;
    }
    if alpha_type == UNPREMULTIPLIED {
        color = vec4<f32>(color.rgb * color.a, color.a);
    }
    return color * coverage;
}
