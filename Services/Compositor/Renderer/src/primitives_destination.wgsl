/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


// The draw value is the header of the draw.
@fragment
fn fill_destination_fragment(input: Varyings) -> BlendOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    let draw = destination_draw(varyings.draw_clip);
    var own = varyings;
    own.draw_clip = draw.clip;
    // The vertex stage read the boxes of the header of the draw, which is not a clip.
    let boxes = clip_boxes(draw.clip);
    own.clip_rows = boxes.rows;
    own.clip_columns = boxes.columns;
    let painted = fill_painted(own, draw_clip_coverage(own));
    return blend_output(draw, painted.color, painted.coverage, varyings.position.xy);
}

@fragment
fn texture_destination_fragment(input: Varyings) -> BlendOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    let draw = destination_draw(varyings.draw_clip);
    let clip = clip_coverage(draw.clip, varyings.position.xy);
    if clip <= 0.0 {
        discard;
    }
    return blend_output(draw, texture_color(varyings) * varyings.color.a, clip, varyings.position.xy);
}
