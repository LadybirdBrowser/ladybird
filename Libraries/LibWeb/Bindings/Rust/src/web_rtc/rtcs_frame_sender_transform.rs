/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The definitions of WebRTC/RTCSFrameSenderTransform.idl that the interfaces implemented in Rust use,
//! https://w3c.github.io/webrtc-encoded-transform/#sframe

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
