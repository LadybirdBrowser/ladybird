/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of PictureInPictureWindow that are implemented in Rust,
//! https://w3c.github.io/picture-in-picture/#interface-picture-in-picture-window

use core::ffi::c_void;

use libjs_rust::api::wrappable_of;

use crate::bindings::conversions::CppInterface;
use crate::bindings::{CallContext, WebIdlResult};

/// The state and the size of a Picture-in-Picture window, which C++ keeps.
#[repr(C)]
struct PictureInPictureWindowSize {
    is_open: bool,
    width: i32,
    height: i32,
}

unsafe extern "C" {
    fn web_picture_in_picture_window_size(window: *mut c_void) -> PictureInPictureWindowSize;
}

/// The state and the size of the window that the wrapper `this` wraps.
fn size(this: &CppInterface) -> PictureInPictureWindowSize {
    let window = wrappable_of(&this.wrapper()).expect("a wrapper of a PictureInPictureWindow wraps one");
    // SAFETY: The wrapper keeps the window alive.
    unsafe { web_picture_in_picture_window_size(window.as_ptr()) }
}

/// https://w3c.github.io/picture-in-picture/#dom-pictureinpicturewindow-width
pub(crate) fn width(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<i32> {
    // The width attribute MUST return the width in CSS pixels of the Picture-in-Picture window associated with
    // pictureInPictureElement if the state is opened. Otherwise, it MUST return 0.
    let size = size(this);
    Ok(if size.is_open { size.width } else { 0 })
}

/// https://w3c.github.io/picture-in-picture/#dom-pictureinpicturewindow-height
pub(crate) fn height(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<i32> {
    // The height attribute MUST return the height in CSS pixels of the Picture-in-Picture window associated with
    // pictureInPictureElement if the state is opened. Otherwise, it MUST return 0.
    let size = size(this);
    Ok(if size.is_open { size.height } else { 0 })
}
