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

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::{CallContext, WebIdlResult};
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::EventInit;
use crate::html::text_track::TextTrack;

/// The dictionary TrackEventInit of HTML/TrackEvent.idl.
pub(crate) struct TrackEventInit {
    pub(crate) parent: EventInit,
    pub(crate) track: Option<VideoTrackOrAudioTrackOrTextTrack>,
}

/// The union (VideoTrack or AudioTrack or TextTrack) of HTML/TrackEvent.idl.
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
pub(crate) enum VideoTrackOrAudioTrackOrTextTrack {
    VideoTrack(CppInterface),
    AudioTrack(CppInterface),
    TextTrack(Ref<TextTrack>),
}

/// The track of a TrackEvent, of an interface implemented in C++ or a TextTrack.
#[derive(Trace)]
enum Track {
    Cpp(CppCell),
    Text(Ref<TextTrack>),
}

// https://html.spec.whatwg.org/multipage/media.html#trackevent
#[derive(Trace)]
pub(crate) struct TrackEvent {
    event: CppEvent,
    track: Option<Track>,
}

impl Wrappable for TrackEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl TrackEvent {
    fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        track: Option<Track>,
    ) -> Ref<TrackEvent> {
        let event = CppEvent::create_for_owner(
            realm,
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
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: TrackEventInit,
    ) -> WebIdlResult<Ref<TrackEvent>> {
        let track = event_init_dict.track.map(|track| match track {
            VideoTrackOrAudioTrackOrTextTrack::VideoTrack(track)
            | VideoTrackOrAudioTrackOrTextTrack::AudioTrack(track) => Track::Cpp(track.cell()),
            VideoTrackOrAudioTrackOrTextTrack::TextTrack(track) => Track::Text(track),
        });
        Ok(Self::create(
            cx.vm(),
            cx.realm(),
            &r#type,
            &event_init_dict.parent,
            track,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-trackevent-track
    pub(crate) fn track(&self, cx: &mut CallContext) -> WebIdlResult<Option<VideoTrackOrAudioTrackOrTextTrack>> {
        // NB: The variant of a track implemented in C++ does not matter to the conversion of the union to JS.
        Ok(self.track.as_ref().map(|track| match track {
            Track::Cpp(track) => VideoTrackOrAudioTrackOrTextTrack::VideoTrack(wrap_cpp_cell(cx, track)),
            Track::Text(track) => VideoTrackOrAudioTrackOrTextTrack::TextTrack(*track),
        }))
    }
}

/// The Event of a new trusted TrackEvent in the realm, for the implementation to fire. The track is a VideoTrack, an
/// AudioTrack or, where `is_text_track` is true, a TextTrack.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_track_event_create(
    vm: &Vm,
    realm: Gc<Realm>,
    r#type: LentUtf16FlyString<'_>,
    track: &LentCppCell<cpp_class::Cell>,
    is_text_track: bool,
) -> *mut c_void {
    let event_init = EventInit {
        bubbles: false,
        cancelable: false,
        composed: false,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let track = if is_text_track {
        // SAFETY: C++ passes the cell of a TextTrack, which is an InterfaceCell.
        let track = unsafe { InterfaceCell::from_raw(core::ptr::from_ref(track).cast_mut().cast()) };
        Track::Text(track.object::<TextTrack>())
    } else {
        Track::Cpp(CppCell::from_lent(track))
    };
    let event = TrackEvent::create(vm, realm, &r#type, &event_init, Some(track));
    event.event().as_ptr()
}
