/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SpeechRecognitionEvent, https://wicg.github.io/speech-api/#speechrecognitionevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::Trace;

use super::speech_recognition_result_list::SpeechRecognitionResultList;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

pub(crate) struct SpeechRecognitionEventInit {
    pub(crate) parent: EventInit,
    pub(crate) result_index: u32,
    pub(crate) results: Ref<SpeechRecognitionResultList>,
}

#[derive(Trace)]
#[repr(C)]
pub(crate) struct SpeechRecognitionEvent {
    event: Event,
    result_index: u32,
    results: Ref<SpeechRecognitionResultList>,
}

impl Inherits<Event> for SpeechRecognitionEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for SpeechRecognitionEvent {}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the bindings call every method of an implementation for its WebIDL result, whether or not it can fail"
)]
impl SpeechRecognitionEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: SpeechRecognitionEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let event = Event::new::<SpeechRecognitionEvent>(cx.realm(), &r#type, &event_init_dict.parent);
        let object = allocate(cx.vm(), |_| Self {
            event,
            result_index: event_init_dict.result_index,
            results: event_init_dict.results,
        });
        Ok(object)
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognitionevent-resultindex
    pub(crate) fn result_index(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.result_index)
    }

    // https://wicg.github.io/speech-api/#dom-speechrecognitionevent-results
    pub(crate) fn results(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SpeechRecognitionResultList>> {
        Ok(self.results)
    }
}
