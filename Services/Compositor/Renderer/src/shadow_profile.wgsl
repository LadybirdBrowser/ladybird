/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The distribution function of the sum of three uniform variables on [-1, 1], whose variance is 1: a piecewise cubic.
fn triple_box_distribution(t: f32) -> f32 {
    let near = abs(t);
    let far = max(3.0 - near, 0.0);
    let tail = select(far * far * far / 48.0, 0.5 - (3.0 * near - near * near * near / 3.0) / 8.0, near < 1.0);
    return select(1.0 - tail, tail, t < 0.0);
}
