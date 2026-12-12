/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The texels are filtered as the texture holds them, and the filtered color is converted in floats.

fn conversion_texel(index: u32) -> vec4<f32> {
    return clip_texel(index);
}

fn converted_color(varyings: Varyings) -> vec4<f32> {
    var color = filtered_color(varyings);
    // The conversion reads the color without premultiplication. The texels of an opaque texture read as alpha 1.
    if ((varyings.flags >> ALPHA_SHIFT) & 3u) != UNPREMULTIPLIED {
        color = vec4<f32>(select(vec3<f32>(0.0), color.rgb / color.a, color.a > 0.0), color.a);
    }
    let header = (varyings.flags >> CONVERSION_SHIFT) - 1u;
    let options = conversion_texel(header);
    var srgb = color.rgb;
    if options.z < 0.5 {
        let linear = source_to_linear(color.rgb, header);
        // A conversion into a target in linear light leaves the color linear, see conversion_to_linear() in source_color.rs.
        srgb = select(linear_to_srgb(linear), linear, options.w > 0.5);
    }
    if options.y > 0.0 {
        srgb = force_dark(clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    }
    return with_opacity(color_in_target_range(vec4<f32>(srgb * color.a, color.a)), varyings);
}

@fragment
fn converted_fragment(input: Varyings) -> @location(0) vec4<f32> {
    var varyings = input;
    varyings.position = in_target(input.position);
    let coverage = image_coverage(varyings, varyings.draw_clip);
    return converted_color(varyings) * coverage;
}
