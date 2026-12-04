/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The definitions of WebRTC/RTCSFrameSenderTransform.idl that the interfaces implemented in Rust use, and the
//! constructor of RTCSFrameSenderTransform, https://w3c.github.io/webrtc-encoded-transform/#sframe

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::interface::ConstructedCppCell;
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    fn web_rtc_sframe_sender_transform_create_for_constructor() -> *mut c_void;
}

// https://w3c.github.io/webrtc-encoded-transform/#enumdef-sframeciphersuite
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms, reason = "the names of the cipher suites")]
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the SFrame streams keep none of their options yet")
)]
pub(crate) enum SFrameCipherSuite {
    AES128CTRHMACSHA25680,
    AES128CTRHMACSHA25664,
    AES128CTRHMACSHA25632,
    AES128GCMSHA256128,
    AES256GCMSHA512128,
    AES256CTRHMACSHA51280,
    AES256CTRHMACSHA51264,
    AES256CTRHMACSHA51232,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-sframetransformoptions
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the SFrame streams keep none of their options yet")
)]
pub(crate) struct SFrameTransformOptions {
    pub(crate) cipher_suite: SFrameCipherSuite,
}

// https://w3c.github.io/webrtc-encoded-transform/#enumdef-sframetype
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the SFrame transforms keep none of their options yet")
)]
pub(crate) enum SFrameType {
    PerFrame,
    PerPacket,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcsframesendertransformoptions
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the SFrame transforms keep none of their options yet")
)]
pub(crate) struct RTCSFrameSenderTransformOptions {
    pub(crate) parent: SFrameTransformOptions,
    pub(crate) r#type: SFrameType,
}

/// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcsframesendertransform-rtcsframesendertransform
pub(crate) fn construct(_: &mut CallContext, _: RTCSFrameSenderTransformOptions) -> WebIdlResult<ConstructedCppCell> {
    // FIXME: RTCSFrameSenderTransform is a stub. Wire up the options once SFrame transforms are implemented.
    // SAFETY: LibWeb creates a new RTCSFrameSenderTransform.
    let transform = unsafe { web_rtc_sframe_sender_transform_create_for_constructor() };
    Ok(ConstructedCppCell(
        NonNull::new(transform).expect("LibWeb creates the transform"),
    ))
}
