/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The error of a curve is measured in light encoded with the curve of sRGB, in eight-bit channel levels.

use super::icc_profile::{ToneCurve, parametric_value};
use ak::math::pow;

/// The curve of sRGB, IEC 61966-2-1, section 5.2.
pub const SRGB: [f64; 7] = [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045, 0.0, 0.0];

pub const LEVEL: f64 = 1.0 / 255.0;

pub const fn gamma(exponent: f64) -> [f64; 7] {
    [exponent, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]
}

/// The most samples of a table that an error is measured at, besides the 256 values of 8 bits.
const MAX_CHECKED_SAMPLES: usize = 4096;

/// Linear light encoded with the curve of sRGB. A negative value is encoded as its magnitude, with the sign kept.
fn encoded(linear: f64) -> f64 {
    let magnitude = linear.abs();
    let value = if magnitude <= 0.003_130_8 {
        12.92 * magnitude
    } else {
        1.055 * pow(magnitude, 1.0 / 2.4) - 0.055
    };
    value.copysign(linear)
}

/// The difference of two values of linear light, encoded. A value that is not a number makes it infinite.
fn encoded_difference(left: f64, right: f64) -> f64 {
    let difference = (encoded(left) - encoded(right)).abs();
    if difference.is_nan() { f64::INFINITY } else { difference }
}

/// The largest encoded difference between the parametric curve and the tone curve, at the 256 values of 8 bits and
/// at the samples of a table.
pub fn max_error(parameters: &[f64; 7], curve: &ToneCurve<'_>) -> f64 {
    let mut worst: f64 = 0.0;
    let mut check = |x: f64| worst = worst.max(encoded_difference(parametric_value(parameters, x), curve.value_at(x)));
    for level in 0..=255u8 {
        check(f64::from(level) * LEVEL);
    }
    if let ToneCurve::Table(bytes) = curve {
        let count = bytes.len() / 2;
        let step = count.div_ceil(MAX_CHECKED_SAMPLES).max(1);
        for index in (0..count).step_by(step) {
            check(index as f64 / (count - 1).max(1) as f64);
        }
    }
    worst
}
