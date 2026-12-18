/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTransformEvent, https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;

// https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCTransformEvent {
    event: Event,
    transformer: Ref<RTCRtpScriptTransformer>,
}

impl Inherits<Event> for RTCTransformEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCTransformEvent {}

impl RTCTransformEvent {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtctransformevent-transformer
    pub(crate) fn transformer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpScriptTransformer>> {
        Ok(self.transformer)
    }
}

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
    let event =
        Event::new::<RTCTransformEvent>(realm, &Utf16String::from_ascii(b"rtctransform"), &EventInit::default());
    // SAFETY: The caller passes a live RTCRtpScriptTransformer.
    let transformer = unsafe { cell_from_abi::<RTCRtpScriptTransformer>(transformer) };
    cell_into_abi(allocate(vm, |_| RTCTransformEvent { event, transformer }))
}
