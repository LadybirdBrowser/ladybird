/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SpeechRecognitionErrorEvent, https://webaudio.github.io/web-speech-api/#speechrecognitionerrorevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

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
#[repr(C)]
pub(crate) struct SpeechRecognitionErrorEvent {
    event: Event,
    #[gc(untraced)]
    error: SpeechRecognitionErrorCode,
    #[gc(untraced)]
    message: Utf16String,
}

impl Inherits<Event> for SpeechRecognitionErrorEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for SpeechRecognitionErrorEvent {}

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
        let event = Event::new::<Self>(realm, r#type, &init.parent);
        allocate(vm, |_| Self {
            event,
            error: init.error,
            message: init.message,
        })
    }

    pub(crate) fn error(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<SpeechRecognitionErrorCode> {
        Ok(self.error)
    }

    pub(crate) fn message(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.message.clone())
    }
}
