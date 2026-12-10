/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TrackEvent, https://html.spec.whatwg.org/multipage/media.html#trackevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEvent, current_high_resolution_time};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;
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
pub(crate) struct TrackEvent {
    event: CppEvent,
    track: Option<VideoTrackOrAudioTrackOrTextTrack>,
}

impl Wrappable for TrackEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl TrackEvent {
    fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: &EventInit,
        track: Option<VideoTrackOrAudioTrackOrTextTrack>,
    ) -> Ref<TrackEvent> {
        let event = CppEvent::create_for_owner_at(
            time_stamp,
            event_name,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(vm, |_| TrackEvent { event, track });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: TrackEventInit,
    ) -> WebIdlResult<Ref<TrackEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            &event_init_dict.parent,
            event_init_dict.track,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-trackevent-track
    pub(crate) fn track(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<VideoTrackOrAudioTrackOrTextTrack>> {
        Ok(self.track)
    }
}

/// The Event of a new TrackEvent in the realm with the type and the track, for the implementation to fire.
pub(crate) fn create_track_event(
    vm: &Vm,
    realm: Gc<Realm>,
    r#type: &str,
    track: VideoTrackOrAudioTrackOrTextTrack,
) -> CppEvent {
    let event_init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let event = TrackEvent::create(
        vm,
        current_high_resolution_time(realm),
        &Utf16String::from_utf8(r#type),
        &event_init,
        Some(track),
    );
    event.event().clone()
}

/// The Event of a new trusted TrackEvent, for the implementation to fire. The track is a VideoTrack, an
/// AudioTrack or a TextTrack.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_track_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    track: &InterfaceCell,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let track = if let Some(track) = track.object_if::<VideoTrack>() {
        VideoTrackOrAudioTrackOrTextTrack::VideoTrack(track)
    } else if let Some(track) = track.object_if::<AudioTrack>() {
        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(track)
    } else {
        VideoTrackOrAudioTrackOrTextTrack::TextTrack(track.object::<TextTrack>())
    };
    let event = TrackEvent::create(vm, time_stamp, &r#type, &event_init, Some(track));
    event.event().as_ptr()
}
