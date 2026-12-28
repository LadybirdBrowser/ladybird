/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};
use std::ops::{Add, Mul, Neg, Sub};
use zerocopy::{Immutable, IntoBytes, TryFromBytes};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct IntPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Encode, Decode, liballocator::Element, Immutable, IntoBytes, TryFromBytes,
)]
#[repr(C)]
pub struct FloatPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FloatVector3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct IntSize {
    pub width: i32,
    pub height: i32,
}

impl IntSize {
    pub fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct FloatSize {
    pub width: f32,
    pub height: f32,
}

impl FloatSize {
    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct IntRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Encode, Decode, Immutable, IntoBytes, TryFromBytes)]
#[repr(C)]
pub struct FloatRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub enum Orientation {
    #[default]
    Horizontal,
    Vertical,
}

/// How a glyph run is set along its line: as horizontal text, or turned a quarter turn clockwise to run down a vertical
/// line, or a quarter turn counterclockwise to run up one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Immutable, IntoBytes, TryFromBytes)]
#[repr(i32)]
pub enum GlyphRunOrientation {
    #[default]
    Horizontal,
    Vertical,
    VerticalCounterclockwise,
}

impl FloatPoint {
    pub fn primary_offset_for_orientation(self, orientation: Orientation) -> f32 {
        match orientation {
            Orientation::Horizontal => self.x,
            Orientation::Vertical => self.y,
        }
    }

    pub fn set_primary_offset_for_orientation(&mut self, orientation: Orientation, value: f32) {
        match orientation {
            Orientation::Horizontal => self.x = value,
            Orientation::Vertical => self.y = value,
        }
    }

    pub fn is_zero(self) -> bool {
        self.x == 0.0 && self.y == 0.0
    }

    pub fn translate_by(&mut self, delta: Self) {
        self.x += delta.x;
        self.y += delta.y;
    }

    pub fn scaled(self, factor: f32) -> Self {
        Self {
            x: self.x * factor,
            y: self.y * factor,
        }
    }

    #[inline]
    pub fn distance_from(self, other: Self) -> f32 {
        if self == other {
            return 0.0;
        }
        vector_length(self.x - other.x, self.y - other.y)
    }
}

#[inline]
pub(crate) fn vector_length(x: f32, y: f32) -> f32 {
    // Both squares are exact in double precision. Only their sum and the
    // square root round. Near a float midpoint this can change the last bit.
    let a = f64::from(x);
    let b = f64::from(y);
    let length = (a * a + b * b).sqrt();

    // Conversion to a normal float discards 29 bits. The midpoint is 1 << 28
    // in those bits. Add one and ignore the lowest two bits to include the
    // adjacent doubles in the fallback as well.
    let near_midpoint = length.to_bits().wrapping_add(1) & 0x1fff_fffc == 1 << 28;
    if length >= f64::from(f32::MIN_POSITIVE) && !near_midpoint {
        length as f32
    } else {
        ak::math::hypot(x, y)
    }
}

impl Add for FloatPoint {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }
}

impl Sub for FloatPoint {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }
}

impl FloatVector3 {
    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    pub fn cross(self, other: Self) -> Self {
        Self {
            x: self.y * other.z - self.z * other.y,
            y: self.z * other.x - self.x * other.z,
            z: self.x * other.y - self.y * other.x,
        }
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }
}

impl Add for FloatVector3 {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }
}

impl Sub for FloatVector3 {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }
}

impl Mul<f32> for FloatVector3 {
    type Output = Self;

    fn mul(self, scalar: f32) -> Self {
        Self {
            x: self.x * scalar,
            y: self.y * scalar,
            z: self.z * scalar,
        }
    }
}

impl Neg for FloatVector3 {
    type Output = Self;

    fn neg(self) -> Self {
        Self {
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }
}

impl IntRect {
    pub fn primary_offset_for_orientation(self, orientation: Orientation) -> i32 {
        match orientation {
            Orientation::Horizontal => self.x,
            Orientation::Vertical => self.y,
        }
    }

    pub fn primary_size_for_orientation(self, orientation: Orientation) -> i32 {
        match orientation {
            Orientation::Horizontal => self.width,
            Orientation::Vertical => self.height,
        }
    }

    pub fn translate_primary_offset_for_orientation(&mut self, orientation: Orientation, delta: i32) {
        match orientation {
            Orientation::Horizontal => self.x += delta,
            Orientation::Vertical => self.y += delta,
        }
    }

    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }
    pub const fn right(self) -> i32 {
        self.x + self.width
    }
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }
    pub const fn contains_rect(self, other: Self) -> bool {
        self.x <= other.x && self.right() >= other.right() && self.y <= other.y && self.bottom() >= other.bottom()
    }
    pub const fn contains_point(self, point: IntPoint) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }
    pub const fn shrunken(self, top: i32, right: i32, bottom: i32, left: i32) -> Self {
        Self::new(
            self.x + left,
            self.y + top,
            self.width - (left + right),
            self.height - (top + bottom),
        )
    }
    pub const fn inflated(self, w: i32, h: i32) -> Self {
        Self::new(self.x - w / 2, self.y - h / 2, self.width + w, self.height + h)
    }
    pub const fn translated(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.width, self.height)
    }
    pub const fn inflated_edges(self, top: i32, right: i32, bottom: i32, left: i32) -> Self {
        Self::new(
            self.x - left,
            self.y - top,
            self.width + left + right,
            self.height + top + bottom,
        )
    }
    #[inline]
    pub fn united(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(left, top, right - left, bottom - top)
    }
    #[inline]
    pub fn intersected(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let right = self.right().min(other.right());
        let top = self.y.max(other.y);
        let bottom = self.bottom().min(other.bottom());
        if left >= right || top >= bottom {
            return Self::default();
        }
        Self::new(left, top, right - left, bottom - top)
    }
    pub const fn to_float(self) -> FloatRect {
        FloatRect::new(self.x as f32, self.y as f32, self.width as f32, self.height as f32)
    }
}

impl FloatRect {
    pub fn contains_vertically(self, y: f32) -> bool {
        y >= self.y && y < self.bottom()
    }

    pub fn contains_horizontally(self, x: f32) -> bool {
        x >= self.x && x < self.right()
    }

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }
    pub const fn from_array(values: [f32; 4]) -> Self {
        Self {
            x: values[0],
            y: values[1],
            width: values[2],
            height: values[3],
        }
    }
    pub fn inflated(self, width: f32, height: f32) -> Self {
        Self {
            x: self.x - width / 2.0,
            y: self.y - height / 2.0,
            width: self.width + width,
            height: self.height + height,
        }
    }
    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }
    pub fn intersected(self, other: Self) -> Self {
        let left = self.x.max(other.x);
        let right = self.right().min(other.right());
        let top = self.y.max(other.y);
        let bottom = self.bottom().min(other.bottom());
        if left > right || top > bottom {
            return Self::default();
        }
        Self::new(left, top, right - left, bottom - top)
    }
    pub fn united(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let left = if other.x < self.x { other.x } else { self.x };
        let top = if other.y < self.y { other.y } else { self.y };
        let right = if self.right() < other.right() {
            other.right()
        } else {
            self.right()
        };
        let bottom = if self.bottom() < other.bottom() {
            other.bottom()
        } else {
            self.bottom()
        };
        Self::new(left, top, right - left, bottom - top)
    }
    pub fn contains_rect(self, other: Self) -> bool {
        self.x <= other.x && self.right() >= other.right() && self.y <= other.y && self.bottom() >= other.bottom()
    }
    pub fn contains_point(self, point: FloatPoint) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }
    pub fn right(self) -> f32 {
        self.x + self.width
    }
    pub fn bottom(self) -> f32 {
        self.y + self.height
    }
    pub fn top_left(self) -> FloatPoint {
        FloatPoint { x: self.x, y: self.y }
    }
    pub fn top_right(self) -> FloatPoint {
        FloatPoint {
            x: self.right(),
            y: self.y,
        }
    }
    pub fn bottom_left(self) -> FloatPoint {
        FloatPoint {
            x: self.x,
            y: self.bottom(),
        }
    }
    pub fn bottom_right(self) -> FloatPoint {
        FloatPoint {
            x: self.right(),
            y: self.bottom(),
        }
    }
    pub fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
}

pub fn enclosing_int_rect(rect: FloatRect) -> IntRect {
    let x = rect.x.floor();
    let y = rect.y.floor();
    let right = rect.right().ceil();
    let bottom = rect.bottom().ceil();
    IntRect::new(x as i32, y as i32, (right - x) as i32, (bottom - y) as i32)
}

pub fn enclosed_int_rect(rect: FloatRect) -> IntRect {
    let x = rect.x.ceil();
    let y = rect.y.ceil();
    let right = rect.right().floor();
    let bottom = rect.bottom().floor();
    IntRect::new(x as i32, y as i32, (right - x) as i32, (bottom - y) as i32)
}
