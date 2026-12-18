/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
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

pub(crate) struct AudioProcessingEventInit {
    pub(crate) parent: EventInit,
    pub(crate) input_buffer: Ref<AudioBuffer>,
    pub(crate) output_buffer: Ref<AudioBuffer>,
    pub(crate) playback_time: f64,
}

// https://webaudio.github.io/web-audio-api/#AudioProcessingEvent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct AudioProcessingEvent {
    event: Event,
    playback_time: f64,
    input_buffer: Ref<AudioBuffer>,
    output_buffer: Ref<AudioBuffer>,
}

impl Inherits<Event> for AudioProcessingEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for AudioProcessingEvent {}

impl AudioProcessingEvent {
    pub(crate) fn create(
        vm: &Vm,
        event: Event,
        playback_time: f64,
        input_buffer: Ref<AudioBuffer>,
        output_buffer: Ref<AudioBuffer>,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            event,
            playback_time,
            input_buffer,
            output_buffer,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: AudioProcessingEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let event = Event::new::<AudioProcessingEvent>(cx.realm(), &r#type, &event_init_dict.parent);
        Ok(Self::create(
            cx.vm(),
            event,
            event_init_dict.playback_time,
            event_init_dict.input_buffer,
            event_init_dict.output_buffer,
        ))
    }

    pub(crate) fn playback_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.playback_time)
    }

    pub(crate) fn input_buffer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioBuffer>> {
        Ok(self.input_buffer)
    }

    pub(crate) fn output_buffer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioBuffer>> {
        Ok(self.output_buffer)
    }
}
