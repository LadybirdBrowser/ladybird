/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

fn load_in_region(source: texture_2d<f32>, texel: vec2<i32>, region: vec4<i32>) -> vec4<f32> {
    if any(texel < region.xy) || any(texel >= region.zw) {
        return vec4<f32>(0.0);
    }
    return textureLoad(source, texel, 0);
}

// Reads full-resolution pixel centers relative to the region's top-left. Coarser levels filter bilinearly and repeat edge texels.
fn read_region(
    source: texture_2d<f32>,
    bilinear: sampler,
    position: vec2<f32>,
    region: vec4<i32>,
    scale: vec2<u32>,
) -> vec4<f32> {
    if all(scale <= vec2<u32>(1u)) {
        return load_in_region(source, vec2<i32>(floor(position)) + region.xy, region);
    }
    // Texel centers are at half-integers at both levels.
    let point = position / vec2<f32>(scale) + vec2<f32>(region.xy);
    let low = vec2<f32>(region.xy) + 0.5;
    let high = vec2<f32>(region.zw) - 0.5;
    let size = vec2<f32>(textureDimensions(source));
    return textureSampleLevel(source, bilinear, clamp(point, low, high) / size, 0.0);
}
