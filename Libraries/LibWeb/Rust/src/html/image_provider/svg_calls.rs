/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the image readers ask of the document of an SVG image. The import is kept apart from what the DOM header is
//! generated from, as C++ declares it with its own types.

use core::ffi::c_void;
use core::ptr::NonNull;

unsafe extern "C" {
    /// Whether the root element of the SVG image has an active viewBox.
    pub(super) fn web_svg_image_has_active_view_box(root: NonNull<c_void>) -> bool;
}
