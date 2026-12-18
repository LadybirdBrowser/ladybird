/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SpeechRecognitionErrorEvent, https://webaudio.github.io/web-speech-api/#speechrecognitionerrorevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;

#[derive(Clone, Copy)]
pub(crate) enum SpeechRecognitionErrorCode {
    NoSpeech,
    Aborted,
    AudioCapture,
    Network,
    NotAllowed,
    ServiceNotAllowed,
    LanguageNotSupported,
    PhrasesNotSupported,
}

pub(crate) struct SpeechRecognitionErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) error: SpeechRecognitionErrorCode,
    pub(crate) message: Utf16String,
}

#[derive(Trace)]
pub(crate) struct SpeechRecognitionErrorEvent {
    event: CppEvent,
    #[gc(untraced)]
    error: SpeechRecognitionErrorCode,
    #[gc(untraced)]
    message: Utf16String,
}

impl Wrappable for SpeechRecognitionErrorEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the bindings call every method of an implementation for its WebIDL result, whether or not it can fail"
)]
impl SpeechRecognitionErrorEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: SpeechRecognitionErrorEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        r#type: &Utf16String,
        init: SpeechRecognitionErrorEventInit,
    ) -> Ref<Self> {
        let event = CppEvent::create_for_owner(
            realm,
            r#type,
            init.parent.bubbles,
            init.parent.cancelable,
            init.parent.composed,
        );
        let object = allocate(vm, |_| Self {
            event,
            error: init.error,
            message: init.message,
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    pub(crate) fn error(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<SpeechRecognitionErrorCode> {
        Ok(self.error)
    }

    pub(crate) fn message(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.message.clone())
    }
}
