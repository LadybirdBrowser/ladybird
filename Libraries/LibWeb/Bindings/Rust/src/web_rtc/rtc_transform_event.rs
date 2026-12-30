/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTransformEvent, https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;

// https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCTransformEvent {
    event: Event,
    transformer: Ref<RTCRtpScriptTransformer>,
}

inherits_event!(RTCTransformEvent, Event, event);

impl Wrappable for RTCTransformEvent {}

impl RTCTransformEvent {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtctransformevent-transformer
    pub(crate) fn transformer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpScriptTransformer>> {
        Ok(self.transformer)
    }
}

/// Queues a global task on the DOM manipulation task source to fire an event named rtctransform at the global scope,
/// using RTCTransformEvent, with its transformer attribute set to the transformer.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_queue_a_transform_event(
    global_scope: &LentCppCell<cpp_class::EventTarget>,
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    transformer: &InterfaceCell,
) {
    let vm = global_scope.vm();
    let global = CppEnvironmentSettingsObject::from_lent(settings_object).global_object();
    let captures = (
        CppEventTarget::from_lent(global_scope),
        transformer.object::<RTCRtpScriptTransformer>(),
    );
    queue_a_global_task(
        vm,
        global,
        TaskSource::DOMManipulation,
        captures,
        |vm, (global_scope, transformer)| {
            let event =
                Event::new::<RTCTransformEvent>(&Utf16String::from_ascii(b"rtctransform"), &EventInit::default());
            global_scope.dispatch_event(allocate(vm, |_| RTCTransformEvent { event, transformer }));
        },
    );
}
