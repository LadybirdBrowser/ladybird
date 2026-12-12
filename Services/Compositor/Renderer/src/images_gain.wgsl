/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

@group(2) @binding(0) var gain_map: texture_2d<f32>;
@group(2) @binding(1) var gain_sampler: sampler;

fn gained_color(varyings: Varyings) -> vec4<f32> {
    let pixel = vec3<f32>(varyings.position.xy, 1.0);
    let point = vec2<f32>(dot(varyings.texel_x, pixel), dot(varyings.texel_y, pixel)) / dot(varyings.to_local_w, pixel);
    let first = (varyings.flags >> CONVERSION_SHIFT) - 1u;
    let header = conversion_texel(first);
    let mapping = conversion_texel(first + 6u);
    let crop = conversion_texel(first + 7u);
    let size = vec2<f32>(textureDimensions(gain_map));
    let before = floor(crop.xy * size);
    let after = max(ceil(crop.zw * size) - 1.0, before);
    let at = clamp((point * mapping.xy + mapping.zw) * size, before + 0.5, after + 0.5) / size;
    let rs = textureSampleLevel(gain_map, gain_sampler, at, 0.0).rgb;
    let log_gain = mix(conversion_texel(first + 1u).rgb, conversion_texel(first + 2u).rgb,
        pow(clamp(rs, vec3<f32>(0.0), vec3<f32>(1.0)), conversion_texel(first + 3u).rgb));

    let color = filtered_color(varyings);
    let is_straight = ((varyings.flags >> ALPHA_SHIFT) & 3u) == UNPREMULTIPLIED;
    let base = select(select(vec3<f32>(0.0), color.rgb / color.a, color.a > 0.0), color.rgb, is_straight);
    var linear: vec3<f32>;
    let conversion = u32(header.x);
    if conversion == 0u {
        linear = srgb_to_linear(base);
    } else {
        linear = decode_source(base, conversion - 1u);
        if header.z == 0.0 {
            linear = source_primaries_to_srgb(linear, conversion - 1u);
        }
    }
    linear = (linear + conversion_texel(first + 4u).rgb) * exp2(log_gain * header.y)
        - conversion_texel(first + 5u).rgb;
    if conversion != 0u && header.z != 0.0 {
        linear = source_primaries_to_srgb(linear, conversion - 1u);
    }
    var result = vec4<f32>(select(vec3<f32>(0.0), linear_to_srgb(linear) * color.a, color.a > 0.0), color.a);
    if header.w > 0.0 {
        result = blend(result, conversion_texel(first + 8u), u32(header.w) - 1u);
    }
    return with_opacity(result, varyings);
}

@fragment
fn gain_fragment(input: Varyings) -> @location(0) vec4<f32> {
    var varyings = input;
    varyings.position = in_target(input.position);
    let coverage = image_coverage(varyings, varyings.draw_clip);
    return gained_color(varyings) * coverage;
}
