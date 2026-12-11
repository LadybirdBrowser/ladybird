/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The device needs dual-source blending for LCD glyphs. Each color channel gets its own coverage, and alpha uses source-over.
enable dual_source_blending;

struct DualOutput {
    @location(0) @blend_src(0) color: vec4<f32>,
    @location(0) @blend_src(1) factor: vec4<f32>,
}

fn lcd_output(color: vec4<f32>, coverage: vec4<f32>) -> DualOutput {
    return DualOutput(color * coverage, color.a * coverage);
}
