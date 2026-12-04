/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constructor of RTCSFrameReceiverTransform,
//! https://w3c.github.io/webrtc-encoded-transform/#rtcsframereceivertransform

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::interface::ConstructedCppCell;
use crate::bindings::{CallContext, WebIdlResult};
use crate::web_rtc::rtcs_frame_sender_transform::SFrameTransformOptions;

unsafe extern "C" {
    fn web_rtc_sframe_receiver_transform_create_for_constructor() -> *mut c_void;
}

/// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcsframereceivertransform-rtcsframereceivertransform
pub(crate) fn construct(_: &mut CallContext, _: SFrameTransformOptions) -> WebIdlResult<ConstructedCppCell> {
    // FIXME: RTCSFrameReceiverTransform is a stub. Wire up the options once SFrame transforms are implemented.
    // SAFETY: LibWeb creates a new RTCSFrameReceiverTransform.
    let transform = unsafe { web_rtc_sframe_receiver_transform_create_for_constructor() };
    Ok(ConstructedCppCell(
        NonNull::new(transform).expect("LibWeb creates the transform"),
    ))
}
