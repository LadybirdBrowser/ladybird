/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Gradients. The renderer appends this file to the shader modules that draw fills, after clip.wgsl: the gradients are
// in the data texture of the list, clip_data.
//
// A gradient is a run of texels, which gradient.rs writes:
//   texel 0: the first row of the affine map from the draw's local space to field space, then the flags
//   texel 1: the second row of that map, then the number of knots. For a repeating linear gradient its xyz are
//            (0, 0, 0), or (offset, 0, 1) where the gradient runs at 45 degrees to the axes.
//   texel 2: the parameters of the field, the last of which also holds where the pattern of the dither starts
//   then the knot positions, 4 to a texel, in order
//   then the knot colors, one to a texel
//   then, with RAMP, the colors of the ramp, one to a texel
// The texels store whole numbers as floats, which hold them exactly.

// The texture is 2^10 = 1024 texels wide, as GRADIENT_TEXTURE_WIDTH in renderer.rs. A gradient continues from the
// end of one row at the start of the next.
const GRADIENT_WIDTH_BITS: u32 = 10u;

// The kinds of fields, as Kind in gradient.rs.
const FIELD_LINEAR: u32 = 0u;
const FIELD_RADIAL: u32 = 1u;
const FIELD_CONICAL: u32 = 2u;

// The flags. Bits 0 and 1 hold the kind of field, bits 2 and 3 the spread.
const SPREAD_REPEAT: u32 = 1u;
const SPREAD_REFLECT: u32 = 2u;
const UNPREMULTIPLIED_KNOTS: u32 = 16u;
const DITHER: u32 = 32u;
// The mixed color is rounded to 8 bits per channel and premultiplied as 8-bit colors are, as solid colors are. Only
// with unpremultiplied knots.
const EIGHT_BIT: u32 = 64u;
// The knot colors are followed by a ramp: the colors of the knots at evenly spaced positions from 0 to 1, which are
// mixed linearly in place of a search of the knots. The bits from RAMP_SHIFT up hold the number of its texels.
const RAMP: u32 = 128u;
const RAMP_SHIFT: u32 = 8u;

const TURNS_PER_RADIAN: f32 = 0.15915494309189535;

fn gradient_texel(index: u32) -> vec4<f32> {
    let width_mask = (1u << GRADIENT_WIDTH_BITS) - 1u;
    return textureLoad(clip_data, vec2<u32>(index & width_mask, index >> GRADIENT_WIDTH_BITS), 0);
}

fn knot_position(first_texel: u32, knot: u32) -> f32 {
    return gradient_texel(first_texel + knot / 4u)[knot % 4u];
}

struct FieldPosition {
    t: f32,
    defined: bool,
}

// The start and end circles are centered at (0, 0) and (1, 0). The circle at t goes through (x, y) where (x - t)^2 + y^2 = (r0 + t * growth)^2.
fn conical_position(point: vec2<f32>, params: vec4<f32>) -> FieldPosition {
    let start_radius = params.x;
    let growth = params.y;
    let a = params.z;
    let b = point.x + start_radius * growth;
    let c = dot(point, point) - start_radius * start_radius;
    var larger: f32;
    var smaller: f32;
    if a == 0.0 {
        // The start circle touches the end circle from inside. The equation is linear and has one root.
        if b == 0.0 {
            return FieldPosition(0.0, false);
        }
        larger = c / (2.0 * b);
        smaller = larger;
    } else {
        // At a double root, as at the tip of a cone, rounding can make the discriminant a little negative, which is
        // taken as zero.
        let discriminant = b * b - a * c;
        if discriminant < -1e-6 * max(b * b, abs(a * c)) {
            return FieldPosition(0.0, false);
        }
        // q is b plus the root of the same sign, so that no digits cancel. The roots are then q / a and c / q.
        let q = b + select(-1.0, 1.0, b >= 0.0) * sqrt(max(discriminant, 0.0));
        if q == 0.0 {
            larger = 0.0;
            smaller = 0.0;
        } else {
            larger = max(q / a, c / q);
            smaller = min(q / a, c / q);
        }
    }
    if start_radius + larger * growth >= 0.0 {
        return FieldPosition(larger, true);
    }
    if start_radius + smaller * growth >= 0.0 {
        return FieldPosition(smaller, true);
    }
    return FieldPosition(0.0, false);
}

fn field_position(kind: u32, point: vec2<f32>, params: vec4<f32>) -> FieldPosition {
    switch kind {
        case FIELD_LINEAR: {
            return FieldPosition(point.x, true);
        }
        case FIELD_RADIAL: {
            return FieldPosition(length(point) * params.x + params.y, true);
        }
        case FIELD_CONICAL: {
            return conical_position(point, params);
        }
        default: {
            // The angle in turns from 0 to 1, from the positive x axis toward the positive y axis.
            var turns = atan2(point.y, point.x) * TURNS_PER_RADIAN;
            if turns < 0.0 {
                turns += 1.0;
            }
            return FieldPosition((turns + params.x) * params.y, true);
        }
    }
}

fn spread_position(t: f32, spread: u32) -> f32 {
    if spread == SPREAD_REPEAT {
        return t - floor(t);
    }
    if spread == SPREAD_REFLECT {
        let shifted = t - 1.0;
        return abs(shifted - 2.0 * floor(shifted * 0.5) - 1.0);
    }
    return t;
}

// The 8 by 8 Bayer matrix alternates bits of x ^ y and x. The dither adds less than half a level of 8 bits.
fn dither(color: vec4<f32>, pixel: vec2<f32>) -> vec4<f32> {
    // The pattern goes on at pixels left of and above the origin, which parts that reach past the larger target hold.
    let x = u32(i32(floor(pixel.x)) & 7i);
    let s = u32(i32(floor(pixel.y)) & 7i) ^ x;
    let m = ((s & 1u) << 5u) | ((x & 1u) << 4u) | ((s & 2u) << 2u) | ((x & 2u) << 1u) | ((s & 4u) >> 1u)
        | ((x & 4u) >> 2u);
    let offset = (f32(m) - 31.5) / (64.0 * 255.0);
    return vec4<f32>(clamp(color.rgb + offset, vec3<f32>(0.0), vec3<f32>(color.a)), color.a);
}

fn gradient_color(header: u32, point: vec2<f32>, pixel: vec2<f32>, opacity: vec4<f32>) -> vec4<f32> {
    let row_x = gradient_texel(header);
    let row_y = gradient_texel(header + 1u);
    let params = gradient_texel(header + 2u);
    let flags = u32(row_x.w);
    let count = u32(row_y.w);
    let kind = flags & 3u;
    let spread = (flags >> 2u) & 3u;
    let homogeneous = vec3<f32>(point, 1.0);
    var field_x = dot(row_x.xyz, homogeneous);
    if kind == FIELD_LINEAR && spread == SPREAD_REPEAT && row_y.z == 1.0 {
        // Combine the axes and offset before scaling to preserve the position of a diagonal stop.
        let along = point.x + select(-point.y, point.y, row_x.x == row_x.y);
        field_x = (along + row_y.x) * row_x.x;
    }
    let field_point = vec2<f32>(field_x, dot(row_y.xyz, homogeneous));
    let position = field_position(kind, field_point, params);
    if !position.defined {
        return vec4<f32>(0.0);
    }
    let t = spread_position(position.t, spread);

    let first_position = header + 3u;
    let first_color = first_position + (count + 3u) / 4u;
    var color: vec4<f32>;
    if (flags & RAMP) != 0u {
        let length = flags >> RAMP_SHIFT;
        let x = clamp(t, 0.0, 1.0) * f32(length - 1u);
        let index = min(u32(x), length - 2u);
        let first = first_color + count + index;
        color = mix(gradient_texel(first), gradient_texel(first + 1u), x - f32(index));
    } else {
        color = knot_search(first_position, first_color, count, t);
    }
    return finished_color(color, flags, params, pixel, opacity);
}

// The mix of the knots at t. Of several knots at one position, the last one is at or before it.
fn knot_search(first_position: u32, first_color: u32, count: u32, t: f32) -> vec4<f32> {
    var low = 0u;
    var high = count;
    while low < high {
        let middle = (low + high) / 2u;
        if knot_position(first_position, middle) > t {
            high = middle;
        } else {
            low = middle + 1u;
        }
    }
    if low == 0u {
        return gradient_texel(first_color);
    }
    if low == count {
        return gradient_texel(first_color + count - 1u);
    }
    let start = knot_position(first_position, low - 1u);
    let end = knot_position(first_position, low);
    let fraction = (t - start) / (end - start);
    return mix(gradient_texel(first_color + low - 1u), gradient_texel(first_color + low), fraction);
}

fn finished_color(mixed: vec4<f32>, flags: u32, params: vec4<f32>, pixel: vec2<f32>, opacity: vec4<f32>) -> vec4<f32> {
    var color = mixed;
    if (flags & EIGHT_BIT) != 0u {
        // The products are whole numbers below 2^16, which f32 holds exactly, so floor() rounds them exactly.
        let levels = floor(color * 255.0 + 0.5);
        color = vec4<f32>(floor((levels.rgb * levels.a + 127.0) / 255.0), levels.a) / 255.0;
    } else if (flags & UNPREMULTIPLIED_KNOTS) != 0u {
        color = vec4<f32>(color.rgb * color.a, color.a);
    }
    color *= opacity;
    if (flags & DITHER) != 0u {
        // The pattern starts at the pixel (8 - x, 8 - y) of the target, for x and y below 8 in the last parameter.
        let start = u32(params.w);
        color = dither(color, pixel + vec2<f32>(f32(start & 7u), f32(start >> 3u)));
    }
    return color;
}
