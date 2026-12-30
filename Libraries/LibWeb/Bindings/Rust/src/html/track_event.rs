/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TrackEvent, https://html.spec.whatwg.org/multipage/media.html#trackevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};
use crate::html::audio_track::AudioTrack;
use crate::html::text_track::TextTrack;
use crate::html::video_track::VideoTrack;

/// The dictionary TrackEventInit of HTML/TrackEvent.idl.
pub(crate) struct TrackEventInit {
    pub(crate) parent: EventInit,
    pub(crate) track: Option<VideoTrackOrAudioTrackOrTextTrack>,
}

/// The union (VideoTrack or AudioTrack or TextTrack) of HTML/TrackEvent.idl.
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
#[derive(Clone, Copy, Trace)]
pub(crate) enum VideoTrackOrAudioTrackOrTextTrack {
    VideoTrack(Ref<VideoTrack>),
    AudioTrack(Ref<AudioTrack>),
    TextTrack(Ref<TextTrack>),
}

// https://html.spec.whatwg.org/multipage/media.html#trackevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct TrackEvent {
    event: Event,
    track: Option<VideoTrackOrAudioTrackOrTextTrack>,
}

inherits_event!(TrackEvent, Event, event);

impl Wrappable for TrackEvent {}

impl TrackEvent {
    fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: &EventInit,
        track: Option<VideoTrackOrAudioTrackOrTextTrack>,
    ) -> Ref<TrackEvent> {
        let event = Event::new::<TrackEvent>(event_name, event_init);
        allocate(vm, |_| TrackEvent { event, track })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: TrackEventInit,
    ) -> WebIdlResult<Ref<TrackEvent>> {
        Ok(Self::create(
            cx.vm(),
            &r#type,
            &event_init_dict.parent,
            event_init_dict.track,
        ))
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-trackevent-track
    pub(crate) fn track(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<VideoTrackOrAudioTrackOrTextTrack>> {
        Ok(self.track)
    }
}

pub(crate) fn create_track_event(vm: &Vm, r#type: &str, track: VideoTrackOrAudioTrackOrTextTrack) -> Ref<TrackEvent> {
    let event_init = EventInit::default();
    TrackEvent::create(vm, &Utf16String::from_utf8(r#type), &event_init, Some(track))
}
