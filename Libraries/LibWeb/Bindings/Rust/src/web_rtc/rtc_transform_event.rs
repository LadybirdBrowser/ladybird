/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTransformEvent, https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, Trace, Vm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Wrappable, allocate};
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    fn web_rtc_rtp_script_transformer_wrap(realm: *mut c_void, transformer: *mut c_void) -> *mut c_void;
}

// https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent
#[derive(Trace)]
pub(crate) struct RTCTransformEvent {
    event: CppEvent,
    transformer: CppCell,
}

impl Wrappable for RTCTransformEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCTransformEvent {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtctransformevent-transformer
    pub(crate) fn transformer(&self, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
        // SAFETY: The realm and the transformer are live, and LibWeb returns the wrapper of the transformer.
        let wrapper =
            unsafe { web_rtc_rtp_script_transformer_wrap(cx.realm().as_ptr().cast(), self.transformer.as_ptr()) };
        // SAFETY: The wrapper is one of an RTCRtpScriptTransformer.
        Ok(unsafe { CppInterface::from_wrapper(Gc::<Object>::from_non_null(NonNull::new(wrapper.cast()).unwrap())) })
    }
}

/// The Event of a new rtctransform event in the realm, of the transformer, for a DedicatedWorkerGlobalScope to fire.
///
/// # Safety
///
/// `transformer` must be a live RTCRtpScriptTransformer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_transform_event_create(
    vm: &Vm,
    realm: Gc<Realm>,
    transformer: *mut c_void,
) -> *mut c_void {
    let event = CppEvent::create_for_owner(realm, &Utf16String::from_ascii(b"rtctransform"), false, false, false);
    // SAFETY: The caller passes a live RTCRtpScriptTransformer.
    let transformer = unsafe { CppCell::from_raw(transformer) };
    let object = allocate(vm, |_| RTCTransformEvent { event, transformer });
    object.event.set_owner(object);
    object.event.as_ptr()
}
