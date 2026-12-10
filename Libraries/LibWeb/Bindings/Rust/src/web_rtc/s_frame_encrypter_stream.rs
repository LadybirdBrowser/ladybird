/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SFrameEncrypterStream, https://w3c.github.io/webrtc-encoded-transform/#sframeencrypterstream

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::web_rtc::rtcs_frame_sender_transform::SFrameTransformOptions;

// https://w3c.github.io/webrtc-encoded-transform/#sframeencrypterstream
// NB: Only its constructor makes one, which keeps none of the options yet.
#[derive(Trace)]
pub(crate) struct SFrameEncrypterStream {
    event_target: CppEventTarget,
}

impl Wrappable for SFrameEncrypterStream {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for SFrameEncrypterStream {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl SFrameEncrypterStream {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        _options: SFrameTransformOptions,
    ) -> WebIdlResult<Ref<SFrameEncrypterStream>> {
        let object = allocate(cx.vm(), |_| SFrameEncrypterStream {
            event_target: CppEventTarget::new(),
        });
        object.event_target.set_owner(object);
        Ok(object)
    }
}
