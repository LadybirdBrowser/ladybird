/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css_pixels::CssPixels;
use crate::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize};
use libgfx_rust::{FloatPoint, FloatSize, IntPoint, IntRect, IntSize};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DevicePixelConverter {
    device_pixels_per_css_pixel: f64,
}

#[inline]
fn to_device_pixels(value: f64) -> i32 {
    value as i32
}

/// The nearest whole device pixel to `position`, and the one after it for a position halfway between two, so that a
/// position rounds the same way from every origin that is a whole number of device pixels away.
#[inline]
pub fn rounded_device_position(position: f64) -> f64 {
    (position + 0.5).floor()
}

impl DevicePixelConverter {
    pub const fn new(device_pixels_per_css_pixel: f64) -> Self {
        Self {
            device_pixels_per_css_pixel,
        }
    }

    pub const fn device_pixels_per_css_pixel(&self) -> f64 {
        self.device_pixels_per_css_pixel
    }

    pub fn float_device_pixels(&self, css_pixels: CssPixels) -> f32 {
        (css_pixels.to_double() * self.device_pixels_per_css_pixel) as f32
    }

    /// Where `css_pixels` lies in device pixels. Multiplying by a ratio that is not a power of two rounds differently at
    /// different distances from the origin, so what is within that error of a whole or a half device pixel lies on it.
    #[inline]
    fn device_position(&self, css_pixels: f64) -> f64 {
        const LARGEST_MULTIPLICATION_ERROR: f64 = 1.0 / (1 << 20) as f64;
        let position = css_pixels * self.device_pixels_per_css_pixel;
        let nearest_half = rounded_device_position(position * 2.0) / 2.0;
        if (position - nearest_half).abs() < LARGEST_MULTIPLICATION_ERROR {
            nearest_half
        } else {
            position
        }
    }

    /// The device pixel that `css_pixels` lies on, for one coordinate of a position. The device pixels that a length
    /// covers are `rounded_device_pixels()`.
    pub fn rounded_device_coordinate(&self, css_pixels: CssPixels) -> i32 {
        to_device_pixels(rounded_device_position(self.device_position(css_pixels.to_double())))
    }

    pub fn floored_device_coordinate(&self, css_pixels: CssPixels) -> i32 {
        to_device_pixels(self.device_position(css_pixels.to_double()).floor())
    }

    pub fn rounded_device_pixels(&self, css_pixels: CssPixels) -> i32 {
        to_device_pixels((css_pixels.to_double() * self.device_pixels_per_css_pixel).round())
    }

    pub fn enclosing_device_pixels(&self, css_pixels: CssPixels) -> i32 {
        to_device_pixels((css_pixels.to_double() * self.device_pixels_per_css_pixel).ceil())
    }

    /// A width snapped as a border width is a whole number of device pixels, which the nearest CSS pixel value only
    /// approximates, so it rounds to them rather than enclosing them; a nonzero width still covers at least one.
    pub fn border_width_device_pixels(&self, css_pixels: CssPixels) -> i32 {
        let device_pixels = self.rounded_device_pixels(css_pixels);
        if device_pixels == 0 && css_pixels > CssPixels::default() {
            return 1;
        }
        device_pixels
    }

    pub fn floored_device_pixels(&self, css_pixels: CssPixels) -> i32 {
        to_device_pixels((css_pixels.to_double() * self.device_pixels_per_css_pixel).floor())
    }

    pub fn float_device_point(&self, point: CssPixelPoint) -> FloatPoint {
        FloatPoint {
            x: (point.x.to_double() * self.device_pixels_per_css_pixel) as f32,
            y: (point.y.to_double() * self.device_pixels_per_css_pixel) as f32,
        }
    }

    pub fn float_device_size(&self, size: CssPixelSize) -> FloatSize {
        FloatSize {
            width: (size.width.to_double() * self.device_pixels_per_css_pixel) as f32,
            height: (size.height.to_double() * self.device_pixels_per_css_pixel) as f32,
        }
    }

    pub fn rounded_device_point(&self, point: CssPixelPoint) -> IntPoint {
        IntPoint {
            x: self.rounded_device_coordinate(point.x),
            y: self.rounded_device_coordinate(point.y),
        }
    }

    pub fn enclosing_device_rect(&self, rect: CssPixelRect) -> IntRect {
        let x = self.device_position(rect.x.to_double()).floor();
        let y = self.device_position(rect.y.to_double()).floor();
        let right = self.device_position(rect.x.to_double() + rect.width.to_double()).ceil();
        let bottom = self
            .device_position(rect.y.to_double() + rect.height.to_double())
            .ceil();
        IntRect {
            x: to_device_pixels(x),
            y: to_device_pixels(y),
            width: if rect.width > CssPixels::default() {
                to_device_pixels(right - x)
            } else {
                0
            },
            height: if rect.height > CssPixels::default() {
                to_device_pixels(bottom - y)
            } else {
                0
            },
        }
    }

    pub fn rounded_device_rect(&self, rect: CssPixelRect) -> IntRect {
        let rounded = |css_pixels: f64| rounded_device_position(self.device_position(css_pixels));
        let x = rounded(rect.x.to_double());
        let y = rounded(rect.y.to_double());
        IntRect {
            x: to_device_pixels(x),
            y: to_device_pixels(y),
            width: to_device_pixels(rounded(rect.x.to_double() + rect.width.to_double()) - x),
            height: to_device_pixels(rounded(rect.y.to_double() + rect.height.to_double()) - y),
        }
    }

    pub fn rounded_device_size(&self, size: CssPixelSize) -> IntSize {
        IntSize {
            width: to_device_pixels((size.width.to_double() * self.device_pixels_per_css_pixel).round()),
            height: to_device_pixels((size.height.to_double() * self.device_pixels_per_css_pixel).round()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enclosing_rect_covers_fractional_far_edges() {
        for (scale, x, y, width, height, expected) in [
            (1.0, 0.75, 0.75, 200.0, 200.0, IntRect::new(0, 0, 201, 201)),
            (1.0, -0.25, -0.25, 200.0, 200.0, IntRect::new(-1, -1, 201, 201)),
            (2.0, 0.75, 0.75, 200.0, 200.0, IntRect::new(1, 1, 401, 401)),
            (1.5, 0.5, 0.5, 10.0, 20.0, IntRect::new(0, 0, 16, 31)),
            (1.0, 10.0, 20.0, 200.0, 100.0, IntRect::new(10, 20, 200, 100)),
            (1.0, 0.75, 0.75, 0.0, 0.0, IntRect::new(0, 0, 0, 0)),
            (1.0, 0.75, 0.75, 0.0, 200.0, IntRect::new(0, 0, 0, 201)),
            (1.0, 0.75, 0.75, -0.25, 200.0, IntRect::new(0, 0, 0, 201)),
        ] {
            let rect = CssPixelRect::new(
                CssPixels::nearest_value_for(x),
                CssPixels::nearest_value_for(y),
                CssPixels::nearest_value_for(width),
                CssPixels::nearest_value_for(height),
            );
            assert_eq!(DevicePixelConverter::new(scale).enclosing_device_rect(rect), expected);
        }
    }
    #[test]
    fn positions_round_the_same_from_every_origin_a_whole_number_of_device_pixels_away() {
        for (ratio, origin_step) in [
            (0.5, 128),
            (0.75, 256),
            (1.0, 64),
            (1.1, 640),
            (1.25, 256),
            (1.5, 128),
            (1.7, 640),
            (2.0, 32),
            (2.2, 320),
            (3.3, 640),
        ] {
            let converter = DevicePixelConverter::new(ratio);
            let device_pixels_per_step = (f64::from(origin_step) / 64.0 * ratio).round() as i32;
            for raw in (-1300..1300).step_by(7).chain((-1280..1280).step_by(32)) {
                let rect = CssPixelRect::new(
                    CssPixels::from_raw(raw),
                    CssPixels::from_raw(-raw),
                    CssPixels::from_raw(raw.abs() + 5),
                    CssPixels::from_raw(raw.abs() + 32),
                );
                for steps in [-1000, -3, -1, 1, 2, 777] {
                    let origin = CssPixels::from_raw(steps * origin_step);
                    let device_origin = steps * device_pixels_per_step;
                    let moved = rect.translated(origin, origin);
                    let moved_by_device_pixels = |rect: IntRect| rect.translated(device_origin, device_origin);
                    assert_eq!(
                        converter.rounded_device_rect(moved),
                        moved_by_device_pixels(converter.rounded_device_rect(rect)),
                        "ratio {ratio}, {rect:?} moved by {steps} steps"
                    );
                    assert_eq!(
                        converter.enclosing_device_rect(moved),
                        moved_by_device_pixels(converter.enclosing_device_rect(rect)),
                        "ratio {ratio}, {rect:?} moved by {steps} steps"
                    );
                    assert_eq!(
                        converter.floored_device_coordinate(moved.x),
                        converter.floored_device_coordinate(rect.x) + device_origin
                    );
                }
            }
        }
    }
}
