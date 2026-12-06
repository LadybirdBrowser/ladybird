/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Easing functions: the flat descriptor a host hands across FFI, an owned form that outlives the
//! host's storage, and the evaluation of the owned form.

use libipc_rust::wire::{Decode, Encode};

pub const STEP_POSITION_JUMP_START: u8 = 0;
pub const STEP_POSITION_JUMP_NONE: u8 = 2;
pub const STEP_POSITION_JUMP_BOTH: u8 = 3;
pub const STEP_POSITION_START: u8 = 4;
const MAXIMUM_STEP_POSITION: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[repr(u8)]
pub enum FfiEasingKind {
    Linear,
    CubicBezier,
    Steps,
}

#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[repr(C)]
pub struct FfiLinearEasingPoint {
    pub input: f64,
    pub output: f64,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct FfiEasingDescriptor {
    pub kind: FfiEasingKind,
    pub linear_points: *const FfiLinearEasingPoint,
    pub linear_point_count: usize,
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub interval_count: i32,
    pub step_position: u8,
}

/// An easing function that owns its control points, for values that outlive the descriptor they
/// were handed in.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub enum Easing {
    Linear(Vec<FfiLinearEasingPoint>),
    CubicBezier { x1: f64, y1: f64, x2: f64, y2: f64 },
    Steps { interval_count: i32, position: u8 },
}

impl Default for Easing {
    /// The `linear` keyword.
    fn default() -> Self {
        Self::Linear(vec![
            FfiLinearEasingPoint {
                input: 0.0,
                output: 0.0,
            },
            FfiLinearEasingPoint {
                input: 1.0,
                output: 1.0,
            },
        ])
    }
}

impl Easing {
    /// # Safety
    ///
    /// The descriptor's linear point range must be live when its kind is linear.
    pub unsafe fn from_descriptor(descriptor: &FfiEasingDescriptor) -> Self {
        match descriptor.kind {
            FfiEasingKind::Linear if descriptor.linear_point_count == 0 => Self::Linear(Vec::new()),
            // SAFETY: The caller guarantees the point range is live for a linear descriptor.
            FfiEasingKind::Linear => Self::Linear(
                unsafe { ak::slice_from_raw_parts(descriptor.linear_points, descriptor.linear_point_count) }.to_vec(),
            ),
            FfiEasingKind::CubicBezier => Self::CubicBezier {
                x1: descriptor.x1,
                y1: descriptor.y1,
                x2: descriptor.x2,
                y2: descriptor.y2,
            },
            FfiEasingKind::Steps => Self::Steps {
                interval_count: descriptor.interval_count,
                position: descriptor.step_position,
            },
        }
    }

    /// The descriptor of the function, which borrows its control points.
    #[must_use]
    pub fn descriptor(&self) -> FfiEasingDescriptor {
        let mut descriptor = FfiEasingDescriptor {
            kind: self.kind(),
            linear_points: std::ptr::null(),
            linear_point_count: 0,
            x1: 0.0,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
            interval_count: 0,
            step_position: 0,
        };
        match self {
            Self::Linear(points) => {
                descriptor.linear_points = points.as_ptr();
                descriptor.linear_point_count = points.len();
            }
            &Self::CubicBezier { x1, y1, x2, y2 } => {
                descriptor.x1 = x1;
                descriptor.y1 = y1;
                descriptor.x2 = x2;
                descriptor.y2 = y2;
            }
            &Self::Steps {
                interval_count,
                position,
            } => {
                descriptor.interval_count = interval_count;
                descriptor.step_position = position;
            }
        }
        descriptor
    }

    pub fn kind(&self) -> FfiEasingKind {
        match self {
            Self::Linear(_) => FfiEasingKind::Linear,
            Self::CubicBezier { .. } => FfiEasingKind::CubicBezier,
            Self::Steps { .. } => FfiEasingKind::Steps,
        }
    }

    pub fn evaluate_at(&self, input_progress: f64, before_flag: bool) -> f64 {
        match self {
            Self::Linear(points) => evaluate_linear_easing(points, input_progress, before_flag),
            Self::CubicBezier { x1, y1, x2, y2 } => evaluate_cubic_bezier_easing(*x1, *y1, *x2, *y2, input_progress),
            Self::Steps {
                interval_count,
                position,
            } => evaluate_steps_easing(*interval_count, *position, input_progress, before_flag),
        }
    }

    /// The lowest and the highest output the function gives for an input progress from `lowest_input` to
    /// `highest_input`, with the before flag set or not.
    pub fn output_range_over(&self, lowest_input: f64, highest_input: f64) -> (f64, f64) {
        let mut lowest_output = f64::INFINITY;
        let mut highest_output = f64::NEG_INFINITY;
        let mut widen_to = |output: f64| {
            lowest_output = lowest_output.min(output);
            highest_output = highest_output.max(output);
        };
        for input in [lowest_input, highest_input] {
            widen_to(self.evaluate_at(input, false));
            widen_to(self.evaluate_at(input, true));
        }
        match self {
            // Between two inputs the output follows straight lines from one control point to the next.
            Self::Linear(points) => {
                for point in points {
                    if (lowest_input..=highest_input).contains(&point.input) {
                        widen_to(point.output);
                    }
                }
            }
            // Between the inputs 0 and 1 the output follows the curve, which turns where its derivative is zero, and
            // outside them a straight line.
            &Self::CubicBezier { y1, y2, .. } => {
                for input_at_end_of_curve in [0.0, 1.0] {
                    if (lowest_input..=highest_input).contains(&input_at_end_of_curve) {
                        widen_to(input_at_end_of_curve);
                    }
                }
                if lowest_input < 1.0 && highest_input > 0.0 {
                    for parameter in parameters_where_cubic_bezier_turns(y1, y2) {
                        widen_to(cubic_bezier_at(y1, y2, parameter));
                    }
                }
            }
            // The output never decreases as the input increases.
            Self::Steps { .. } => {}
        }
        (lowest_output, highest_output)
    }

    /// Whether the function can be evaluated: a linear function needs two or more finite points
    /// with non-decreasing inputs, a cubic bezier its x control points within [0, 1], and steps a
    /// positive interval count with a known position.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Linear(points) => {
                if points.len() < 2 {
                    return false;
                }
                let mut previous_input = f64::MIN;
                for point in points {
                    if !point.input.is_finite() || !point.output.is_finite() || point.input < previous_input {
                        return false;
                    }
                    previous_input = point.input;
                }
                true
            }
            Self::CubicBezier { x1, y1, x2, y2 } => {
                [x1, y1, x2, y2].iter().all(|value| value.is_finite())
                    && (0.0..=1.0).contains(x1)
                    && (0.0..=1.0).contains(x2)
            }
            Self::Steps {
                interval_count,
                position,
            } => *interval_count > 0 && *position <= MAXIMUM_STEP_POSITION,
        }
    }
}

pub fn evaluate_linear_easing(points: &[FfiLinearEasingPoint], input_progress: f64, before_flag: bool) -> f64 {
    // https://drafts.csswg.org/css-easing/#linear-easing-function-output
    // To calculate linear easing output progress for a given linear easing function func,
    // an input progress value inputProgress, and an optional before flag (defaulting to false),
    // perform the following:

    // 1. Let points be func’s control points.

    // 2. If points holds only a single item, return the output progress value of that item.
    if points.len() == 1 {
        return points[0].output;
    }

    // 3. If inputProgress matches the input progress value of the first point in points,
    // and the before flag is true, return the first point’s output progress value.
    if input_progress == points[0].input && before_flag {
        return points[0].output;
    }

    // 4. If inputProgress matches the input progress value of at least one point in points,
    // return the output progress value of the last such point.
    if let Some(point) = points.iter().rfind(|point| input_progress == point.input) {
        return point.output;
    }

    // 5. Otherwise, find two control points in points, A and B, which will be used for interpolation:
    let (a, b) = if input_progress < points[0].input {
        // 1. If inputProgress is smaller than any input progress value in points,
        // let A and B be the first two items in points.
        // If A and B have the same input progress value, return A’s output progress value.
        let (a, b) = (&points[0], &points[1]);
        if a.input == b.input {
            return a.output;
        }
        (a, b)
    } else if input_progress > points[points.len() - 1].input {
        // 2. If inputProgress is larger than any input progress value in points,
        // let A and B be the last two items in points.
        // If A and B have the same input progress value, return B’s output progress value.
        let (a, b) = (&points[points.len() - 2], &points[points.len() - 1]);
        if a.input == b.input {
            return b.output;
        }
        (a, b)
    } else {
        // 3. Otherwise, let A be the last control point whose input progress value is smaller than inputProgress,
        // and let B be the first control point whose input progress value is larger than inputProgress.
        let a = points
            .iter()
            .rfind(|point| point.input < input_progress)
            .expect("canonical linear easing has a preceding point");
        let b = points
            .iter()
            .find(|point| point.input > input_progress)
            .expect("canonical linear easing has a following point");
        (a, b)
    };

    // 6. Linearly interpolate (or extrapolate) inputProgress along the line defined by A and B, and return the result.
    let factor = (input_progress - a.input) / (b.input - a.input);
    a.output + factor * (b.output - a.output)
}

// The a, b and c of a·t³ + b·t² + c·t, which is a coordinate of the curve at the parameter t.
fn cubic_bezier_coefficients(first: f64, second: f64) -> (f64, f64, f64) {
    (
        1.0 - 3.0 * second + 3.0 * first,
        3.0 * second - 6.0 * first,
        3.0 * first,
    )
}

fn cubic_bezier_at(first: f64, second: f64, parameter: f64) -> f64 {
    let (a, b, c) = cubic_bezier_coefficients(first, second);
    (a * parameter * parameter * parameter) + (b * parameter * parameter) + (c * parameter)
}

/// The curve parameters strictly between 0 and 1 where `cubic_bezier_at(first, second, parameter)` stops rising or
/// falling.
fn parameters_where_cubic_bezier_turns(first: f64, second: f64) -> impl Iterator<Item = f64> {
    let (a, b, c) = cubic_bezier_coefficients(first, second);
    // The derivative is 3a·t² + 2b·t + c.
    let roots = if a.abs() < 1e-12 {
        [-c / (2.0 * b), f64::NAN]
    } else {
        let discriminant_root = (b * b - 3.0 * a * c).sqrt();
        [
            (-b + discriminant_root) / (3.0 * a),
            (-b - discriminant_root) / (3.0 * a),
        ]
    };
    roots
        .into_iter()
        .filter(|parameter| *parameter > 0.0 && *parameter < 1.0)
}

pub fn evaluate_cubic_bezier_easing(x1: f64, y1: f64, x2: f64, y2: f64, input_progress: f64) -> f64 {
    // https://drafts.csswg.org/css-easing-1/#cubic-bezier-algo
    // For input progress values outside the range [0, 1], the curve is extended infinitely using tangent of the curve
    // at the closest endpoint as follows:

    // - For input progress values less than zero,
    if input_progress < 0.0 {
        // 1. If the x value of P1 is greater than zero, use a straight line that passes through P1 and P0 as the
        //    tangent.
        if x1 > 0.0 {
            return y1 / x1 * input_progress;
        }

        // 2. Otherwise, if the x value of P2 is greater than zero, use a straight line that passes through P2 and P0 as
        //    the tangent.
        if x2 > 0.0 {
            return y2 / x2 * input_progress;
        }

        // 3. Otherwise, let the output progress value be zero for all input progress values in the range [-∞, 0).
        return 0.0;
    }

    // - For input progress values greater than one,
    if input_progress > 1.0 {
        // 1. If the x value of P2 is less than one, use a straight line that passes through P2 and P3 as the tangent.
        if x2 < 1.0 {
            return (1.0 - y2) / (1.0 - x2) * (input_progress - 1.0) + 1.0;
        }

        // 2. Otherwise, if the x value of P1 is less than one, use a straight line that passes through P1 and P3 as the
        //    tangent.
        if x1 < 1.0 {
            return (1.0 - y1) / (1.0 - x1) * (input_progress - 1.0) + 1.0;
        }

        // 3. Otherwise, let the output progress value be one for all input progress values in the range (1, ∞].
        return 1.0;
    }

    // The evaluation of this curve is covered in many sources such as [FUND-COMP-GRAPHICS].
    // NB: Use Newton-Raphson iteration to solve x(t) = inputProgress, then fall back to bisection.
    let derivative = |parameter: f64| {
        let (a, b, c) = cubic_bezier_coefficients(x1, x2);
        3.0 * a * parameter * parameter + 2.0 * b * parameter + c
    };
    let epsilon = 1e-7;
    let mut parameter = input_progress;
    for _ in 0..8 {
        let difference = cubic_bezier_at(x1, x2, parameter) - input_progress;
        if difference.abs() < epsilon {
            return cubic_bezier_at(y1, y2, parameter);
        }
        let derivative = derivative(parameter);
        if derivative.abs() < 1e-12 {
            break;
        }
        parameter -= difference / derivative;
    }

    let mut low = 0.0;
    let mut high = 1.0;
    parameter = input_progress;
    for _ in 0..64 {
        let value = cubic_bezier_at(x1, x2, parameter);
        if (value - input_progress).abs() < epsilon {
            return cubic_bezier_at(y1, y2, parameter);
        }
        if input_progress > value {
            low = parameter;
        } else {
            high = parameter;
        }
        parameter = (low + high) / 2.0;
    }
    cubic_bezier_at(y1, y2, parameter)
}

pub fn evaluate_steps_easing(interval_count: i32, position: u8, input_progress: f64, before_flag: bool) -> f64 {
    // https://drafts.csswg.org/css-easing-1/#step-easing-algo
    let mut current_step = (input_progress * f64::from(interval_count)).floor();

    // 2. If the step position property is one of:
    //    - jump-start,
    //    - jump-both,
    //    increment current step by one.
    if matches!(
        position,
        STEP_POSITION_JUMP_START | STEP_POSITION_START | STEP_POSITION_JUMP_BOTH
    ) {
        current_step += 1.0;
    }

    // 3. If both of the following conditions are true:
    //    - the before flag is set, and
    //    - input progress value × steps mod 1 equals zero (that is, if input progress value × steps is integral), then
    //    decrement current step by one.
    let step_progress = input_progress * f64::from(interval_count);
    if before_flag && step_progress.trunc() == step_progress {
        current_step -= 1.0;
    }

    // 4. If input progress value ≥ 0 and current step < 0, let current step be zero.
    if input_progress >= 0.0 && current_step < 0.0 {
        current_step = 0.0;
    }

    // 5. Calculate jumps based on the step position as follows:

    //    jump-start or jump-end -> steps
    //    jump-none -> steps - 1
    //    jump-both -> steps + 1
    let jumps = match position {
        STEP_POSITION_JUMP_NONE => interval_count - 1,
        STEP_POSITION_JUMP_BOTH => interval_count + 1,
        _ => interval_count,
    };

    // 6. If input progress value ≤ 1 and current step > jumps, let current step be jumps.
    if input_progress <= 1.0 && current_step > f64::from(jumps) {
        current_step = f64::from(jumps);
    }

    // 7. The output progress value is current step / jumps.
    current_step / f64::from(jumps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear_points(points: &[(f64, f64)]) -> Vec<FfiLinearEasingPoint> {
        points
            .iter()
            .map(|&(input, output)| FfiLinearEasingPoint { input, output })
            .collect()
    }

    fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64) -> Easing {
        Easing::CubicBezier { x1, y1, x2, y2 }
    }

    fn steps(interval_count: i32, position: u8) -> Easing {
        Easing::Steps {
            interval_count,
            position,
        }
    }

    #[test]
    fn evaluates_linear_easing() {
        let points = linear_points(&[(0.0, 0.0), (0.0, 0.5), (1.0, 1.0)]);
        assert_eq!(evaluate_linear_easing(&points, 0.0, true), 0.0);
        assert_eq!(evaluate_linear_easing(&points, 0.0, false), 0.5);
        assert_eq!(evaluate_linear_easing(&points, 0.5, false), 0.75);
    }

    #[test]
    fn evaluates_cubic_bezier_easing() {
        assert!((evaluate_cubic_bezier_easing(0.42, 0.0, 0.58, 1.0, 0.5) - 0.5).abs() < 1e-7);
        assert_eq!(evaluate_cubic_bezier_easing(0.5, 1.0, 1.0, 1.0, -0.5), -1.0);
    }

    #[test]
    fn evaluates_steps_easing() {
        assert_eq!(evaluate_steps_easing(4, 1, 0.5, false), 0.5);
        assert_eq!(evaluate_steps_easing(4, 1, 0.5, true), 0.25);
        assert_eq!(evaluate_steps_easing(4, STEP_POSITION_JUMP_START, 0.0, false), 0.25);
    }

    #[test]
    fn the_output_range_of_a_cubic_bezier_holds_where_the_curve_turns() {
        let overshooting = cubic_bezier(0.3, 1.6, 0.6, 1.0);
        let (lowest, highest) = overshooting.output_range_over(0.0, 1.0);
        assert_eq!(lowest, 0.0);
        assert!((highest - 1.110_204).abs() < 1e-6, "{highest}");
        for hundredth in 0..=100 {
            let output = overshooting.evaluate_at(f64::from(hundredth) / 100.0, false);
            assert!((lowest..=highest).contains(&output), "{output}");
        }

        let dipping_below_its_start = cubic_bezier(0.5, -1.0, 0.5, 1.0);
        let (lowest, highest) = dipping_below_its_start.output_range_over(0.0, 1.0);
        assert!(lowest < -0.2, "{lowest}");
        assert_eq!(highest, 1.0);

        assert_eq!(
            cubic_bezier(0.42, 0.0, 0.58, 1.0).output_range_over(0.0, 1.0),
            (0.0, 1.0)
        );
    }

    #[test]
    fn the_output_range_past_the_ends_of_an_easing_follows_how_it_goes_on() {
        // Past its ends a cubic bezier goes on along a straight line, here at twice the pace of the input.
        assert_eq!(
            cubic_bezier(0.5, 1.0, 1.0, 1.0).output_range_over(-0.5, 0.0),
            (-1.0, 0.0)
        );
        let rising_then_falling = Easing::Linear(linear_points(&[(0.0, 0.0), (0.5, 2.0), (1.0, 1.0)]));
        assert_eq!(rising_then_falling.output_range_over(0.0, 1.0), (0.0, 2.0));
        assert_eq!(rising_then_falling.output_range_over(0.75, 1.5), (0.0, 1.5));
        assert_eq!(steps(4, 1).output_range_over(0.0, 1.0), (0.0, 1.0));
        assert_eq!(steps(4, 1).output_range_over(0.0, 1.5), (0.0, 1.5));
    }

    #[test]
    fn an_owned_easing_is_what_its_descriptor_describes() {
        let easings = [
            Easing::Linear(linear_points(&[(0.0, 0.0), (1.0, 2.0)])),
            cubic_bezier(0.42, 0.0, 0.58, 1.0),
            steps(4, 1),
        ];
        for easing in &easings {
            assert!(easing.is_valid());
            let descriptor = easing.descriptor();
            assert_eq!(descriptor.kind, easing.kind());
            assert_eq!(unsafe { Easing::from_descriptor(&descriptor) }, *easing);
        }
    }

    #[test]
    fn validity_covers_each_kind() {
        let valid = [
            Easing::default(),
            cubic_bezier(0.5, -1.0, 0.5, 2.0),
            steps(4, MAXIMUM_STEP_POSITION),
        ];
        let invalid = [
            Easing::Linear(Vec::new()),
            Easing::Linear(linear_points(&[(0.0, 0.0)])),
            Easing::Linear(linear_points(&[(1.0, 0.0), (0.0, 1.0)])),
            Easing::Linear(linear_points(&[(0.0, 0.0), (1.0, f64::NAN)])),
            cubic_bezier(1.5, 0.0, 0.5, 1.0),
            cubic_bezier(0.5, f64::INFINITY, 0.5, 1.0),
            steps(0, 0),
            steps(4, MAXIMUM_STEP_POSITION + 1),
        ];
        for easing in &valid {
            assert!(easing.is_valid(), "{easing:?}");
        }
        for easing in &invalid {
            assert!(!easing.is_valid(), "{easing:?}");
        }
    }
}
