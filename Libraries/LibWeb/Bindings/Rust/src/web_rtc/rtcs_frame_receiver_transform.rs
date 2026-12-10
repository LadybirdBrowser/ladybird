/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCSFrameReceiverTransform, https://w3c.github.io/webrtc-encoded-transform/#rtcsframereceivertransform

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::web_rtc::rtcs_frame_sender_transform::SFrameTransformOptions;

// https://w3c.github.io/webrtc-encoded-transform/#rtcsframereceivertransform
#[derive(Trace)]
pub(crate) struct RTCSFrameReceiverTransform {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
}

impl Wrappable for RTCSFrameReceiverTransform {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for RTCSFrameReceiverTransform {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl RTCSFrameReceiverTransform {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcsframereceivertransform-rtcsframereceivertransform
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, _: SFrameTransformOptions) -> WebIdlResult<Ref<Self>> {
        // FIXME: RTCSFrameReceiverTransform is a stub. Wire up the options once SFrame transforms are implemented.
        let transform = allocate(cx.vm(), |_| Self {
            event_target: CppEventTarget::new(),
            realm: cx.realm(),
        });
        transform.event_target.set_owner(transform);
        Ok(transform)
    }
}
