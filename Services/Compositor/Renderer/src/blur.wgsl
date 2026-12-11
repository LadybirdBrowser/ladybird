/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The locations must match BlurInstance in blur.rs.
struct BlurInput {
    @location(0) clip_rect: vec4<f32>,
    @location(1) origin: vec2<i32>,
    @location(2) offset: vec2<i32>,
    @location(3) source_rect: vec4<i32>,
    // Blur params hold the kernel, radius and axis. Prepare uses edge mode, alpha flag and scales. Output uses scales, tint and offset flags.
    @location(4) params: vec4<u32>,
    // Output: the premultiplied color of the tint. Prepare: the premultiplied color that the source is read over.
    @location(5) color: vec4<f32>,
    // Prepare: the source texels that hold the image, as (left, top, right, bottom). Outside them, it is transparent.
    // Output with a fractional offset: the first two components hold the fraction as floats.
    @location(6) texels: vec4<i32>,
}

// The edge modes of a prepare pass, as BlurEdge in blur.rs.
const TRANSPARENT: u32 = 0u;
const CLAMP: u32 = 1u;
const MIRROR: u32 = 2u;

// The texture of kernel weights is 2^8 = 256 texels wide, as KERNEL_TEXTURE_WIDTH in blur.rs.
const KERNEL_WIDTH_BITS: u32 = 8u;

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var bilinear_sampler: sampler;
// The weights of a kernel at the offsets 0 to radius, four to a texel. The binding is the one of the gradient texture,
// whose bind group layout the blur passes share.
@group(1) @binding(2) var kernel_texture: texture_2d<f32>;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) origin: vec2<i32>,
    @location(1) @interpolate(flat) offset: vec2<i32>,
    @location(2) @interpolate(flat) source_rect: vec4<i32>,
    @location(3) @interpolate(flat) params: vec4<u32>,
    @location(4) @interpolate(flat) color: vec4<f32>,
    @location(5) @interpolate(flat) texels: vec4<i32>,
}

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32, input: BlurInput) -> Varyings {
    var right = array<bool, 6>(false, true, false, false, true, true);
    var bottom = array<bool, 6>(false, false, true, true, false, true);
    let rect = input.clip_rect;
    let position = vec4<f32>(select(rect.x, rect.z, right[vertex]), select(rect.y, rect.w, bottom[vertex]), 0.0, 1.0);
    return Varyings(position, input.origin, input.offset, input.source_rect, input.params, input.color, input.texels);
}

fn source_position(varyings: Varyings) -> vec2<i32> {
    return vec2<i32>(floor(varyings.position.xy)) - varyings.origin + varyings.offset;
}

fn kernel_weights(index: u32) -> vec4<f32> {
    let width_mask = (1u << KERNEL_WIDTH_BITS) - 1u;
    return textureLoad(kernel_texture, vec2<u32>(index & width_mask, index >> KERNEL_WIDTH_BITS), 0);
}

override MASK: bool = false;

struct Axis {
    low: f32,
    high: f32,
    across: f32,
    texel: f32,
    vertical: bool,
}

// The slight increase keeps rounding from putting the point below its 1/256-texel sampler step.
const SAMPLE_NUDGE: f32 = 1.0 / 1024.0;

// Past the ends of the source rect, the taps read transparent texels. The sample at the edge uses only the weight of the tap inside it.
fn pair_value(point: f32, weight: f32, axis: Axis) -> vec4<f32> {
    let inside = clamp(point, axis.low, axis.high);
    let kept = weight * saturate(1.0 - abs(point - inside));
    let coordinate = (inside + SAMPLE_NUDGE) * axis.texel;
    let uv = select(vec2<f32>(coordinate, axis.across), vec2<f32>(axis.across, coordinate), axis.vertical);
    return textureSampleLevel(source, bilinear_sampler, uv, 0.0) * kept;
}

// Applies the kernel along one axis. Taps outside the source rect read transparent texels. The first texel of the
// kernel holds the weight of the center. Each texel after it holds two pairs of taps, see KernelTable in blur.rs: the
// weight of the pair, and the part of it that goes to its far tap, which is where the sample lies between the two.
@fragment
fn blur_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let center = source_position(varyings);
    let vertical = varyings.params.z != 0u;
    let rect = vec4<f32>(varyings.source_rect);
    let size = vec2<f32>(textureDimensions(source));
    let point = vec2<f32>(center) + 0.5;
    let axis = Axis(
        select(rect.x, rect.y, vertical) + 0.5,
        select(rect.z, rect.w, vertical) - 0.5,
        (select(point.y, point.x, vertical) + SAMPLE_NUDGE) / select(size.y, size.x, vertical),
        1.0 / select(size.x, size.y, vertical),
        vertical,
    );
    let along = select(point.x, point.y, vertical);
    let kernel = varyings.params.x;
    let pairs = (i32(varyings.params.y) + 1) / 2;
    var sum = load_in_region(source, center, varyings.source_rect) * kernel_weights(kernel).x;
    for (var pair = 0; pair < pairs; pair += 2) {
        let weights = kernel_weights(kernel + 1u + u32(pair / 2));
        let offsets = vec2<f32>(f32(2 * pair + 1), f32(2 * pair + 3)) + weights.yw;
        var value = pair_value(along + offsets.x, weights.x, axis) + pair_value(along - offsets.x, weights.x, axis);
        if pair + 1 < pairs {
            value += pair_value(along + offsets.y, weights.z, axis) + pair_value(along - offsets.y, weights.z, axis);
        }
        if MASK {
            sum.x += value.x;
        } else {
            sum += value;
        }
    }
    return sum;
}

// Maps a position on one axis into [start, start + size) as the mirror mode does: ... c b a | a b c ... .
fn mirrored(position: i32, start: i32, size: i32) -> i32 {
    let period = 2 * size;
    var offset = (position - start) % period;
    if offset < 0 {
        offset += period;
    }
    if offset >= size {
        offset = period - 1 - offset;
    }
    return start + offset;
}

fn edge_texel(position: vec2<i32>, rect: vec4<i32>, texels: vec4<i32>, mode: u32) -> vec4<f32> {
    var texel = position;
    if mode == CLAMP {
        texel = clamp(position, rect.xy, rect.zw - 1);
    } else if mode == MIRROR {
        let size = rect.zw - rect.xy;
        texel = vec2<i32>(mirrored(position.x, rect.x, size.x), mirrored(position.y, rect.y, size.y));
    }
    if any(texel < rect.xy) || any(texel >= rect.zw) {
        return vec4<f32>(0.0);
    }
    return load_in_region(source, texel, texels);
}

@fragment
fn prepare_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let scale = vec2<i32>(max(varyings.params.zw, vec2<u32>(1u)));
    let first = (vec2<i32>(floor(varyings.position.xy)) - varyings.origin) * scale + varyings.offset;
    var sum = vec4<f32>(0.0);
    for (var row = 0; row < scale.y; row++) {
        for (var column = 0; column < scale.x; column++) {
            sum += edge_texel(first + vec2<i32>(column, row), varyings.source_rect, varyings.texels, varyings.params.x);
        }
    }
    let color = sum / f32(scale.x * scale.y);
    if varyings.params.y != 0u {
        return vec4<f32>(color.a);
    }
    // The backdrop of a backdrop filter is read over its base color. Other passes give a transparent color.
    return color + varyings.color * (1.0 - color.a);
}

@fragment
fn output_fragment(varyings: Varyings) -> @location(0) vec4<f32> {
    let position = source_position(varyings);
    var point = vec2<f32>(position) + 0.5;
    if varyings.params.w != 0u {
        point -= bitcast<vec2<f32>>(varyings.texels.xy);
        let region = varyings.source_rect;
        let low = vec2<f32>(region.xy) + 0.5;
        let high = vec2<f32>(region.zw) - 0.5;
        let texel = point / vec2<f32>(varyings.params.xy) + vec2<f32>(region.xy);
        let value = textureSampleLevel(source, bilinear_sampler, clamp(texel, low, high) / vec2<f32>(textureDimensions(source)), 0.0);
        return varyings.color * value.r;
    }
    let value = read_region(source, bilinear_sampler, point, varyings.source_rect, varyings.params.xy);
    if varyings.params.z != 0u {
        return varyings.color * value.r;
    }
    return value;
}
