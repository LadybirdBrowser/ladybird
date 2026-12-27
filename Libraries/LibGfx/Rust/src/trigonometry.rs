/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Trigonometry for path construction and transforms.

use ak::math;

/// Sine and cosine of a float angle in radians. A few turns cover the usual case for
/// paths and rotations. Use AK's full range reduction for larger angles and non-finite inputs.
pub fn sincos(angle: f32) -> (f32, f32) {
    // At |x| <= 2^-12, sin(x) and cos(x) round to x and 1 in float, including signed zero.
    if angle.abs() <= 1.0 / 4096.0 {
        return (angle, 1.0);
    }
    if angle.abs() <= 16.0 {
        let (sine, cosine, x) = reduce_float(angle);

        // |x| < 0.0491. Evaluate the sine and cosine series together in double precision,
        // then rotate by the table entry before rounding either result to float.
        let y = x * x;
        let sin_tail = multiply_add(y, multiply_add(y, -1.0 / 5040.0, 1.0 / 120.0), -1.0 / 6.0);
        let cos_tail = multiply_add(y, multiply_add(y, -1.0 / 720.0, 1.0 / 24.0), -0.5);
        let s = multiply_add(y * x, sin_tail, x);
        let c = multiply_add(y, cos_tail, 1.0);
        let sin = multiply_add(s, cosine, c * sine);
        let cos = multiply_add(c, cosine, -s * sine);
        (sin as f32, cos as f32)
    } else {
        math::sincos(angle)
    }
}

/// Tangent of a float angle in radians.
pub fn tan(angle: f32) -> f32 {
    if angle.abs() <= 1.0 / 4096.0 {
        return angle;
    }
    if angle.abs() <= 16.0 {
        let (sine, cosine, x) = reduce_float(angle);
        // Use the continued fraction for tan(x) through the denominator 7.
        // Rotate its numerator and denominator before the only division.
        let y = x * x;
        let n = x * multiply_add(y, -10.0, 105.0);
        let d = multiply_add(y, y - 45.0, 105.0);
        (multiply_add(n, cosine, d * sine) / multiply_add(d, cosine, -n * sine)) as f32
    } else {
        math::tan(angle)
    }
}

#[inline]
fn reduce_float(angle: f32) -> (f64, f64, f64) {
    let angle = f64::from(angle);
    let (index, k) = nearest_rotation(angle);
    let (sine, cosine, ..) = ROTATIONS[index];
    let (x, _) = reduce(angle, k);
    (sine, cosine, x)
}

/// Sine and cosine of a double angle. Keep the low parts of both the table entry
/// and the reduced angle. If the error interval straddles a rounding boundary,
/// let AK compute both results at full precision.
pub fn sincos_f64(angle: f64) -> (f64, f64) {
    if angle.abs() <= 1.0 / 134_217_728.0 {
        return (angle, 1.0);
    }
    if angle.abs() <= 16.0 {
        let (index, k) = nearest_rotation(angle);
        let (sine, cosine, sine_low, cosine_low) = ROTATIONS[index];

        let (x, dx) = reduce(angle, k);
        let y = x * x;

        // For each nonzero constant term, the linear term is at most
        // (pi/64) / tan(pi/32) < 1/2 as large. The subtractions in the
        // residuals are therefore exact.
        let sin = multiply_add(x, cosine, sine);
        let cos = multiply_add(-x, sine, cosine);
        let sin_residual = multiply_add(x, cosine, sine - sin);
        let cos_residual = multiply_add(-x, sine, cosine - cos);

        // Taylor terms through x^9 and x^8 respectively, with x^3 and x^2 factored out.
        let sin_tail = multiply_add(
            y,
            multiply_add(y, multiply_add(y, 1.0 / 362_880.0, -1.0 / 5040.0), 1.0 / 120.0),
            -1.0 / 6.0,
        );
        let cos_tail = multiply_add(
            y,
            multiply_add(y, multiply_add(y, 1.0 / 40_320.0, -1.0 / 720.0), 1.0 / 24.0),
            -0.5,
        );
        let sin_low = multiply_add(dx, cosine, multiply_add(x, cosine_low, sine_low) + sin_residual);
        let cos_low = multiply_add(-dx, sine, multiply_add(-x, sine_low, cosine_low) + cos_residual);
        let sin_correction = multiply_add(y, multiply_add(sin_tail, cosine * x, cos_tail * sine), sin_low);
        let cos_correction = multiply_add(y, multiply_add(cos_tail, cosine, sin_tail * (-sine * x)), cos_low);

        // The quadratic term is at most y/2 times the table entry, the cubic
        // at most y*|x|/6. Allow eight unit roundoffs on the tails, including
        // truncation and the omitted products with the low parts. Scale the
        // remaining error with the component so the bound stays useful near
        // a quarter turn. There |x| >= |k| * 3.8e-18 and the three-part
        // reduction contributes less than |k| * 2e-40.
        const ROUNDING: f64 = f64::from_bits((1023 - 70) << 52);
        let relative = multiply_add(y, 4.0 * f64::EPSILON, ROUNDING);
        let mut sin_error = relative * (sine.abs() + x.abs());
        let mut cos_error = relative * (cosine.abs() + x.abs());
        if !HAS_FMA && index & 15 != 0 {
            // The residuals recover the rounding of the sums only. At a table
            // axis both multipliers are 0 or ±1, so the products are exact.
            sin_error += 0.5 * f64::EPSILON * (x * cosine).abs();
            cos_error += 0.5 * f64::EPSILON * (x * sine).abs();
        }
        let sin_upper = sin + (sin_correction + sin_error);
        let cos_upper = cos + (cos_correction + cos_error);
        if (sin_upper == sin + (sin_correction - sin_error)) & (cos_upper == cos + (cos_correction - cos_error)) {
            return (sin_upper, cos_upper);
        }
    }
    math::sincos(angle)
}

#[inline]
fn reduce(angle: f64, k: f64) -> (f64, f64) {
    // Split pi/32 twice after 37 significant bits. |k| <= 163, so the first
    // two products are exact. Recover the rounding error and include the
    // third part for the small component near a quarter turn.
    let high = multiply_add(-k, 0.098_174_770_424_520_83, angle);
    const MIDDLE: f64 = 1.602_090_094_739_972_4e-13;
    let x = multiply_add(-k, MIDDLE, high);
    let dx = multiply_add(-k, 6.601_874_416_867_142e-25, multiply_add(-k, MIDDLE, high - x));
    (x, dx)
}

#[inline]
fn nearest_rotation(angle: f64) -> (usize, f64) {
    // At 1.5 * 2^52 the spacing of doubles is one. Adding this bias rounds to
    // an integer and leaves the table index in the low six bits, even for
    // negative angles.
    const BIAS: f64 = 6_755_399_441_055_744.0;
    let rounded = multiply_add(angle, 32.0 / std::f64::consts::PI, BIAS);
    ((rounded.to_bits() & 63) as usize, rounded - BIAS)
}

const HAS_FMA: bool = cfg!(any(target_arch = "aarch64", target_feature = "fma"));

#[inline]
fn multiply_add(a: f64, b: f64, c: f64) -> f64 {
    // Avoid a call to fma on x86-64 targets without hardware support.
    if HAS_FMA { a.mul_add(b, c) } else { a * b + c }
}

/// sin(k pi/32), cos(k pi/32) and their residuals, generated by symmetry.
/// Each first-quadrant entry is the nearest double and the nearest double
/// to the difference between the exact value and that double.
const ROTATIONS: [(f64, f64, f64, f64); 64] = {
    const SINES: [(f64, f64); 17] = [
        (0.0, 0.0),
        (0.098_017_140_329_560_6, -1.634_582_362_244_256e-18),
        (0.195_090_322_016_128_28, -7.991_079_068_461_731e-18),
        (0.290_284_677_254_462_4, -1.892_797_870_777_425e-17),
        (0.382_683_432_365_089_8, -1.005_077_269_646_158_8e-17),
        (0.471_396_736_825_997_64, 6.516_678_136_069_013e-18),
        (0.555_570_233_019_602_2, 4.709_410_940_561_677e-17),
        (0.634_393_284_163_645_5, 1.042_090_192_928_003_5e-17),
        (std::f64::consts::FRAC_1_SQRT_2, -4.833_646_656_726_457e-17),
        (0.773_010_453_362_737, -3.256_590_703_364_977e-17),
        (0.831_469_612_302_545_2, 1.407_385_698_472_802_4e-18),
        (0.881_921_264_348_355, -1.984_324_840_589_056_2e-17),
        (0.923_879_532_511_286_7, 1.764_504_708_433_667_7e-17),
        (0.956_940_335_732_208_8, 4.055_386_986_187_57e-17),
        (0.980_785_280_403_230_4, 1.854_693_999_782_500_6e-17),
        (0.995_184_726_672_196_9, -4.248_691_367_830_441e-17),
        (1.0, 0.0),
    ];
    let mut table = [(0.0, 0.0, 0.0, 0.0); 64];
    let mut i = 0;
    while i < 16 {
        let (s, sl) = SINES[i];
        let (c, cl) = SINES[16 - i];
        table[i] = (s, c, sl, cl);
        table[i + 16] = (c, -s, cl, -sl);
        table[i + 32] = (-s, -c, -sl, -cl);
        table[i + 48] = (-c, s, -cl, sl);
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn check(angle: f32) {
        let (sine, cosine) = sincos(angle);
        let (expected_sine, expected_cosine) = math::sincos(angle);
        assert_eq!(sine.to_bits(), expected_sine.to_bits(), "sin({angle})");
        assert_eq!(cosine.to_bits(), expected_cosine.to_bits(), "cos({angle})");
        assert_eq!(tan(angle).to_bits(), math::tan(angle).to_bits(), "tan({angle})");
    }

    #[test]
    fn matches_ak_at_reduction_boundaries() {
        for angle in [
            0.0,
            f32::from_bits(1),
            f32::MIN_POSITIVE,
            1.0 / 4096.0,
            // Just above 9*pi/2 the exact tangent is within 0.0023 of a rounding boundary.
            f32::from_bits(0x4162_31d6),
            15.701_078,
            16.0,
            f32::MAX,
        ] {
            for nearby in [angle.next_down(), angle, angle.next_up()] {
                check(nearby);
                check(-nearby);
            }
        }
        // Check the centers and edges of every table interval, including whole quarter turns.
        for i in -326..=326 {
            let angle = i as f32 * (PI / 64.0);
            check(angle.next_down());
            check(angle);
            check(angle.next_up());
        }
    }

    #[test]
    fn double_precision_at_reduction_boundaries() {
        let check = |angle: f64| {
            let (sine, cosine) = sincos_f64(angle);
            let (expected_sine, expected_cosine) = math::sincos(angle);
            assert_eq!(sine.to_bits(), expected_sine.to_bits(), "sin({angle})");
            assert_eq!(cosine.to_bits(), expected_cosine.to_bits(), "cos({angle})");
        };
        let boundaries = [0.0, f64::MIN_POSITIVE, 1.0 / 134_217_728.0, 16.0, f64::MAX];
        let intervals = (0..=652).map(|i| f64::from(i) * (std::f64::consts::PI / 128.0));
        let near_quarter_turns = (1..=10).flat_map(|i| {
            let center = f64::from(i) * std::f64::consts::FRAC_PI_2;
            (5..=54).flat_map(move |exponent| {
                let offset = f64::from_bits((1023 - exponent) << 52);
                [center - offset, center + offset]
            })
        });
        for angle in boundaries.into_iter().chain(intervals).chain(near_quarter_turns) {
            for nearby in [angle.next_down(), angle, angle.next_up()] {
                check(nearby);
                check(-nearby);
            }
        }
    }

    #[test]
    fn non_finite_angles_give_nan() {
        for angle in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (sine, cosine) = sincos(angle);
            assert!(sine.is_nan() && cosine.is_nan());
            assert!(tan(angle).is_nan());
        }
        for angle in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (sine, cosine) = sincos_f64(angle);
            assert!(sine.is_nan() && cosine.is_nan());
        }
    }
}
