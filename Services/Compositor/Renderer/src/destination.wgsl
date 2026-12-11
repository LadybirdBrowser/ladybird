/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A draw that reads the destination holds the first texel of its header in the data texture where other draws hold their clip.

@group(0) @binding(5) var destination_copy: texture_2d<f32>;

struct DestinationDraw {
    mode: u32,
    // Added to a target pixel, gives its texel in the copy.
    offset: vec2<i32>,
    clip: u32,
    region: vec4<f32>,
}

fn destination_draw(header: u32) -> DestinationDraw {
    let texel = clip_texel(header);
    return DestinationDraw(u32(texel.x), vec2<i32>(texel.yz), u32(texel.w), clip_texel(header + 1u));
}

// Discards a pixel outside the copy region, which rounding can put just inside the draw.
fn destination_pixel(draw: DestinationDraw, pixel: vec2<f32>) -> vec4<f32> {
    if any(pixel < draw.region.xy) || any(pixel > draw.region.zw) {
        discard;
    }
    return textureLoad(destination_copy, vec2<i32>(floor(pixel)) + draw.offset, 0);
}

// What a draw that reads the destination writes, see composite() in blend.wgsl. dual.wgsl has the same struct and
// function for the modes of dual-source blending.
struct BlendOutput {
    @location(0) color: vec4<f32>,
}

fn blend_output(draw: DestinationDraw, source: vec4<f32>, coverage: f32, pixel: vec2<f32>) -> BlendOutput {
    return BlendOutput(composite(source, 1.0, coverage, destination_pixel(draw, pixel), draw.mode));
}
