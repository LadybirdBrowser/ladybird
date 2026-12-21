/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The functions through which C++ decodes paths and reads their contours.
//!
//! Only LibGfx's copy of this crate makes and frees these paths. Rust code builds and queries its
//! own paths with `Path`.

use super::encoding;
use super::geometry::PathGeometry;
use crate::geometry::FloatPoint;

/// The contours of a path, valid until the path changes or is destroyed. A path without geometry has
/// none.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct PathGeometryData {
    pub verbs: *const u8,
    pub verb_count: usize,
    pub points: *const FloatPoint,
    pub point_count: usize,
    pub conic_weights: *const f32,
    pub conic_weight_count: usize,
    pub fill_rule: u8,
}

/// No contours.
impl Default for PathGeometryData {
    fn default() -> Self {
        Self {
            verbs: std::ptr::null(),
            verb_count: 0,
            points: std::ptr::null(),
            point_count: 0,
            conic_weights: std::ptr::null(),
            conic_weight_count: 0,
            fill_rule: 0,
        }
    }
}

/// # Safety
/// `path` must be a path from this module that nothing uses afterwards, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_geometry_destroy(path: *mut PathGeometry) {
    if !path.is_null() {
        // SAFETY: The caller hands over the path, which path_geometry_decode() made from a Box.
        drop(unsafe { Box::from_raw(path) });
    }
}

/// The path that the bytes describe. Bytes that describe no path give an empty path.
///
/// # Safety
/// `bytes` must point to `count` bytes, or be null with a count of zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_geometry_decode(bytes: *const u8, count: usize) -> *mut PathGeometry {
    // SAFETY: Forwarded from the caller.
    let bytes = unsafe { ak::slice_from_raw_parts(bytes, count) };
    Box::into_raw(Box::new(encoding::decode(bytes).unwrap_or_default()))
}

impl PathGeometryData {
    pub fn of(geometry: &PathGeometry) -> Self {
        let (verbs, points, conic_weights) = geometry.contours();
        Self {
            verbs: verbs.as_ptr().cast::<u8>(),
            verb_count: verbs.len(),
            points: points.as_ptr(),
            point_count: points.len(),
            conic_weights: conic_weights.as_ptr(),
            conic_weight_count: conic_weights.len(),
            fill_rule: geometry.fill_rule() as u8,
        }
    }
}

/// # Safety
/// `path` must be a live path from this module, and `out_data` must point to room for the data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_geometry_data(path: *const PathGeometry, out_data: *mut PathGeometryData) {
    // SAFETY: Forwarded from the caller.
    let data = PathGeometryData::of(unsafe { &*path });
    // SAFETY: The caller passes room for the data.
    unsafe { std::ptr::write(out_data, data) };
}
