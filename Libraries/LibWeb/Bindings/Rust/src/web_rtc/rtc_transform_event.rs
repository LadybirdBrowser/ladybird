/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTransformEvent, https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;

// https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent
#[derive(Trace)]
pub(crate) struct RTCTransformEvent {
    event: CppEvent,
    transformer: Ref<RTCRtpScriptTransformer>,
}

impl Wrappable for RTCTransformEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCTransformEvent {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtctransformevent-transformer
    pub(crate) fn transformer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpScriptTransformer>> {
        Ok(self.transformer)
    }
}

/// The Event of a new rtctransform event in the realm of the settings object, of the transformer, for a
/// DedicatedWorkerGlobalScope to fire.
///
/// # Safety
///
/// `transformer` must be a live RTCRtpScriptTransformer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_transform_event_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    transformer: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let event = CppEvent::create_for_owner(realm, &Utf16String::from_ascii(b"rtctransform"), false, false, false);
    // SAFETY: The caller passes a live RTCRtpScriptTransformer.
    let transformer = unsafe { cell_from_abi::<RTCRtpScriptTransformer>(transformer) };
    let object = allocate(vm, |_| RTCTransformEvent { event, transformer });
    object.event.set_owner(object);
    object.event.as_ptr()
}
