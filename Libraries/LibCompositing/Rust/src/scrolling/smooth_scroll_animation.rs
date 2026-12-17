/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{ScrollAnimationKind, min};
use ak::math;
use ak::time::Duration;
use libgfx_rust::FloatPoint;

// During a momentum scroll, each frame moves this fraction of the distance of the frame before it.
pub const MOMENTUM_DISTANCE_SHARE_PER_FRAME: f64 = 0.92;
pub const MOMENTUM_FRAME_DURATION_IN_SECONDS: f64 = 0.016;
pub const MAXIMUM_MOMENTUM_DURATION_IN_SECONDS: f64 = 5.0;

// Home and End should feel just as quick on long pages as on short ones.
const KEYBOARD_SCROLL_DURATION_IN_SECONDS: f64 = 0.15;

// A smooth scroll takes a sixtieth of a second per square root of the pixels it covers along its longer axis.
const SMOOTH_SCROLL_DURATION_DIVISOR: f64 = 60.0;
const MAXIMUM_SMOOTH_SCROLL_DURATION_IN_SECONDS: f64 = 1.5;

// A wheel step takes longer the shorter its distance, within these bounds.
const MINIMUM_WHEEL_SCROLL_DURATION_IN_SECONDS: f64 = 0.1;
const MAXIMUM_WHEEL_SCROLL_DURATION_IN_SECONDS: f64 = 0.2;
const WHEEL_SCROLL_DISTANCE_COVERED_AT_MAXIMUM_DURATION: f64 = 120.0;
const WHEEL_SCROLL_DURATION_REDUCTION_PER_PIXEL: f64 = 1.0 / 3600.0;

// A smooth scroll eases with cubic-bezier(0.4, 0, 0, 1), which starts quickly and takes long to settle. Keyboard and
// wheel steps use ease-in-out, cubic-bezier(0.42, 0, 0.58, 1). Retargeting changes y1 to preserve the current speed.
const SMOOTH_SCROLL_CONTROL_POINTS_X: (f64, f64) = (0.4, 0.0);
const EASE_IN_OUT_CONTROL_POINTS_X: (f64, f64) = (0.42, 0.58);
const EASING_CONTROL_POINT_Y2: f64 = 1.0;

const MINIMUM_EASING_SLOPE: f64 = -1000.0;

#[derive(Default)]
pub struct Sample {
    pub offset: FloatPoint,
    pub complete: bool,
}

pub struct SmoothScrollAnimation {
    start_offset: FloatPoint,
    destination_offset: FloatPoint,
    pixels_per_css_pixel: f64,
    start_time: Duration,
    duration: Duration,
    kind: ScrollAnimationKind,
    easing_control_point_y1: f64,
    jumps: bool,
}

// https://drafts.csswg.org/css-easing/#cubic-bezier-algo
fn cubic_bezier(t: f64, p1: f64, p2: f64) -> f64 {
    3.0 * (1.0 - t) * (1.0 - t) * t * p1 + 3.0 * (1.0 - t) * t * t * p2 + t * t * t
}

fn cubic_bezier_derivative(t: f64, p1: f64, p2: f64) -> f64 {
    3.0 * (1.0 - t) * (1.0 - t) * p1 + 6.0 * (1.0 - t) * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

fn curve_parameter_for_progress(progress: f64, (x1, x2): (f64, f64)) -> f64 {
    // Find the curve parameter whose horizontal position is the progress: a few Newton steps usually land on it, and
    // bisection finishes the job when the slope gets too flat for them.
    let mut t = progress;
    for _ in 0..8 {
        let x = cubic_bezier(t, x1, x2) - progress;
        if x.abs() < 1e-7 {
            return t;
        }
        let slope = cubic_bezier_derivative(t, x1, x2);
        if slope.abs() < 1e-6 {
            break;
        }
        t -= x / slope;
    }
    let mut low = 0.0;
    let mut high = 1.0;
    while high - low > 1e-7 {
        t = (low + high) / 2.0;
        if cubic_bezier(t, x1, x2) < progress {
            low = t;
        } else {
            high = t;
        }
    }
    t
}

fn momentum_frames_for_distance(distance: f64) -> f64 {
    let frames = (-math::log(1.0 - distance * (1.0 - 1.0 / MOMENTUM_DISTANCE_SHARE_PER_FRAME))
        / math::log(MOMENTUM_DISTANCE_SHARE_PER_FRAME))
    .ceil();
    min(
        frames,
        MAXIMUM_MOMENTUM_DURATION_IN_SECONDS / MOMENTUM_FRAME_DURATION_IN_SECONDS,
    )
}

impl SmoothScrollAnimation {
    pub fn new(
        start_offset: FloatPoint,
        destination_offset: FloatPoint,
        pixels_per_css_pixel: f64,
        kind: ScrollAnimationKind,
    ) -> Self {
        assert!(pixels_per_css_pixel > 0.0);
        let mut animation = Self {
            start_offset,
            destination_offset,
            pixels_per_css_pixel,
            start_time: Duration::zero(),
            duration: Duration::zero(),
            kind,
            easing_control_point_y1: 0.0,
            jumps: false,
        };
        animation.duration = animation.duration_for_distance(destination_offset - start_offset);
        animation
    }

    /// While set, the animation reaches its destination on its next sample, and on the first sample after any retarget.
    pub fn set_jumps(&mut self, jumps: bool) {
        self.jumps = jumps;
        if jumps {
            self.duration = Duration::zero();
        }
    }

    fn duration_for_distance(&self, distance: FloatPoint) -> Duration {
        let horizontal_distance = distance.x as f64 / self.pixels_per_css_pixel;
        let vertical_distance = distance.y as f64 / self.pixels_per_css_pixel;
        let length = (horizontal_distance * horizontal_distance + vertical_distance * vertical_distance).sqrt();
        if length == 0.0 || self.jumps {
            return Duration::zero();
        }
        let duration_in_seconds = match self.kind {
            ScrollAnimationKind::Keyboard => KEYBOARD_SCROLL_DURATION_IN_SECONDS,
            ScrollAnimationKind::SmoothScroll => min(
                horizontal_distance.abs().max(vertical_distance.abs()).sqrt() / SMOOTH_SCROLL_DURATION_DIVISOR,
                MAXIMUM_SMOOTH_SCROLL_DURATION_IN_SECONDS,
            ),
            ScrollAnimationKind::Wheel => (MAXIMUM_WHEEL_SCROLL_DURATION_IN_SECONDS
                - (length - WHEEL_SCROLL_DISTANCE_COVERED_AT_MAXIMUM_DURATION)
                    * WHEEL_SCROLL_DURATION_REDUCTION_PER_PIXEL)
                .clamp(
                    MINIMUM_WHEEL_SCROLL_DURATION_IN_SECONDS,
                    MAXIMUM_WHEEL_SCROLL_DURATION_IN_SECONDS,
                ),
            ScrollAnimationKind::Momentum => momentum_frames_for_distance(length) * MOMENTUM_FRAME_DURATION_IN_SECONDS,
        };
        Duration::from_seconds_f64(duration_in_seconds)
    }

    fn control_points_x(&self) -> (f64, f64) {
        match self.kind {
            ScrollAnimationKind::SmoothScroll => SMOOTH_SCROLL_CONTROL_POINTS_X,
            ScrollAnimationKind::Keyboard | ScrollAnimationKind::Wheel | ScrollAnimationKind::Momentum => {
                EASE_IN_OUT_CONTROL_POINTS_X
            }
        }
    }

    fn eased_progress_at(&self, progress: f64) -> f64 {
        if self.kind == ScrollAnimationKind::Momentum {
            let frames = self.duration.to_seconds_f64() / MOMENTUM_FRAME_DURATION_IN_SECONDS;
            let frames_elapsed = progress * frames;
            return (1.0 - math::pow(MOMENTUM_DISTANCE_SHARE_PER_FRAME, frames_elapsed))
                / (1.0 - math::pow(MOMENTUM_DISTANCE_SHARE_PER_FRAME, frames));
        }

        // https://drafts.csswg.org/cssom-view/#smooth-scroll
        // A smooth scroll follows a user-agent-defined timing function.
        cubic_bezier(
            curve_parameter_for_progress(progress, self.control_points_x()),
            self.easing_control_point_y1,
            EASING_CONTROL_POINT_Y2,
        )
    }

    fn easing_slope_at(&self, progress: f64) -> f64 {
        if self.kind == ScrollAnimationKind::Momentum {
            let frames = self.duration.to_seconds_f64() / MOMENTUM_FRAME_DURATION_IN_SECONDS;
            let frames_elapsed = progress * frames;
            let decay = math::log(MOMENTUM_DISTANCE_SHARE_PER_FRAME);
            return -math::pow(MOMENTUM_DISTANCE_SHARE_PER_FRAME, frames_elapsed) * decay * frames
                / (1.0 - math::pow(MOMENTUM_DISTANCE_SHARE_PER_FRAME, frames));
        }
        let (x1, x2) = self.control_points_x();
        let t = curve_parameter_for_progress(progress, (x1, x2));
        let horizontal_slope = cubic_bezier_derivative(t, x1, x2);
        if horizontal_slope == 0.0 {
            return 0.0;
        }
        cubic_bezier_derivative(t, self.easing_control_point_y1, EASING_CONTROL_POINT_Y2) / horizontal_slope
    }

    fn velocity_at(&self, elapsed: Duration) -> FloatPoint {
        if self.duration.is_zero() {
            return FloatPoint::default();
        }
        let duration_in_seconds = self.duration.to_seconds_f64();
        let progress = ((elapsed - self.start_time).to_seconds_f64() / duration_in_seconds).clamp(0.0, 1.0);
        let speed_per_pixel = self.easing_slope_at(progress) / duration_in_seconds;
        let distance = self.destination_offset - self.start_offset;
        FloatPoint {
            x: (distance.x as f64 * speed_per_pixel) as f32,
            y: (distance.y as f64 * speed_per_pixel) as f32,
        }
    }

    pub fn sample(&self, elapsed: Duration) -> Sample {
        let elapsed_since_start = elapsed - self.start_time;
        if self.duration.is_zero() || elapsed_since_start >= self.duration {
            return Sample {
                offset: self.destination_offset,
                complete: true,
            };
        }
        let progress = (elapsed_since_start.to_seconds_f64() / self.duration.to_seconds_f64()).clamp(0.0, 1.0);
        let eased_progress = self.eased_progress_at(progress);
        // Subtract in f64 so a long scroll retains the fractional part of its destination.
        let interpolate = |start: f32, end: f32| (start as f64 + (end as f64 - start as f64) * eased_progress) as f32;
        Sample {
            offset: FloatPoint {
                x: interpolate(self.start_offset.x, self.destination_offset.x),
                y: interpolate(self.start_offset.y, self.destination_offset.y),
            },
            complete: false,
        }
    }

    pub fn retarget(&mut self, destination_offset: FloatPoint, elapsed: Duration) {
        if destination_offset == self.destination_offset {
            return;
        }
        let current_offset = self.sample(elapsed).offset;
        let remaining_distance = destination_offset - current_offset;
        let remaining_length = math::hypot(remaining_distance.x as f64, remaining_distance.y as f64);

        // Only the speed along the new path carries over.
        let mut velocity = 0.0;
        if remaining_length != 0.0 {
            let velocity_vector = self.velocity_at(elapsed);
            velocity = (velocity_vector.x as f64 * remaining_distance.x as f64
                + velocity_vector.y as f64 * remaining_distance.y as f64)
                / remaining_length;
        }
        let mut duration = self.duration_for_distance(remaining_distance);

        // The curve's starting slope is y1 / x1. Shorten the animation to preserve its speed without letting
        // y1 exceed y2, which would take the scroll past its destination.
        let (x1, _) = self.control_points_x();
        let maximum_slope = EASING_CONTROL_POINT_Y2 / x1;
        if velocity > 0.0 {
            duration = min(
                duration,
                Duration::from_seconds_f64(remaining_length / velocity * maximum_slope),
            );
        }
        self.start_offset = current_offset;
        self.destination_offset = destination_offset;
        self.start_time = elapsed;
        self.duration = duration;
        self.easing_control_point_y1 = 0.0;
        if duration.is_zero() || remaining_length == 0.0 {
            return;
        }

        // Rounding the duration to nanoseconds can put the slope just over the limit.
        let slope = velocity * duration.to_seconds_f64() / remaining_length;
        self.easing_control_point_y1 = x1 * slope.clamp(MINIMUM_EASING_SLOPE, maximum_slope);
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }
    pub fn destination_offset(&self) -> FloatPoint {
        self.destination_offset
    }
    pub fn kind(&self) -> ScrollAnimationKind {
        self.kind
    }

    /// Takes the scroll to another scale of device pixels per CSS pixel, as a zoom does, with `to_scale` taking an
    /// offset there. It keeps its pace, which is in CSS pixels.
    pub fn take_to_scale(&mut self, pixels_per_css_pixel: f64, to_scale: impl Fn(FloatPoint) -> FloatPoint) {
        assert!(pixels_per_css_pixel > 0.0);
        self.start_offset = to_scale(self.start_offset);
        self.destination_offset = to_scale(self.destination_offset);
        self.pixels_per_css_pixel = pixels_per_css_pixel;
    }

    /// Moves where the scroll comes from and goes to by the same distance, which keeps its pace.
    pub fn shift_by(&mut self, delta: FloatPoint) {
        self.start_offset.translate_by(delta);
        self.destination_offset.translate_by(delta);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smooth_scroll_to(x: f32) -> SmoothScrollAnimation {
        SmoothScrollAnimation::new(
            FloatPoint { x: 0.0, y: 0.0 },
            FloatPoint { x, y: 0.0 },
            1.0,
            ScrollAnimationKind::SmoothScroll,
        )
    }

    #[test]
    fn a_smooth_scroll_takes_longer_the_farther_it_goes() {
        assert!((smooth_scroll_to(900.0).duration().to_seconds_f64() - 0.5).abs() < 1e-9);
        assert!((smooth_scroll_to(3600.0).duration().to_seconds_f64() - 1.0).abs() < 1e-9);
        assert!((smooth_scroll_to(1_000_000.0).duration().to_seconds_f64() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn a_smooth_scroll_covers_most_of_its_distance_early() {
        let animation = smooth_scroll_to(900.0);
        let at_a_third = animation.sample(Duration::from_seconds_f64(0.5 / 3.0)).offset.x;
        assert!(at_a_third > 450.0, "{at_a_third}");
        assert!(at_a_third < 900.0, "{at_a_third}");
    }

    fn check_retarget_halfway_through_scroll(kind: ScrollAnimationKind, start_y: f32, original_y: f32, new_y: f32) {
        let point = |y| FloatPoint { x: 0.0, y };
        let mut animation = SmoothScrollAnimation::new(point(start_y), point(original_y), 1.0, kind);
        let elapsed = Duration::from_nanoseconds(animation.duration().to_nanoseconds() / 2);
        let mut previous_y = animation.sample(elapsed).offset.y;
        let velocity = animation.velocity_at(elapsed).y;
        animation.retarget(point(new_y), elapsed);

        assert_eq!(animation.sample(elapsed).offset.y, previous_y);
        assert!((animation.velocity_at(elapsed).y / velocity - 1.0).abs() < 1e-6);
        const STEPS: i64 = 1000;
        for step in 1..=STEPS {
            let since_retarget = Duration::from_nanoseconds(animation.duration().to_nanoseconds() * step / STEPS);
            let y = animation.sample(elapsed + since_retarget).offset.y;
            let range = previous_y.min(new_y)..=previous_y.max(new_y);
            assert!(range.contains(&y), "{previous_y} -> {y}");
            previous_y = y;
        }
        assert_eq!(previous_y, new_y);
    }

    #[test]
    fn a_retargeted_keyboard_scroll_does_not_overshoot() {
        // Press Up halfway through a scroll to the end of a long page.
        check_retarget_halfway_through_scroll(ScrollAnimationKind::Keyboard, 0.0, 1_000_000.0, 999_900.0);

        // A long scroll in the other direction must also stop at a fractional destination.
        check_retarget_halfway_through_scroll(ScrollAnimationKind::Keyboard, 1_000_000.0, 0.0, 100.0 + 1.0 / 64.0);
    }

    #[test]
    fn a_retargeted_wheel_scroll_does_not_overshoot() {
        check_retarget_halfway_through_scroll(ScrollAnimationKind::Wheel, 0.0, 480.0, 600.0);
    }
}
