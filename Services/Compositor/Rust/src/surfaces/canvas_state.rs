/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Clip bounds are in pixels of the target. A layer with its own texture maps draws and clips into that texture's space.

use libgfx_rust::IntRect;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Edges {
    pub const EMPTY: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    pub fn of(rect: IntRect) -> Self {
        Self {
            left: rect.x,
            top: rect.y,
            right: rect.x.wrapping_add(rect.width),
            bottom: rect.y.wrapping_add(rect.height),
        }
    }

    pub fn to_int_rect(self) -> IntRect {
        IntRect::new(
            self.left,
            self.top,
            self.right.wrapping_sub(self.left),
            self.bottom.wrapping_sub(self.top),
        )
    }

    pub fn is_empty(self) -> bool {
        let width = i64::from(self.right) - i64::from(self.left);
        let height = i64::from(self.bottom) - i64::from(self.top);
        width <= 0 || height <= 0 || i32::try_from(width | height).is_err()
    }

    pub fn intersected(self, other: Self) -> Self {
        let edges = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if edges.is_empty() { Self::EMPTY } else { edges }
    }
}

/// The nearest whole number, halves up, so that a move by whole pixels moves the result by as much.
pub fn round_to_int(value: f32) -> i32 {
    saturate_to_int((f64::from(value) + 0.5).floor() as f32)
}

fn saturate_to_int(value: f32) -> i32 {
    const LARGEST: f32 = 2_147_483_520.0;
    let value = if value < LARGEST { value } else { LARGEST };
    let value = if value > -LARGEST { value } else { -LARGEST };
    value as i32
}
