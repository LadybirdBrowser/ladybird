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
// Shadow data matches shadow.rs. Cached shadows hold the region, map, stretch and clip. Analytic shadows hold the local
// rect, the radii and 1 / sigma in target pixels.
const SHADOW: u32 = 16u;
// The mode bits in shadow.rs tell whether the shader computes the value and whether to subtract it from 1.
// The clip starts at SHADOW_CLIP_SHIFT.
const SHADOW_INVERTED: u32 = 1u;
const SHADOW_CLOSED_FORM: u32 = 2u;
const SHADOW_ANALYTIC: u32 = 4u;
const SHADOW_CLIP_SHIFT: u32 = 3u;
const SHADOW_INSIDE_ROUNDED_RECT: u32 = 1u;
const SHADOW_OUTSIDE_ROUNDED_RECT: u32 = 2u;
const SHADOW_INSIDE_COVERAGE: u32 = 3u;
const SHADOW_OUTSIDE_COVERAGE: u32 = 4u;

@group(1) @binding(0) var source_texture: texture_2d<f32>;
@group(1) @binding(1) var bilinear_sampler: sampler;
@group(2) @binding(0) var mask_texture: texture_2d<f32>;
@group(3) @binding(0) var alpha_texture: texture_2d<f32>;
// The page of the cache of shadows, and the sampler that filters it. Bindings 0 to 6 of group 0 are in clip.wgsl.
@group(0) @binding(7) var shadow_page: texture_2d<f32>;
@group(0) @binding(8) var shadow_sampler: sampler;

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

// False in the pipelines of fills that read the destination. Leaving the analytic shadow out of these shaders reduces compile time.
override ANALYTIC_SHADOWS: bool = true;

fn ring_inner(inner: u32, to_local_rows: array<vec3<f32>, 3>, pixel: vec2<f32>) -> f32 {
    let shape = Shape(to_local_rows, clip_texel(inner), clip_texel(inner + 1u), clip_texel(inner + 2u));
    return select(0.0, fill_coverage(shape, pixel), to_local(to_local_rows, pixel).z > 0.0);
}

// A ring is its outer coverage less its inner coverage. A shadow uses the coverage of its clip or 1 minus that coverage.
fn fill_painted(varyings: Varyings, draw_clip: f32) -> Painted {
    var clip = draw_clip;
    let to_local_rows = array<vec3<f32>, 3>(varyings.to_local_x, varyings.to_local_y, varyings.to_local_w);
    var paint = varyings.flags >> PAINT_SHIFT;
    var outside = false;
    var inner = 0.0;
    if RINGS && (varyings.flags & SHADOW) != 0u {
        let header = clip_texel(paint + 2u);
        outside = (u32(header.w) >> SHADOW_CLIP_SHIFT) == SHADOW_OUTSIDE_ROUNDED_RECT;
        clip *= shadow_value(paint, header, to_local_rows, varyings);
        paint = 0u;
    } else if RINGS && (varyings.flags & RING) != 0u {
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
    if outside {
        coverage = 1.0 - coverage;
    }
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

// `header` is texel 2. Closed forms use target edges in texel 0 and sigma in header.x.
fn shadow_value(data: u32, header: vec4<f32>, to_local_rows: array<vec3<f32>, 3>, varyings: Varyings) -> f32 {
    let mode = u32(header.w);
    let pixel = varyings.position.xy;
    let shape = clip_texel(data);
    let clip = mode >> SHADOW_CLIP_SHIFT;
    if (mode & SHADOW_CLOSED_FORM) != 0u {
        let edge = (pixel.xyxy - shape) / header.x;
        var value = (triple_box_distribution(edge.x) - triple_box_distribution(edge.z)) *
            (triple_box_distribution(edge.y) - triple_box_distribution(edge.w));
        if (varyings.flags & RING) != 0u {
            let offset = vec2<u32>(vec2<i32>(floor(pixel)) - vec2<i32>(varyings.rect.xy));
            let coverage = whole_pixel_coverage(ALPHA_COLUMNS, offset, vec2<u32>(varyings.rect.zw));
            value *= select(1.0 - coverage, coverage, clip == SHADOW_INSIDE_COVERAGE);
        }
        return value;
    }
    let texels = array<vec4<f32>, 4>(shape, clip_texel(data + 1u), header, clip_texel(data + 3u));
    var value: f32;
    if (mode & SHADOW_ANALYTIC) == 0u {
        let map_x = texels[1];
        let map_y = texels[2];
        let stretch = texels[3];
        var position = vec2<f32>(dot(map_x.xyz, vec3<f32>(pixel, 1.0)), dot(map_y.xyz, vec3<f32>(pixel, 1.0)));
        position -= clamp(position - stretch.xy, vec2<f32>(0.0), stretch.zw);
        value = read_region(shadow_page, shadow_sampler, position, vec4<i32>(texels[0]), vec2<u32>(u32(map_x.w))).r;
    } else if ANALYTIC_SHADOWS {
        // The sigma in local units is the sigma in target pixels times the length of the gradient of local x or y by target position.
        let local = to_local(to_local_rows, pixel);
        let point = local.xy / local.z;
        let gradient_x = (to_local_rows[0].xy - point.x * to_local_rows[2].xy) / local.z;
        let gradient_y = (to_local_rows[1].xy - point.y * to_local_rows[2].xy) / local.z;
        let lengths = vec2<f32>(length(gradient_x), length(gradient_y));
        // The correlation of the blur along local x and along local y: the cosine of the angle between the gradients.
        let correlation = dot(gradient_x, gradient_y) / (lengths.x * lengths.y);
        value = select(0.0, analytic_shadow(texels, point, texels[2].x / lengths, correlation), local.z > 0.0);
    }
    if (mode & SHADOW_INVERTED) != 0u {
        value = 1.0 - value;
    }
    if clip == SHADOW_INSIDE_COVERAGE || clip == SHADOW_OUTSIDE_COVERAGE {
        let clip_place = vec4<i32>(clip_texel(data + 4u));
        let texel = vec2<i32>(floor(pixel)) + vec2<i32>(clip_texel(data + 5u).xy);
        let coverage = load_in_region(shadow_page, texel, clip_place).r;
        value *= select(1.0 - coverage, coverage, clip == SHADOW_INSIDE_COVERAGE);
    }
    return value;
}

fn triple_box_density(t: f32) -> f32 {
    let near = abs(t);
    let far = max(3.0 - near, 0.0);
    return select(far * far / 16.0, (3.0 - near * near) / 8.0, near < 1.0);
}

fn triple_box_slope(t: f32) -> f32 {
    let near = abs(t);
    return -sign(t) * select(max(3.0 - near, 0.0) / 8.0, near / 4.0, near < 1.0);
}

fn arc_parameter(a: f32, rx: f32) -> f32 {
    let m = saturate(1.0 - a / rx);
    return sqrt(1.0 - sqrt(1.0 - m * m));
}

// Lengths are in units of the sigma of their axis, the radii too. With y = ry s^2 the arc is smooth in s. The blur
// along x is exact. Gauss-Legendre quadrature sums the rows along y near the arc.
fn corner_cut(u: f32, v: f32, rx: f32, ry: f32, correlation: f32) -> f32 {
    let first = sqrt(saturate((v - 3.0) / ry));
    let last = min(sqrt(saturate((v + 3.0) / ry)), arc_parameter(u - 3.0, rx));
    let middle = clamp(arc_parameter(u + 3.0, rx), first, max(last, first));
    let half = 0.5 * (max(last, middle) - middle);
    let center = middle + half;
    let along_x = vec3<f32>(triple_box_distribution(u), correlation * triple_box_density(u), correlation);
    let ends = vec2<f32>(v - ry * first * first, v - ry * middle * middle);
    var cut = along_x.x * (triple_box_distribution(ends.x) - triple_box_distribution(ends.y));
    cut += along_x.y * (triple_box_density(ends.x) - triple_box_density(ends.y));
    // The nodes on [0, 1] of the pairs on either side of the center, and their weights.
    let radius = max(rx, ry);
    let pairs = 1u + u32(radius > 1.0) + u32(radius > 3.0) + u32(radius > 8.0);
    var nodes = vec4<f32>(0.1834346425, 0.5255324099, 0.7966664774, 0.9602898565);
    var weights = vec4<f32>(0.3626837834, 0.3137066459, 0.2223810345, 0.1012285363);
    if pairs == 1u {
        nodes = vec4<f32>(0.5773502692, 0.0, 0.0, 0.0);
        weights = vec4<f32>(1.0, 0.0, 0.0, 0.0);
    } else if pairs == 2u {
        nodes = vec4<f32>(0.3399810436, 0.8611363116, 0.0, 0.0);
        weights = vec4<f32>(0.6521451549, 0.3478548451, 0.0, 0.0);
    } else if pairs == 3u {
        nodes = vec4<f32>(0.2386191861, 0.6612093865, 0.9324695142, 0.0);
        weights = vec4<f32>(0.4679139346, 0.3607615730, 0.1713244924, 0.0);
    }
    for (var pair = 0u; pair < pairs; pair++) {
        let offset = half * nodes[pair];
        let rows = corner_rows(center - offset, u, v, rx, ry, along_x) + corner_rows(center + offset, u, v, rx, ry, along_x);
        cut += weights[pair] * half * rows;
    }
    return cut;
}

// The blurred coverage per unit of s of the rows of a corner at s, see corner_cut(). `along_x` holds the profile along
// x at u, the correlation times the density there, and the correlation.
fn corner_rows(s: f32, u: f32, v: f32, rx: f32, ry: f32, along_x: vec3<f32>) -> f32 {
    let a = rx * (1.0 - s * sqrt(2.0 - s * s));
    let t = v - ry * s * s;
    let along = triple_box_density(t) * (along_x.x - triple_box_distribution(u - a));
    let correlated = triple_box_slope(t) * (along_x.y - along_x.z * triple_box_density(u - a));
    return 2.0 * ry * s * (along + correlated);
}

// The blur of the rect less the blur of the parts that the corner arcs cut off. `scale` is 1 / sigma in local units along x and y.
fn analytic_shadow(texels: array<vec4<f32>, 4>, local: vec2<f32>, scale: vec2<f32>, correlation: f32) -> f32 {
    let rect = texels[0];
    let radii_x = texels[1];
    let radii_y = texels[3];
    let low = (local - rect.xy) * scale;
    let high = (rect.zw - local) * scale;
    let along = triple_box_distribution(low.x) + triple_box_distribution(high.x) - 1.0;
    let across = triple_box_distribution(low.y) + triple_box_distribution(high.y) - 1.0;
    // Correlated axes add terms of first and second order in the correlation to the product of the two profiles.
    let low_density = vec2<f32>(triple_box_density(low.x), triple_box_density(low.y));
    let high_density = vec2<f32>(triple_box_density(high.x), triple_box_density(high.y));
    let first = high_density - low_density;
    let second = high * high_density + low * low_density;
    var value = along * across + correlation * (first.x * first.y + 0.5 * correlation * second.x * second.y);
    for (var corner = 0u; corner < 4u; corner++) {
        let u = select(low.x, high.x, corner == 1u || corner == 2u);
        let v = select(low.y, high.y, corner >= 2u);
        let rx = radii_x[corner] * scale.x;
        let ry = radii_y[corner] * scale.y;
        // Measured from the edges of a corner, the correlation changes sign where one axis turns.
        if rx > 0.0 && ry > 0.0 && min(u, v) > -3.0 && max(u - 3.0, 0.0) * ry + max(v - 3.0, 0.0) * rx < rx * ry {
            value -= corner_cut(u, v, rx, ry, select(correlation, -correlation, corner == 1u || corner == 3u));
        }
    }
    return saturate(value);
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

override COLORS: bool = false;

// The data of chains of color operations, for colors.wgsl, and of conversions of color spaces, for source_color.wgsl.
fn conversion_texel(index: u32) -> vec4<f32> {
    return clip_texel(index);
}

fn texture_color(varyings: Varyings) -> vec4<f32> {
    let color = sample_source(source_texture, source_texel(varyings), varyings.rect, (varyings.flags & 1u) != 0u);
    let colors = varyings.flags >> PAINT_SHIFT;
    if COLORS && colors != 0u {
        return apply_colors(color, colors - 1u);
    }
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

// radii_x maps source texels to mask texels as texel * xy + zw, and radii_y holds the rect of mask texels that the draw reads.
@fragment
fn masked_texture_fragment(input: Varyings) -> @location(0) vec4<f32> {
    var varyings = input;
    varyings.position = in_target(input.position);
    let clip = draw_clip_coverage(varyings);
    let bilinear = (varyings.flags & 1u) != 0u;
    let texel = source_texel(varyings);
    let color = sample_source(source_texture, texel, varyings.rect, bilinear);
    let mask_texel = texel * varyings.radii_x.xy + varyings.radii_x.zw;
    let mask = sample_source(mask_texture, mask_texel, varyings.radii_y, bilinear);
    // The luminance of the premultiplied color, with the coefficients of Rec. 709.
    let luminance = dot(mask.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let value = select(mask.a, luminance, (varyings.flags & 4u) != 0u);
    return varyings.color * color * value * clip;
}
