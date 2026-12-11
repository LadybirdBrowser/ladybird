/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


// Its draw value is the header of the draw.
@fragment
fn destination_fragment(input: Varyings) -> BlendOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    let draw = destination_draw(varyings.draw_clip);
    let coverage = image_coverage(varyings, draw.clip);
    return blend_output(draw, image_color(varyings), coverage, varyings.position.xy);
}
