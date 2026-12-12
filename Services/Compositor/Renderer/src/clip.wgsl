/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Clips, see clip.rs. Each instance holds its clip as a u32: 0 for no clip, else the first texel of the data of the
// clip plus 1. An analytic clip stores a header, two fully covered boxes and the shapes.

// The kinds of clips and of shapes, as in clip.rs.
const CLIP_ANALYTIC: u32 = 0u;
const CLIP_MASK: u32 = 2u;
const SHAPE_POLYGON: u32 = 1u;

// The data texture is 2^10 = 1024 texels wide, as GRADIENT_TEXTURE_WIDTH in renderer.rs.
const CLIP_DATA_WIDTH_BITS: u32 = 10u;

// Group 0 holds the clip data. It comes first, so that a change of a group after it does not make the pass bind it again.
@group(0) @binding(0) var clip_data: texture_2d<f32>;
@group(0) @binding(1) var clip_mask_0: texture_2d<f32>;
@group(0) @binding(2) var clip_mask_1: texture_2d<f32>;
@group(0) @binding(3) var clip_mask_2: texture_2d<f32>;
@group(0) @binding(4) var clip_mask_3: texture_2d<f32>;

// The pixel of the larger target at the top-left texel of the part, in x and y. (0, 0) for whole targets and for the pages of masks.
@group(0) @binding(6) var<uniform> target_origin: vec4<f32>;

// The fragment position and the target origin are whole numbers or halves far below 2^24, so their sum is exact.
fn in_target(position: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(position.xy + target_origin.xy, position.zw);
}

fn clip_texel(index: u32) -> vec4<f32> {
    let width_mask = (1u << CLIP_DATA_WIDTH_BITS) - 1u;
    return textureLoad(clip_data, vec2<u32>(index & width_mask, index >> CLIP_DATA_WIDTH_BITS), 0);
}

// Returns the product of the coverages of the shapes of the clip whose header is at texel `header`, at a pixel. A
// mask of a clip holds this value at each pixel, times the coverages of its paths.
fn clip_shapes(header: u32, pixel: vec2<f32>) -> f32 {
    let count = u32(clip_texel(header).y);
    var index = header + 3u;
    var coverage = 1.0;
    for (var shape = 0u; shape < count; shape++) {
        let head = clip_texel(index);
        var value: f32;
        var repeats = 1.0;
        if u32(head.x) == SHAPE_POLYGON {
            let planes = u32(head.z);
            var inside = true;
            for (var plane = 1u; plane <= planes; plane++) {
                inside = inside && dot(clip_texel(index + plane).xyz, vec3<f32>(pixel, 1.0)) >= 0.0;
            }
            value = select(0.0, 1.0, inside);
            index += 1u + planes;
        } else {
            let rows = array<vec3<f32>, 3>(
                clip_texel(index + 1u).xyz,
                clip_texel(index + 2u).xyz,
                clip_texel(index + 3u).xyz,
            );
            let shape = Shape(rows, clip_texel(index + 4u), clip_texel(index + 5u), clip_texel(index + 6u));
            // A pixel that maps behind the viewer is not inside the shape.
            value = select(0.0, fill_coverage(shape, pixel), to_local(rows, pixel).z > 0.0);
            repeats = head.z;
            index += 7u;
        }
        // A rounded rect that repeats multiplies its coverage up to 3 times, as MAX_REPEATS in clip.rs.
        let factor = select(value, 1.0 - value, head.y != 0.0);
        let twice = select(factor, factor * factor, repeats >= 2.0);
        coverage *= select(twice, twice * factor, repeats >= 3.0);
        if coverage <= 0.0 {
            return 0.0;
        }
    }
    // NaN, from values too large for floats, clips the pixel.
    return select(0.0, min(coverage, 1.0), coverage > 0.0);
}

// The vertex stage of a draw reads them once, for boxed_clip_coverage().
struct ClipBoxes {
    rows: vec4<f32>,
    columns: vec4<f32>,
}

fn clip_boxes(clip: u32) -> ClipBoxes {
    let none = vec4<f32>(1.0, 1.0, 0.0, 0.0);
    if clip == 0u || u32(clip_texel(clip - 1u).x) != CLIP_ANALYTIC {
        return ClipBoxes(none, none);
    }
    return ClipBoxes(clip_texel(clip), clip_texel(clip + 1u));
}

override CLIPPED: bool = true;

fn clip_coverage(clip: u32, pixel: vec2<f32>) -> f32 {
    if !CLIPPED || clip == 0u {
        return 1.0;
    }
    let header = clip_texel(clip - 1u);
    let kind = u32(header.x);
    if kind >= CLIP_MASK {
        let texel = vec2<i32>(floor(pixel) + header.zw);
        switch kind - CLIP_MASK {
            case 0u: {
                return textureLoad(clip_mask_0, texel, 0).r;
            }
            case 1u: {
                return textureLoad(clip_mask_1, texel, 0).r;
            }
            case 2u: {
                return textureLoad(clip_mask_2, texel, 0).r;
            }
            default: {
                return textureLoad(clip_mask_3, texel, 0).r;
            }
        }
    }
    if kind == CLIP_ANALYTIC {
        let rows = clip_texel(clip);
        let columns = clip_texel(clip + 1u);
        if (all(pixel >= rows.xy) && all(pixel <= rows.zw)) || (all(pixel >= columns.xy) && all(pixel <= columns.zw)) {
            return 1.0;
        }
        return clip_shapes(clip - 1u, pixel);
    }
    // A clip whose mask did not fit leaves nothing.
    return 0.0;
}

fn boxed_clip_coverage(clip: u32, boxes: ClipBoxes, pixel: vec2<f32>) -> f32 {
    if !CLIPPED {
        return 1.0;
    }
    // The box test comes before the clip branch, so radv reads its varyings all at once, at the start of the shader.
    let rows = boxes.rows;
    let columns = boxes.columns;
    let inside_rows = all(pixel >= rows.xy) && all(pixel <= rows.zw);
    let inside = inside_rows || (all(pixel >= columns.xy) && all(pixel <= columns.zw));
    if clip == 0u || inside {
        return 1.0;
    }
    return clip_coverage(clip, pixel);
}
