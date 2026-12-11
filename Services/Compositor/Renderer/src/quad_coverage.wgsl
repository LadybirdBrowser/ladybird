/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */


// The kinds of quads. They must match QuadKind in instance.rs.
const SOLID: u32 = 0u;
// The coverage of pixel (x + i, y + j) is byte (source + i) * 4 + j of the alpha texture.
const ALPHA_COLUMNS: u32 = 1u;
const MASK: u32 = 2u;
const COLOR_MASK: u32 = 4u;

// The alpha texture is 2^11 = 2048 texels wide, as ALPHA_TEXTURE_WIDTH in renderer.rs.
const ALPHA_WIDTH_BITS: u32 = 11u;

fn whole_pixel_coverage(kind: u32, offset: vec2<u32>, source: vec2<u32>) -> f32 {
    if kind == ALPHA_COLUMNS {
        let index = (source.x + offset.x) * 4u + offset.y;
        let width_mask = (1u << ALPHA_WIDTH_BITS) - 1u;
        return textureLoad(alpha_texture, vec2<u32>(index & width_mask, index >> ALPHA_WIDTH_BITS), 0).r;
    }
    return textureLoad(mask_texture, source + offset, 0).r;
}
