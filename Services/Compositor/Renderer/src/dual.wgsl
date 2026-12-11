/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// This file comes first in modules that use dual-source blending, in place of destination.wgsl.
enable dual_source_blending;

// The blend mode of the pipeline, as BlendMode in draw.rs and blend.wgsl. Each pipeline sets it.
override DUAL_MODE: u32 = MULTIPLY;

// Here the value of the instance is the clip.
struct DestinationDraw {
    mode: u32,
    clip: u32,
}

fn destination_draw(clip: u32) -> DestinationDraw {
    return DestinationDraw(DUAL_MODE, clip);
}

struct BlendOutput {
    @location(0) @blend_src(0) color: vec4<f32>,
    @location(0) @blend_src(1) factor: vec4<f32>,
}

fn blend_output(draw: DestinationDraw, source: vec4<f32>, coverage: f32, pixel: vec2<f32>) -> BlendOutput {
    let color = source * coverage;
    switch draw.mode {
        case MULTIPLY: {
            return BlendOutput(color, vec4<f32>(vec3<f32>(1.0 - color.a) + color.rgb, 1.0));
        }
        case SOURCE_IN, SOURCE_OUT: {
            return BlendOutput(color, vec4<f32>(1.0 - coverage));
        }
        default: {
            return BlendOutput(color, vec4<f32>(1.0 - coverage + color.a));
        }
    }
}
