/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The locations must match Instance in instance.rs.
struct InstanceInput {
    @location(0) to_clip_x: vec3<f32>,
    @location(1) to_clip_y: vec3<f32>,
    @location(2) to_clip_w: vec3<f32>,
    @location(3) to_local_x: vec3<f32>,
    @location(4) to_local_y: vec3<f32>,
    @location(5) to_local_w: vec3<f32>,
    @location(6) quad: vec4<f32>,
    @location(7) rect: vec4<f32>,
    @location(8) radii_x: vec4<f32>,
    @location(9) radii_y: vec4<f32>,
    @location(10) color: vec4<f32>,
    @location(11) flags: u32,
    @location(15) draw_clip: u32,
}

const PAINT_SHIFT: u32 = 5u;
// Its rect holds the target pixel at the top-left corner of the quad and the source of its coverage.
const QUAD_SHIFT: u32 = 1u;
const RING: u32 = 8u;
const COLOR_QUAD: u32 = 8u;
@group(1) @binding(0) var source_texture: texture_2d<f32>;
@group(1) @binding(1) var bilinear_sampler: sampler;
@group(2) @binding(0) var mask_texture: texture_2d<f32>;
@group(3) @binding(0) var alpha_texture: texture_2d<f32>;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) to_local_x: vec3<f32>,
    @location(1) @interpolate(flat) to_local_y: vec3<f32>,
    @location(2) @interpolate(flat) to_local_w: vec3<f32>,
    @location(3) @interpolate(flat) rect: vec4<f32>,
    @location(4) @interpolate(flat) radii_x: vec4<f32>,
    @location(5) @interpolate(flat) radii_y: vec4<f32>,
    @location(6) @interpolate(flat) color: vec4<f32>,
    @location(7) @interpolate(flat) flags: u32,
    @location(8) @interpolate(flat) draw_clip: u32,
    @location(9) @interpolate(flat) clip_rows: vec4<f32>,
    @location(10) @interpolate(flat) clip_columns: vec4<f32>,
}

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32, instance: InstanceInput) -> Varyings {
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
    // With a depth of zero, the rasterizer clips away the parts where w < 0. They are behind the viewer.
    return Varyings(
        vec4<f32>(clip.x, clip.y, 0.0, clip.z),
        instance.to_local_x,
        instance.to_local_y,
        instance.to_local_w,
        instance.rect,
        instance.radii_x,
        instance.radii_y,
        instance.color,
        instance.flags,
        instance.draw_clip,
        boxes.rows,
        boxes.columns,
    );
}

fn draw_clip_coverage(varyings: Varyings) -> f32 {
    let boxes = ClipBoxes(varyings.clip_rows, varyings.clip_columns);
    return boxed_clip_coverage(varyings.draw_clip, boxes, varyings.position.xy);
}

struct Painted {
    color: vec4<f32>,
    coverage: f32,
}

// False in the variants for batches without rings and shadows. Their code takes more registers, so the driver leaves it out.
override RINGS: bool = true;

fn ring_inner(inner: u32, to_local_rows: array<vec3<f32>, 3>, pixel: vec2<f32>) -> f32 {
    let shape = Shape(to_local_rows, clip_texel(inner), clip_texel(inner + 1u), clip_texel(inner + 2u));
    return select(0.0, fill_coverage(shape, pixel), to_local(to_local_rows, pixel).z > 0.0);
}

// A ring is its outer coverage less its inner coverage. A shadow uses the coverage of its clip or 1 minus that coverage.
fn fill_painted(varyings: Varyings, draw_clip: f32) -> Painted {
    var clip = draw_clip;
    let to_local_rows = array<vec3<f32>, 3>(varyings.to_local_x, varyings.to_local_y, varyings.to_local_w);
    var paint = varyings.flags >> PAINT_SHIFT;
    var inner = 0.0;
    if RINGS && (varyings.flags & RING) != 0u {
        inner = ring_inner(paint - 1u, to_local_rows, varyings.position.xy);
        paint = 0u;
    }
    if clip <= 0.0 || inner >= 1.0 {
        discard;
    }
    if varyings.flags == 0u {
        return Painted(varyings.color, clip);
    }
    var color = varyings.color;
    if paint != 0u {
        let local = to_local(to_local_rows, varyings.position.xy);
        color = gradient_color(paint - 1u, local.xy / local.z, varyings.position.xy, color);
    }
    if (varyings.flags & 1u) == 0u {
        return Painted(color, clip);
    }
    let shape = Shape(to_local_rows, varyings.rect, varyings.radii_x, varyings.radii_y);
    var coverage = fill_coverage(shape, varyings.position.xy);
    coverage = max(coverage - inner, 0.0) * clip;
    if coverage <= 0.0 {
        discard;
    }
    return Painted(color, coverage);
}

@fragment
fn fill_fragment(input: Varyings) -> @location(0) vec4<f32> {
    var varyings = input;
    varyings.position = in_target(input.position);
    return fill_color(varyings, draw_clip_coverage(varyings));
}

// The position of the varyings is in pixels of the larger target. The callers compute clip coverage once so FXC compiles only one copy.
fn fill_color(varyings: Varyings, clip: f32) -> vec4<f32> {
    let quad = (varyings.flags >> QUAD_SHIFT) & 3u;
    if quad != 0u {
        return quad_color(varyings, quad - 1u, clip);
    }
    let painted = fill_painted(varyings, clip);
    return painted.color * painted.coverage;
}

fn quad_color(varyings: Varyings, kind: u32, clip: f32) -> vec4<f32> {
    var color = varyings.color * clip;
    let paint = varyings.flags >> PAINT_SHIFT;
    if paint != 0u {
        // The local space of quads is the space of target pixels.
        color = gradient_color(paint - 1u, varyings.position.xy, varyings.position.xy, color);
    }
    if kind == SOLID {
        return color;
    }
    let offset = vec2<u32>(vec2<i32>(floor(varyings.position.xy)) - vec2<i32>(varyings.rect.xy));
    if (varyings.flags & COLOR_QUAD) != 0u {
        return textureLoad(mask_texture, vec2<u32>(varyings.rect.zw) + offset, 0) * color.a;
    }
    return color * whole_pixel_coverage(kind, offset, vec2<u32>(varyings.rect.zw));
}

fn sample_source(texture: texture_2d<f32>, texel: vec2<f32>, source: vec4<f32>, bilinear: bool) -> vec4<f32> {
    if !bilinear {
        let first = vec2<i32>(floor(source.xy));
        let last = vec2<i32>(ceil(source.zw)) - 1;
        return textureLoad(texture, clamp(vec2<i32>(floor(texel)), first, last), 0);
    }
    // The sample point is half a texel inside the source rect, so that the filter never reads a texel outside it.
    let middle = 0.5 * (source.xy + source.zw);
    let low = min(source.xy + 0.5, middle);
    let high = max(source.zw - 0.5, middle);
    let size = vec2<f32>(textureDimensions(texture));
    return textureSampleLevel(texture, bilinear_sampler, clamp(texel, low, high) / size, 0.0);
}

fn source_texel(varyings: Varyings) -> vec2<f32> {
    let m = array<vec3<f32>, 3>(varyings.to_local_x, varyings.to_local_y, varyings.to_local_w);
    let q = to_local(m, varyings.position.xy);
    return q.xy / q.z;
}

// The data of chains of color operations, for colors.wgsl, and of conversions of color spaces, for source_color.wgsl.
fn conversion_texel(index: u32) -> vec4<f32> {
    return clip_texel(index);
}

fn texture_color(varyings: Varyings) -> vec4<f32> {
    let color = sample_source(source_texture, source_texel(varyings), varyings.rect, (varyings.flags & 1u) != 0u);
    return color;
}

@fragment
fn texture_fragment(input: Varyings) -> @location(0) vec4<f32> {
    var varyings = input;
    varyings.position = in_target(input.position);
    let clip = draw_clip_coverage(varyings);
    return varyings.color * texture_color(varyings) * clip;
}

// The map to texels only moves by whole texels. The draw has no clip, no color operations and an opacity of 1.
@fragment
fn texture_copy_fragment(input: Varyings) -> @location(0) vec4<f32> {
    let texel = in_target(input.position).xy + vec2<f32>(input.to_local_x.z, input.to_local_y.z);
    return textureLoad(source_texture, vec2<i32>(floor(texel)), 0);
}
