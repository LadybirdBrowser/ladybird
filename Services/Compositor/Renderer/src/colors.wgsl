/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Chains of color operations of filter graphs, see write_colors() in filter.rs. The file that includes this one defines conversion_texel(index).

// The kinds of color operations, as in filter.rs.
const COLOR_MATRIX: u32 = 0u;
const COLOR_TABLE: u32 = 1u;
const TO_LINEAR: u32 = 2u;
const TO_SRGB: u32 = 3u;
const FORCE_DARK: u32 = 4u;

override EXTENDED_RANGE: bool = false;

fn color_in_target_range(color: vec4<f32>) -> vec4<f32> {
    if EXTENDED_RANGE {
        return vec4<f32>(color.rgb, clamp(color.a, 0.0, 1.0));
    }
    return clamp(color, vec4<f32>(0.0), vec4<f32>(1.0));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    if EXTENDED_RANGE {
        let magnitude = abs(c);
        return sign(c) * select(
            pow((magnitude + 0.055) / 1.055, vec3<f32>(2.4)),
            magnitude / 12.92,
            magnitude <= vec3<f32>(0.04045),
        );
    }
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn force_dark(color: vec3<f32>) -> vec3<f32> {
    let linear = srgb_to_linear(select(color, clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)), EXTENDED_RANGE));
    let lms = pow(
        vec3<f32>(
            0.41222146 * linear.r + 0.53633255 * linear.g + 0.051445995 * linear.b,
            0.2119035 * linear.r + 0.6806995 * linear.g + 0.10739696 * linear.b,
            0.08830246 * linear.r + 0.28171885 * linear.g + 0.6299787 * linear.b,
        ),
        vec3<f32>(1.0 / 3.0),
    );
    var l = 0.21045426 * lms.x + 0.7936178 * lms.y - 0.004072047 * lms.z;
    let a = 1.9779985 * lms.x - 2.4285922 * lms.y + 0.4505937 * lms.z;
    let b = 0.025904037 * lms.x + 0.78277177 * lms.y - 0.80867577 * lms.z;
    l = min(1.2264 - l, 1.0);
    var back = vec3<f32>(
        l + 0.39633778 * a + 0.21580376 * b,
        l - 0.105561346 * a - 0.06385417 * b,
        l - 0.08948418 * a - 1.2914855 * b,
    );
    back = back * back * back;
    let rgb = vec3<f32>(
        4.0767417 * back.x - 3.3077116 * back.y + 0.23096994 * back.z,
        -1.268438 * back.x + 2.6097574 * back.y - 0.34131938 * back.z,
        -0.0041960863 * back.x - 0.7034186 * back.y + 1.7076147 * back.z,
    );
    var inverted = clamp(linear_to_srgb(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0))), vec3<f32>(0.0), vec3<f32>(1.0));
    let epsilon = 1.0 / 255.0;
    if abs(inverted.r - inverted.g) <= epsilon && abs(inverted.r - inverted.b) <= epsilon && inverted.r < 32.0 / 255.0
        && inverted.r > 18.0 / 255.0 {
        inverted = vec3<f32>(28.0, 28.0, 30.0) / 255.0;
    }
    return inverted;
}

// Each operation takes color without premultiplication. A color whose alpha becomes 0 loses its channels.
fn apply_colors(premultiplied: vec4<f32>, first: u32) -> vec4<f32> {
    var color = vec4<f32>(0.0);
    if premultiplied.a > 0.0 {
        color = vec4<f32>(premultiplied.rgb / premultiplied.a, premultiplied.a);
    }
    let count = u32(conversion_texel(first).x);
    var index = first + 1u;
    for (var operation = 0u; operation < count; operation++) {
        let kind = u32(conversion_texel(index).x);
        index += 1u;
        switch kind {
            case COLOR_MATRIX: {
                let rows = mat4x4<f32>(
                    conversion_texel(index),
                    conversion_texel(index + 1u),
                    conversion_texel(index + 2u),
                    conversion_texel(index + 3u),
                );
                // The rows of the matrix are the columns of `rows`, so the product goes from the left.
                color = clamp(color * rows + conversion_texel(index + 4u), vec4<f32>(0.0), vec4<f32>(1.0));
                index += 5u;
            }
            case COLOR_TABLE: {
                let levels = vec4<u32>(floor(clamp(color, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5));
                color = vec4<f32>(
                    conversion_texel(index + levels.r).r,
                    conversion_texel(index + levels.g).g,
                    conversion_texel(index + levels.b).b,
                    conversion_texel(index + levels.a).a,
                ) / 255.0;
                index += 256u;
            }
            case TO_LINEAR: {
                color = vec4<f32>(srgb_to_linear(color.rgb), color.a);
            }
            case TO_SRGB: {
                color = vec4<f32>(linear_to_srgb(color.rgb), color.a);
            }
            default: {
                color = vec4<f32>(force_dark(color.rgb), color.a);
            }
        }
        if color.a <= 0.0 {
            color = vec4<f32>(0.0);
        }
    }
    return vec4<f32>(color.rgb * color.a, color.a);
}
