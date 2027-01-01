/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! We implement Chromium's nonstandard createEncodedStreams() with an RTCRtpScriptTransformer in the window's realm.
//! See WebRTC/EncodedStreams.cpp for frame delivery.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{GcRefCell, Trace, Value};

use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;
use crate::web_rtc::rtc_rtp_sender::RTCInsertableStreams;

unsafe extern "C" {
    /// Returns an owned reference to the transformer's new [[frameSource]].
    fn web_rtc_encoded_streams_create(settings_object: *mut c_void, transformer: *mut c_void) -> NonNull<c_void>;
    /// Stops frame delivery and releases the reference.
    fn web_rtc_encoded_streams_release(streams: NonNull<c_void>);
}

/// Owns one reference to the C++ EncodedStreams.
struct CppEncodedStreams(NonNull<c_void>);

impl Drop for CppEncodedStreams {
    fn drop(&mut self) {
        // SAFETY: This owns the reference.
        unsafe { web_rtc_encoded_streams_release(self.0) };
    }
}

#[derive(Default, Trace)]
pub(super) struct EncodedStreamsSlot {
    transformer: GcRefCell<Option<Ref<RTCRtpScriptTransformer>>>,
    #[gc(untraced)]
    streams: core::cell::RefCell<Option<CppEncodedStreams>>,
}

impl EncodedStreamsSlot {
    /// Only one call per sender or receiver may create streams.
    pub(super) fn create(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<RTCInsertableStreams> {
        if self.streams.borrow().is_some() {
            return Err(Exception::dom(
                "InvalidStateError",
                "The encoded streams were already created",
            ));
        }
        let transformer = RTCRtpScriptTransformer::create(cx, Value::UNDEFINED);
        let settings_object = settings_object_of_realm(cx.vm(), cx.realm());
        // SAFETY: The settings object and the transformer are live.
        let streams = unsafe { web_rtc_encoded_streams_create(settings_object.as_ptr(), cell_into_abi(transformer)) };
        *self.transformer.borrow_mut(cx.vm()) = Some(transformer);
        self.streams.replace(Some(CppEncodedStreams(streams)));
        Ok(RTCInsertableStreams {
            readable: Some(transformer.readable(cx)?),
            writable: Some(transformer.writable(cx)?),
        })
    }

    pub(super) fn exists(&self) -> bool {
        self.streams.borrow().is_some()
    }

    /// Returns null until the streams are created.
    pub(super) fn as_ptr(&self) -> *mut c_void {
        self.streams
            .borrow()
            .as_ref()
            .map_or(core::ptr::null_mut(), |streams| streams.0.as_ptr())
    }
}
