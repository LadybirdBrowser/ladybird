/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


// The kind of a quad of an LCD mask, after the kinds of quad_coverage.wgsl. It must match QuadKind in instance.rs.
const LCD_MASK: u32 = 3u;

@fragment
fn lcd_quad_fragment(input: Varyings) -> DualOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    if (varyings.kind & ((1u << PAINT_SHIFT) - 1u)) == LCD_MASK {
        let color = varyings.color * boxed_clip_coverage(varyings.draw_clip, ClipBoxes(varyings.clip_rows, varyings.clip_columns), varyings.position.xy);
        let offset = vec2<u32>(vec2<i32>(floor(varyings.position.xy)) - varyings.origin);
        let source = vec2<u32>(varyings.source & 0xffffu, varyings.source >> 16u);
        return lcd_output(color, textureLoad(mask_texture, source + offset, 0));
    }
    let color = quad_fragment_color(varyings);
    return DualOutput(color, vec4<f32>(color.a));
}
