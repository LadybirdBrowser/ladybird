/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use super::audio_buffer::AudioBuffer;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

pub(crate) struct OfflineAudioCompletionEventInit {
    pub(crate) parent: EventInit,
    pub(crate) rendered_buffer: Ref<AudioBuffer>,
}

#[derive(Trace)]
#[repr(C)]
pub(crate) struct OfflineAudioCompletionEvent {
    event: Event,
    rendered_buffer: Option<Ref<AudioBuffer>>,
}

impl Inherits<Event> for OfflineAudioCompletionEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for OfflineAudioCompletionEvent {}

impl OfflineAudioCompletionEvent {
    pub(crate) fn create(vm: &Vm, event: Event, rendered_buffer: Ref<AudioBuffer>) -> Ref<Self> {
        allocate(vm, |_| Self {
            event,
            rendered_buffer: Some(rendered_buffer),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: OfflineAudioCompletionEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let event = Event::new::<OfflineAudioCompletionEvent>(cx.realm(), &r#type, &event_init_dict.parent);
        Ok(Self::create(cx.vm(), event, event_init_dict.rendered_buffer))
    }

    pub(crate) fn rendered_buffer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioBuffer>> {
        Ok(self
            .rendered_buffer
            .expect("the event initializer supplies its required buffer"))
    }
}
