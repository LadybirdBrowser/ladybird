/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


// Quads with a blend mode that reads the destination, see blend.wgsl. Their draw value is the header of the draw.
@fragment
fn destination_fragment(input: Varyings) -> BlendOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    let draw = destination_draw(varyings.draw_clip);
    let kind = varyings.kind & ((1u << PAINT_SHIFT) - 1u);
    var coverage = clip_coverage(draw.clip, varyings.position.xy);
    if kind != SOLID && kind != COLOR_MASK {
        coverage *= quad_coverage(varyings, kind);
    }
    if coverage <= 0.0 {
        discard;
    }
    var color = varyings.color;
    let paint = varyings.kind >> PAINT_SHIFT;
    if paint != 0u {
        color = gradient_color(paint - 1u, varyings.position.xy, varyings.position.xy, color);
    }
    if kind == COLOR_MASK {
        color = quad_texel(varyings) * color.a;
    }
    return blend_output(draw, color, coverage, varyings.position.xy);
}
