/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The file that includes this one defines conversion_texel(index), which reads a texel of the data.

// The kinds of transfer functions, as in source_color.rs.
const TRANSFER_PARAMETRIC: u32 = 0u;
const TRANSFER_PQ: u32 = 1u;
const TRANSFER_HLG: u32 = 2u;
const TRANSFER_TABLE: u32 = 3u;

// The parametric curve of ICC.1, section 10.18, on the magnitude of the value, with its sign kept.
fn parametric_curve(x: f32, gabc: vec4<f32>, def: vec4<f32>) -> f32 {
    let magnitude = abs(x);
    var linear: f32;
    if magnitude < def.x {
        linear = gabc.w * magnitude + def.z;
    } else {
        linear = pow(max(gabc.y * magnitude + gabc.z, 0.0), gabc.x) + def.y;
    }
    return select(linear, -linear, x < 0.0);
}

// SMPTE ST 2084, equation 4: the EOTF, with 1 for 10000 cd/m^2.
fn pq_eotf(x: f32) -> f32 {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 4096.0 * 128.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 4096.0 * 32.0;
    let c3 = 2392.0 / 4096.0 * 32.0;
    let power = pow(clamp(x, 0.0, 1.0), 1.0 / m2);
    return pow(max(power - c1, 0.0) / (c2 - c3 * power), 1.0 / m1);
}

// ITU-R BT.2100, table 5: the inverse of the OETF of HLG, with 1 for the peak of the scene.
fn hlg_inverse_oetf(x: f32) -> f32 {
    let a = 0.17883277;
    let b = 1.0 - 4.0 * a;
    let c = 0.5 - a * log(4.0 * a);
    let e = clamp(x, 0.0, 1.0);
    if e <= 0.5 {
        return e * e / 3.0;
    }
    return (exp((e - c) / a) + b) / 12.0;
}

// A sample of a table: the samples start at texel `first`, four per texel.
fn table_sample(first: u32, index: u32) -> f32 {
    return conversion_texel(first + index / 4u)[index % 4u];
}

fn table_curve(x: f32, first: u32, count: u32) -> f32 {
    let position = clamp(x, 0.0, 1.0) * f32(count - 1u);
    let below = min(u32(position), count - 2u);
    return mix(table_sample(first, below), table_sample(first, below + 1u), position - f32(below));
}

fn decode_source(color: vec3<f32>, header: u32) -> vec3<f32> {
    let head = conversion_texel(header);
    let first = conversion_texel(header + 1u);
    let second = conversion_texel(header + 2u);
    var linear: vec3<f32>;
    switch u32(head.x) {
        case TRANSFER_PQ: {
            linear = vec3<f32>(pq_eotf(color.r), pq_eotf(color.g), pq_eotf(color.b)) * first.x;
        }
        case TRANSFER_HLG: {
            let scene = vec3<f32>(hlg_inverse_oetf(color.r), hlg_inverse_oetf(color.g), hlg_inverse_oetf(color.b));
            // ITU-R BT.2100, table 5: the OOTF scales the scene light by its luminance to the power of gamma - 1.
            let luminance = dot(second.xyz, scene);
            linear = scene * pow(max(luminance, 0.0), first.y) * first.x;
        }
        case TRANSFER_TABLE: {
            linear = vec3<f32>(
                table_curve(color.r, header + u32(first.x), u32(second.x)),
                table_curve(color.g, header + u32(first.y), u32(second.y)),
                table_curve(color.b, header + u32(first.z), u32(second.z)),
            );
        }
        default: {
            linear = vec3<f32>(
                parametric_curve(color.r, first, second),
                parametric_curve(color.g, first, second),
                parametric_curve(color.b, first, second),
            );
        }
    }
    return linear;
}

fn source_primaries_to_srgb(linear: vec3<f32>, header: u32) -> vec3<f32> {
    return vec3<f32>(
        dot(conversion_texel(header + 3u).xyz, linear),
        dot(conversion_texel(header + 4u).xyz, linear),
        dot(conversion_texel(header + 5u).xyz, linear),
    );
}

fn source_to_linear(color: vec3<f32>, header: u32) -> vec3<f32> {
    return source_primaries_to_srgb(decode_source(color, header), header);
}

// The sRGB conversion preserves the sign, so values outside the gamut keep their values until the target clamps them.
fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    let magnitude = abs(linear);
    let curve = 1.055 * pow(magnitude, vec3<f32>(1.0 / 2.4)) - 0.055;
    let encoded = select(curve, magnitude * 12.92, magnitude <= vec3<f32>(0.0031308));
    return select(encoded, -encoded, linear < vec3<f32>(0.0));
}
