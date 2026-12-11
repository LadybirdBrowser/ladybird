/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The caller declares the linear samplers.

// A point within this distance past a texel boundary counts as on it. A tie takes the texel before the boundary.
const NEAREST_TIE_MARGIN: f32 = 1.0 / 1024.0;

fn nearest_index(point: f32) -> i32 {
    return i32(ceil(point - NEAREST_TIE_MARGIN)) - 1;
}

fn nearest_indices(point: vec2<f32>) -> vec2<i32> {
    return vec2<i32>(ceil(point - NEAREST_TIE_MARGIN)) - 1;
}

// The modes of an axis. CLAMP positions are in texels of the texture, the other positions in texels of the copy at
// the tile.
const CLAMP: u32 = 0u;
const REPEAT: u32 = 1u;
const REPEAT_WITH_GAPS: u32 = 2u;
const DECAL: u32 = 3u;

const UNPREMULTIPLIED: u32 = 1u;
const OPAQUE: u32 = 2u;

override SIMPLE_ONLY: bool = false;

fn with_texture_alpha(color: vec4<f32>, alpha_type: u32) -> vec4<f32> {
    return vec4<f32>(color.rgb, select(color.a, 1.0, alpha_type == OPAQUE));
}

fn wrap_point(point: f32, period: f32) -> f32 {
    return point - period * floor(point / period);
}

// A nearest tap can read the copy on the other side of a seam. A negative index means it reads a gap.
fn nearest_axis(point: f32, mode: u32, start: i32, end: i32, period: f32) -> i32 {
    if mode == CLAMP {
        return clamp(nearest_index(point), start, end - 1);
    }
    let size = end - start;
    let copy_period = select(period, f32(size), mode == REPEAT);
    var at = point;
    if mode != DECAL {
        at = wrap_point(at, copy_period);
    }
    var index = nearest_index(at);
    if mode != DECAL && (index < 0 || index >= size) {
        let center = f32(index) + 0.5 + select(-copy_period, copy_period, index < 0);
        index = i32(floor(center));
    }
    return select(-1, start + index, index >= 0 && index < size);
}

fn nearest_color(
    image: texture_2d<f32>, point: vec2<f32>, source: vec4<f32>, modes: vec2<u32>, period: vec2<f32>, alpha_type: u32,
) -> vec4<f32> {
    let first = vec2<i32>(source.xy);
    let end = vec2<i32>(source.zw);
    var texel = clamp(nearest_indices(point), first, end - 1);
    if !SIMPLE_ONLY {
        if any(modes != vec2<u32>(CLAMP)) {
            texel = vec2<i32>(
                nearest_axis(point.x, modes.x, first.x, end.x, period.x),
                nearest_axis(point.y, modes.y, first.y, end.y, period.y),
            );
            if any(texel < vec2<i32>(0)) {
                return vec4<f32>(0.0);
            }
        }
    }
    return with_texture_alpha(textureLoad(image, texel, 0), alpha_type);
}

// Strips along one axis are packed in consecutive rows or columns of the texture.
fn tiled_image_size(size: vec2<i32>, length: i32) -> vec2<i32> {
    if length > 0 {
        return vec2<i32>(length, size.y / ((length + size.x - 1) / size.x));
    }
    return vec2<i32>(size.x / ((-length + size.y - 1) / size.y), -length);
}

fn tiled_texel(image: texture_2d<f32>, texel: vec2<i32>, size: vec2<i32>, length: i32, alpha_type: u32) -> vec4<f32> {
    let physical = vec2<i32>(textureDimensions(image));
    var at: vec2<i32>;
    if length > 0 {
        at = vec2<i32>(texel.x % physical.x, texel.y + (texel.x / physical.x) * size.y);
    } else {
        at = vec2<i32>(texel.x + (texel.y / physical.y) * size.x, texel.y % physical.y);
    }
    return with_texture_alpha(textureLoad(image, at, 0), alpha_type);
}

fn tiled_tap(texel: vec2<i32>, source: vec4<i32>, repeat: vec2<bool>) -> vec2<i32> {
    let extent = source.zw - source.xy;
    let wrapped = source.xy + (((texel - source.xy) % extent) + extent) % extent;
    return select(clamp(texel, source.xy, source.zw - 1), wrapped, repeat);
}

fn tiled_image_color(
    image: texture_2d<f32>, point: vec2<f32>, source: vec4<i32>, modes: vec2<u32>,
    alpha_type: u32, length: i32, bilinear: bool,
) -> vec4<f32> {
    let size = tiled_image_size(vec2<i32>(textureDimensions(image)), length);
    let extent = vec2<f32>(source.zw - source.xy);
    let first = vec2<f32>(source.xy);
    let local = point - first;
    let repeat = modes == vec2<u32>(REPEAT);
    let wrapped = local - extent * floor(local / extent);
    let at = select(local, wrapped, repeat) + first;
    let distance = min(local, extent - local);
    if !bilinear {
        if any((modes == vec2<u32>(DECAL)) & (distance < vec2<f32>(0.0))) {
            return vec4<f32>(0.0);
        }
        let texel = select(vec2<i32>(floor(at)), nearest_indices(at), modes == vec2<u32>(CLAMP));
        return tiled_texel(image, tiled_tap(texel, source, repeat), size, length, alpha_type);
    }
    let clamped = clamp(at, first + 0.5, vec2<f32>(source.zw) - 0.5);
    let sample_point = select(clamped, at, repeat) - 0.5;
    let tap = vec2<i32>(floor(sample_point));
    let weight = fract(sample_point);
    let c00 = tiled_texel(image, tiled_tap(tap, source, repeat), size, length, alpha_type);
    let c10 = tiled_texel(image, tiled_tap(tap + vec2<i32>(1, 0), source, repeat), size, length, alpha_type);
    let c01 = tiled_texel(image, tiled_tap(tap + vec2<i32>(0, 1), source, repeat), size, length, alpha_type);
    let c11 = tiled_texel(image, tiled_tap(tap + vec2<i32>(1, 1), source, repeat), size, length, alpha_type);
    let fade = select(vec2<f32>(1.0), clamp(distance + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)), modes == vec2<u32>(DECAL));
    return mix(mix(c00, c10, weight.x), mix(c01, c11, weight.x), weight.y) * (fade.x * fade.y);
}

fn linear_sample(image: texture_2d<f32>, uv: vec2<f32>, level: f32, repeat: vec2<bool>) -> vec4<f32> {
    if !SIMPLE_ONLY {
        if all(repeat) {
            return textureSampleLevel(image, linear_repeat_xy, uv, level);
        }
        if repeat.x {
            return textureSampleLevel(image, linear_repeat_x, uv, level);
        }
        if repeat.y {
            return textureSampleLevel(image, linear_repeat_y, uv, level);
        }
    }
    return textureSampleLevel(image, linear_clamp, uv, level);
}

fn linear_axis(point: f32, mode: u32, size: f32, period: f32) -> f32 {
    if mode == REPEAT {
        return wrap_point(point, size);
    }
    if mode == REPEAT_WITH_GAPS {
        let at = wrap_point(point, period);
        return select(at, at - period, at > (size + period) * 0.5);
    }
    return point;
}

// The coverage of a copy falls from 1 to 0 over one texel of the sampled level.
fn edge_coverage(distance: vec2<f32>, size: vec2<f32>, fades: vec2<bool>) -> f32 {
    let coverage = select(vec2<f32>(1.0), clamp(distance * size + 0.5, vec2<f32>(0.0), vec2<f32>(1.0)), fades);
    return coverage.x * coverage.y;
}

fn linear_color(
    image: texture_2d<f32>, mips: texture_2d<f32>, point: vec2<f32>, source: vec4<f32>, modes: vec2<u32>,
    period: vec2<f32>, alpha_type: u32, level: u32, weight: f32,
) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(image));
    let first = source.xy;
    let end = source.zw;
    var at = point;
    var repeat = vec2<bool>(false);
    var fades = vec2<bool>(false);
    var distance = vec2<f32>(0.0);
    if !SIMPLE_ONLY {
        if any(modes != vec2<u32>(CLAMP)) {
            let extent = end - first;
            let local = vec2<f32>(
                linear_axis(point.x, modes.x, extent.x, period.x),
                linear_axis(point.y, modes.y, extent.y, period.y),
            );
            at = local + select(first, vec2<f32>(0.0), modes == vec2<u32>(CLAMP));
            if all(first == vec2<f32>(0.0)) && all(end == size) {
                repeat = modes == vec2<u32>(REPEAT);
            }
            fades = modes >= vec2<u32>(REPEAT_WITH_GAPS);
            distance = min(local, extent - local) / size;
        }
    }

    var base = vec4<f32>(0.0);
    if level == 0u {
        let clamped = clamp(at, first + 0.5, end - 0.5);
        let uv = select(clamped, at, repeat) / size;
        base = with_texture_alpha(linear_sample(image, uv, 0.0, repeat), alpha_type);
        if !SIMPLE_ONLY && any(fades) {
            base *= edge_coverage(distance, size, fades);
        }
        if weight == 0.0 {
            return base;
        }
    }

    // The mip levels cover the whole texture. The sampler clamps each level to its own edge texel centers.
    let first_mip = max(level, 1u) - 1u;
    var mip_weight = select(weight, 0.0, level == 0u);
    var coverage = 1.0;
    if !SIMPLE_ONLY && any(fades) {
        coverage = edge_coverage(distance, vec2<f32>(textureDimensions(mips, first_mip)), fades);
        if mip_weight > 0.0 {
            let next = edge_coverage(distance, vec2<f32>(textureDimensions(mips, first_mip + 1u)), fades);
            let covered_weight = mip_weight * next;
            coverage = mix(coverage, next, mip_weight);
            mip_weight = covered_weight / select(1.0, coverage, coverage > 0.0);
        }
    }
    let mip = with_texture_alpha(
        linear_sample(mips, at / size, f32(first_mip) + mip_weight, repeat), alpha_type,
    ) * coverage;
    if level == 0u {
        return mix(base, mip, weight);
    }
    return mip;
}
