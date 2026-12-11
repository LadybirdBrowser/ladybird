/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The locations must match ImageInstance in image.rs.
struct ImageInput {
    @location(0) to_clip_x: vec3<f32>,
    @location(1) to_clip_y: vec3<f32>,
    @location(2) to_clip_w: vec3<f32>,
    @location(3) to_local_x: vec3<f32>,
    @location(4) to_local_y: vec3<f32>,
    @location(5) to_local_w: vec3<f32>,
    @location(6) to_texel: vec4<f32>,
    @location(7) quad: vec4<f32>,
    @location(8) shape: vec4<f32>,
    @location(9) source: vec4<f32>,
    @location(10) clip: vec4<f32>,
    @location(11) clip_radii_x: vec4<f32>,
    @location(12) clip_radii_y: vec4<f32>,
    @location(13) sampling: vec4<f32>,
    @location(14) flags: u32,
    @location(15) draw_clip: u32,
}

const BILINEAR: u32 = 1u;
const MIPMAPS: u32 = 2u;
const ALPHA_SHIFT: u32 = 2u;
const ANTIALIAS: u32 = 16u;
const CLIP: u32 = 32u;
const MODE_SHIFT: u32 = 6u;
const ERASE: u32 = 1024u;
// The bits of the flags above this hold the first texel of the data of the conversion in the data texture, plus 1, see
// images_converted.wgsl. image.rs has the same value.
const CONVERSION_SHIFT: u32 = 12u;
@group(1) @binding(0) var base_level: texture_2d<f32>;
// Mip levels 1 and on of the texture, as its levels 0 and on. A texture without them binds its base level here, which no draw then reads.
@group(1) @binding(1) var mip_levels: texture_2d<f32>;
@group(1) @binding(2) var linear_clamp: sampler;
@group(1) @binding(3) var linear_repeat_x: sampler;
@group(1) @binding(4) var linear_repeat_y: sampler;
@group(1) @binding(5) var linear_repeat_xy: sampler;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) to_local_x: vec3<f32>,
    @location(1) @interpolate(flat) to_local_y: vec3<f32>,
    @location(2) @interpolate(flat) to_local_w: vec3<f32>,
    @location(3) @interpolate(flat) shape: vec4<f32>,
    @location(4) @interpolate(flat) source: vec4<f32>,
    @location(5) @interpolate(flat) clip: vec4<f32>,
    @location(6) @interpolate(flat) clip_radii_x: vec4<f32>,
    @location(7) @interpolate(flat) clip_radii_y: vec4<f32>,
    @location(8) @interpolate(flat) sampling: vec4<f32>,
    @location(9) @interpolate(flat) flags: u32,
    @location(10) @interpolate(flat) draw_clip: u32,
    // Rows of the map from a target pixel position (x, y, 1) to a point in texel space in homogeneous form, with
    // to_local_w. Under a map without perspective, the third row is (0, 0, 1).
    @location(11) @interpolate(flat) texel_x: vec3<f32>,
    @location(12) @interpolate(flat) texel_y: vec3<f32>,
    @location(13) @interpolate(flat) clip_rows: vec4<f32>,
    @location(14) @interpolate(flat) clip_columns: vec4<f32>,
}

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32, instance: ImageInput) -> Varyings {
    var right = array<bool, 6>(false, true, false, false, true, true);
    var bottom = array<bool, 6>(false, false, true, true, false, true);
    let quad = instance.quad;
    let point = vec3<f32>(select(quad.x, quad.z, right[vertex]), select(quad.y, quad.w, bottom[vertex]), 1.0);
    let clip = vec3<f32>(
        dot(instance.to_clip_x, point),
        dot(instance.to_clip_y, point),
        dot(instance.to_clip_w, point),
    );
    let boxes = clip_boxes(instance.draw_clip);
    return Varyings(
        vec4<f32>(clip.x, clip.y, 0.0, clip.z),
        instance.to_local_x,
        instance.to_local_y,
        instance.to_local_w,
        instance.shape,
        instance.source,
        instance.clip,
        instance.clip_radii_x,
        instance.clip_radii_y,
        instance.sampling,
        instance.flags,
        instance.draw_clip,
        instance.to_texel.x * instance.to_local_x + instance.to_texel.z * instance.to_local_w,
        instance.to_texel.y * instance.to_local_y + instance.to_texel.w * instance.to_local_w,
        boxes.rows,
        boxes.columns,
    );
}

fn image_coverage(varyings: Varyings, draw_clip: u32) -> f32 {
    let flags = varyings.flags;
    let to_local_rows = array<vec3<f32>, 3>(varyings.to_local_x, varyings.to_local_y, varyings.to_local_w);
    // The vertex stage read the boxes of `draw_clip` only where it is the clip of the varyings.
    var coverage: f32;
    if draw_clip == varyings.draw_clip {
        let boxes = ClipBoxes(varyings.clip_rows, varyings.clip_columns);
        coverage = boxed_clip_coverage(draw_clip, boxes, varyings.position.xy);
    } else {
        coverage = clip_coverage(draw_clip, varyings.position.xy);
    }
    if coverage <= 0.0 {
        discard;
    }
    if SIMPLE_ONLY {
        // The map keeps the axes, so aligned_coverage() gives the value that fill_coverage() gives.
        if (flags & ANTIALIAS) != 0u {
            let shape = Shape(to_local_rows, varyings.shape, vec4<f32>(0.0), vec4<f32>(0.0));
            coverage *= aligned_coverage(shape, varyings.position.xy);
        }
        if coverage <= 0.0 {
            discard;
        }
        return coverage;
    }
    if (flags & ANTIALIAS) != 0u {
        let shape = Shape(to_local_rows, varyings.shape, vec4<f32>(0.0), vec4<f32>(0.0));
        coverage *= fill_coverage(shape, varyings.position.xy);
    }
    if (flags & CLIP) != 0u {
        let clip = Shape(to_local_rows, varyings.clip, varyings.clip_radii_x, varyings.clip_radii_y);
        coverage *= fill_coverage(clip, varyings.position.xy);
    }
    if coverage <= 0.0 {
        discard;
    }
    return coverage;
}

@fragment
fn fragment_main(input: Varyings) -> @location(0) vec4<f32> {
    var varyings = input;
    varyings.position = in_target(input.position);
    let coverage = image_coverage(varyings, varyings.draw_clip);
    if !SIMPLE_ONLY && (varyings.flags & ERASE) != 0u {
        return vec4<f32>(coverage);
    }
    return image_color(varyings) * coverage;
}

fn axis_modes(flags: u32) -> vec2<u32> {
    return (vec2<u32>(flags) >> vec2<u32>(MODE_SHIFT, MODE_SHIFT + 2u)) & vec2<u32>(3u);
}

fn filtered_color(varyings: Varyings) -> vec4<f32> {
    let flags = varyings.flags;
    let pixel = vec3<f32>(varyings.position.xy, 1.0);
    let w = select(dot(varyings.to_local_w, pixel), 1.0, SIMPLE_ONLY);
    let point = vec2<f32>(dot(varyings.texel_x, pixel), dot(varyings.texel_y, pixel)) / w;
    let modes = axis_modes(flags);
    let alpha_type = (flags >> ALPHA_SHIFT) & 3u;
    if (flags & BILINEAR) == 0u {
        return nearest_color(base_level, point, varyings.source, modes, varyings.sampling.xy, alpha_type);
    }
    var taps = Taps(1u, vec2<f32>(0.0), 0u, 0.0);
    if (flags & MIPMAPS) != 0u {
        taps.level = u32(varyings.sampling.z) % OPACITY_STEP;
        taps.weight = varyings.sampling.w;
        if !SIMPLE_ONLY && any(varyings.to_local_w.xy != vec2<f32>(0.0)) {
            taps = footprint_taps(varyings, point, w, taps.level);
        }
    }
    // Keep one call site for the sampling code, which the driver can inline.
    var color = vec4<f32>(0.0);
    for (var tap = 0u; tap < taps.count; tap++) {
        let at = point + taps.span * ((f32(tap) + 0.5) / f32(taps.count) - 0.5);
        color += linear_color(
            base_level, mip_levels, at, varyings.source, modes, varyings.sampling.xy, alpha_type, taps.level, taps.weight,
        );
    }
    return color / f32(taps.count);
}

// The taps of the filter at a pixel: `count` taps over `span` in texel space, centered on the point, each from level
// `level`, mixed with the next level by `weight`.
struct Taps {
    count: u32,
    span: vec2<f32>,
    level: u32,
    weight: f32,
}

const MOST_TAPS: u32 = 8u;

// The taps lie along the longer axis of the footprint. The mip level depends on the span in source texels per tap.
fn footprint_taps(varyings: Varyings, point: vec2<f32>, w: f32, deepest: u32) -> Taps {
    let along_x = (vec2<f32>(varyings.texel_x.x, varyings.texel_y.x) - point * varyings.to_local_w.x) / w;
    let along_y = (vec2<f32>(varyings.texel_x.y, varyings.texel_y.y) - point * varyings.to_local_w.y) / w;
    let longer = select(along_y, along_x, length(along_x) >= length(along_y));
    let major = max(length(longer), 1e-6);
    let minor = max(abs(along_x.x * along_y.y - along_x.y * along_y.x) / major, 1e-6);
    let count = u32(clamp(ceil(major / minor), 1.0, f32(MOST_TAPS)));
    let chosen = clamp(log2(major / f32(count)) - 0.5, 0.0, f32(deepest));
    return Taps(count, longer, u32(floor(chosen)), chosen - floor(chosen));
}

// The opacity of a draw in levels is stored times this value in sampling.z, above its first mip level, as in image.rs.
const OPACITY_STEP: u32 = 16u;

fn with_opacity(color: vec4<f32>, varyings: Varyings) -> vec4<f32> {
    return color * (floor(varyings.sampling.z / f32(OPACITY_STEP)) / 255.0);
}

fn image_color(varyings: Varyings) -> vec4<f32> {
    return with_opacity(image_color_without_opacity(varyings), varyings);
}

fn image_color_without_opacity(varyings: Varyings) -> vec4<f32> {
    let flags = varyings.flags;
    var color = filtered_color(varyings);
    if ((flags >> ALPHA_SHIFT) & 3u) == UNPREMULTIPLIED {
        color = vec4<f32>(color.rgb * color.a, color.a);
    }
    return color;
}
