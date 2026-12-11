/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


// Bit 0 of the flags of a fill of a quad of kind MASK: the mask is an LCD mask. Other fills of quads have no bit 0.
const LCD_QUAD: u32 = 1u;

@fragment
fn lcd_fill_fragment(input: Varyings) -> DualOutput {
    var varyings = input;
    varyings.position = in_target(input.position);
    let clip = draw_clip_coverage(varyings);
    let quad = (varyings.flags >> QUAD_SHIFT) & 3u;
    if quad == MASK + 1u && (varyings.flags & LCD_QUAD) != 0u {
        let color = varyings.color * clip;
        let offset = vec2<u32>(vec2<i32>(floor(varyings.position.xy)) - vec2<i32>(varyings.rect.xy));
        return lcd_output(color, textureLoad(mask_texture, vec2<u32>(varyings.rect.zw) + offset, 0));
    }
    let color = fill_color(varyings, clip);
    return DualOutput(color, vec4<f32>(color.a));
}
