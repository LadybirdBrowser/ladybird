/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Converts the planes of a video frame into R'G'B', see video.rs.

// The flags, as in video.rs.
const BIPLANAR: u32 = 1u;
const IDENTITY: u32 = 2u;
const FULL_RANGE: u32 = 4u;
const TONE_MAP: u32 = 8u;
const ROLL_OFF: u32 = 16u;
const WIDE: u32 = 32u;
const PARAMETER_TEXELS: u32 = 20u;
const CONVERSION_TEXEL: u32 = 8u;
const SAMPLE_TEXEL: u32 = 14u;
const LUMA_TEXEL: u32 = 15u;
const RED_TEXEL: u32 = 16u;
const GREEN_TEXEL: u32 = 17u;
const BLUE_TEXEL: u32 = 18u;
const CHROMA_SIZE_TEXEL: u32 = 19u;

@group(0) @binding(0) var luma_plane: texture_2d<f32>;
@group(0) @binding(1) var chroma_plane: texture_2d<f32>;
// The plane of V. A frame of two planes binds the plane of U and V here as well.
@group(0) @binding(2) var v_plane: texture_2d<f32>;
@group(0) @binding(3) var edge_sampler: sampler;
@group(0) @binding(4) var<uniform> parameters: array<vec4<f32>, PARAMETER_TEXELS>;

fn parameter(index: u32) -> vec4<f32> {
    return parameters[index];
}

fn conversion_texel(index: u32) -> vec4<f32> {
    return parameter(index);
}

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vertex << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vertex & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

// With the identity matrix, full range takes the top 8 bits. Limited range clamps to the range and rounds to 8 bits, per ITU-T H.273 section 8.3.
fn identity_sample(sample: u32, bit_depth: u32, full_range: bool) -> f32 {
    let bits_beyond_8 = bit_depth - 8u;
    if full_range {
        return f32(sample >> bits_beyond_8) / 255.0;
    }
    let black = 16u << bits_beyond_8;
    let span = 219u << bits_beyond_8;
    let level = ((clamp(sample, black, black + span) - black) * 255u + span / 2u) / span;
    return f32(level) / 255.0;
}

// ITU-T H.273, equations 23 to 31: the luma sample and the chroma samples to R'G'B', with the scales and the offsets of
// the range and the matrix in the parameters. As the player does, luma below black counts as black in limited range.
fn ycbcr_to_rgb(luma_sample: f32, chroma: vec2<f32>) -> vec3<f32> {
    let luma_map = parameter(LUMA_TEXEL);
    let luma = max(luma_sample * luma_map.x + luma_map.y, 0.0);
    let red = parameter(RED_TEXEL);
    let green = parameter(GREEN_TEXEL);
    let blue = parameter(BLUE_TEXEL);
    let row = vec3<f32>(dot(red.xy, chroma), dot(green.xy, chroma), dot(blue.xy, chroma));
    return luma + row + vec3<f32>(red.z, green.z, blue.z);
}

// The light of the curve above the reference white at light `x`, which is between 1 and the peak: the quadratic Bezier
// curve from (1, gain) through the control point to (peak, 1). `t` solves the x of the curve for `x`.
fn roll_off(x: f32, curve: vec4<f32>) -> f32 {
    let gain = curve.x;
    let peak = curve.y;
    let control = curve.zw;
    let a = 1.0 - 2.0 * control.x + peak;
    let b = 2.0 * (control.x - 1.0);
    let t = 2.0 * (x - 1.0) / (b + sqrt(b * b + 4.0 * a * (x - 1.0)));
    return (1.0 - t) * (1.0 - t) * gain + 2.0 * t * (1.0 - t) * control.y + t * t;
}

fn tone_map(light: vec3<f32>, flags: u32) -> vec3<f32> {
    if (flags & ROLL_OFF) == 0u {
        return light;
    }
    let curve = parameter(2u);
    let brightest = max(max(light.r, light.g), light.b);
    var gain = curve.x;
    if brightest >= curve.y {
        gain = 1.0 / brightest;
    } else if brightest > 1.0 {
        gain = roll_off(brightest, curve) / brightest;
    }
    return light * gain;
}

fn chroma_at(pixel: vec2<f32>, flags: u32, weights: vec2<f32>) -> vec2<f32> {
    let placement = parameter(1u);
    let place = pixel * placement.xy + placement.zw - 0.5;
    let first = floor(place);
    let fraction = place - first;
    // A gather at the corner that the four texels share takes these four, whatever the precision of the hardware.
    let corner = (first + 1.0) * parameter(CHROMA_SIZE_TEXEL).xy;
    // The four samples in the order of a gather: (left, bottom), (right, bottom), (right, top), (left, top).
    var u: vec4<f32>;
    var v: vec4<f32>;
    if (flags & BIPLANAR) == 0u {
        u = textureGather(0, chroma_plane, edge_sampler, corner) * weights.x;
        v = textureGather(0, v_plane, edge_sampler, corner) * weights.x;
        if (flags & WIDE) != 0u {
            u += textureGather(1, chroma_plane, edge_sampler, corner) * weights.y;
            v += textureGather(1, v_plane, edge_sampler, corner) * weights.y;
        }
    } else if (flags & WIDE) == 0u {
        u = textureGather(0, chroma_plane, edge_sampler, corner) * weights.x;
        v = textureGather(1, chroma_plane, edge_sampler, corner) * weights.x;
    } else {
        u = textureGather(0, chroma_plane, edge_sampler, corner) * weights.x
            + textureGather(1, chroma_plane, edge_sampler, corner) * weights.y;
        v = textureGather(2, chroma_plane, edge_sampler, corner) * weights.x
            + textureGather(3, chroma_plane, edge_sampler, corner) * weights.y;
    }
    let top = mix(vec2<f32>(u.w, v.w), vec2<f32>(u.z, v.z), fraction.x);
    let bottom = mix(vec2<f32>(u.x, v.x), vec2<f32>(u.y, v.y), fraction.x);
    return mix(top, bottom, fraction.y);
}

@fragment
fn fragment_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let head = parameter(0u);
    let flags = u32(head.x);
    let weights = parameter(SAMPLE_TEXEL).xy;
    let pixel = position.xy + head.zw;
    let luma = dot(textureLoad(luma_plane, vec2<u32>(pixel), 0).xy, weights);
    let chroma = chroma_at(pixel, flags, weights);
    var rgb: vec3<f32>;
    if (flags & IDENTITY) != 0u {
        let bit_depth = u32(head.y);
        let full_range = (flags & FULL_RANGE) != 0u;
        let samples = vec3<u32>(floor(vec3<f32>(chroma.y, luma, chroma.x) + 0.5));
        rgb = vec3<f32>(
            identity_sample(samples.x, bit_depth, full_range),
            identity_sample(samples.y, bit_depth, full_range),
            identity_sample(samples.z, bit_depth, full_range),
        );
    } else {
        rgb = ycbcr_to_rgb(luma, chroma);
    }
    if (flags & TONE_MAP) != 0u {
        // The tone map takes the RGB image of the frame, which holds 8 bits per channel.
        let encoded = round(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * 255.0) / 255.0;
        let light = tone_map(source_to_linear(encoded, CONVERSION_TEXEL), flags);
        let srgb_light = vec3<f32>(
            dot(parameter(3u).xyz, light),
            dot(parameter(4u).xyz, light),
            dot(parameter(5u).xyz, light),
        );
        let encoding = parameter(6u);
        let encoding_rest = parameter(7u);
        rgb = vec3<f32>(
            parametric_curve(srgb_light.r, encoding, encoding_rest),
            parametric_curve(srgb_light.g, encoding, encoding_rest),
            parametric_curve(srgb_light.b, encoding, encoding_rest),
        );
    }
    return vec4<f32>(rgb, 1.0);
}
