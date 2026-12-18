/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCSessionDescription, https://w3c.github.io/webrtc-pc/#rtcsessiondescription-class

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Must, PrimitiveString, PropertyKey, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_into_abi, create_dictionary_object, set_dictionary_member,
};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::with_call_context;

// https://w3c.github.io/webrtc-pc/#dom-rtcsdptype
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCSdpType {
    Offer,
    Pranswer,
    Answer,
    Rollback,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescriptioninit
#[derive(Clone)]
pub(crate) struct RTCSessionDescriptionInit {
    pub(crate) r#type: RTCSdpType,
    pub(crate) sdp: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#dom-rtclocalsessiondescriptioninit
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "only RTCPeerConnection, in C++, takes the dictionary")
)]
pub(crate) struct RTCLocalSessionDescriptionInit {
    pub(crate) r#type: Option<RTCSdpType>,
    pub(crate) sdp: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#rtcsessiondescription-class
#[derive(Trace)]
pub(crate) struct RTCSessionDescription {
    #[gc(untraced = "an enum holds no cells")]
    r#type: RTCSdpType,
    sdp: Utf16String,
}

impl Wrappable for RTCSessionDescription {}

impl RTCSessionDescription {
    // https://w3c.github.io/webrtc-pc/#dom-sessiondescription
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        description_init_dict: RTCSessionDescriptionInit,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(allocate(cx.vm(), |_| Self {
            r#type: description_init_dict.r#type,
            sdp: description_init_dict.sdp,
        }))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescription-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCSdpType> {
        Ok(self.r#type)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescription-sdp
    pub(crate) fn sdp(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.sdp.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescription-tojson
    pub(crate) fn to_json(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCSessionDescriptionInit> {
        Ok(RTCSessionDescriptionInit {
            r#type: self.r#type,
            sdp: self.sdp.clone(),
        })
    }
}

/// A new RTCSessionDescription of the type and the SDP. Takes over the SDP.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_session_description_create(r#type: RTCSdpType, sdp: Utf16String) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| RTCSessionDescription { r#type, sdp }))
}

/// Resolves the promise with a new RTCSessionDescriptionInit of the type and the SDP, whose object is created in the
/// realm of the promise. Takes over the SDP.
///
/// # Safety
///
/// The promise must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_resolve_promise_with_session_description_init(
    promise: *mut c_void,
    r#type: RTCSdpType,
    sdp: Utf16String,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live promise.
    let promise = StoredPromise::from(unsafe { promise_from_abi(promise) });
    with_call_context(vm, promise.realm(), |cx| {
        // NB: The object has its type before its sdp, unlike that of a converted dictionary, whose members are in
        //     lexicographical order.
        let init = create_dictionary_object(cx);
        let type_name: &str = match r#type {
            RTCSdpType::Offer => "offer",
            RTCSdpType::Pranswer => "pranswer",
            RTCSdpType::Answer => "answer",
            RTCSdpType::Rollback => "rollback",
        };
        let type_value = Value::from_string(PrimitiveString::create_from_ascii(vm, type_name.as_bytes()));
        set_dictionary_member(
            cx,
            init,
            const { &PropertyKey::from_constant_string("type") },
            type_value,
        )
        .must();
        let sdp_value = sdp.to_js(cx).must();
        set_dictionary_member(cx, init, const { &PropertyKey::from_constant_string("sdp") }, sdp_value).must();
        promise.resolve(vm, Value::from_object(init));
    });
}
