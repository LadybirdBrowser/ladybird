/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


@fragment
fn converted_destination_fragment(input: Varyings) -> BlendOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    let draw = destination_draw(varyings.draw_clip);
    let coverage = image_coverage(varyings, draw.clip);
    return blend_output(draw, converted_color(varyings), coverage, varyings.position.xy);
}
