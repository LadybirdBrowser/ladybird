/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What AudioTrack and VideoTrack share: the media element, the track of the playback manager and the attributes that
//! describe the track, https://html.spec.whatwg.org/multipage/media.html#audiotrack
//!
//! C++ keeps the playback of the media element and the Media Source Extensions, which the tracks and their lists reach
//! through the web_html_media_element_* hooks.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{InterfaceCell, Ref};
use crate::html::audio_track::AudioTrack;
use crate::html::video_track::VideoTrack;
use crate::media_source_extensions::media_source::attached_media_source;
use crate::media_source_extensions::source_buffer::SourceBuffer;

unsafe extern "C" {
    fn web_media_track_destroy(track: NonNull<c_void>);
    fn web_html_media_element_queue_track_list_change_event(element: *mut c_void, list: *mut c_void);
    pub(crate) fn web_html_media_element_update_representation(element: *mut c_void);
}

/// A Media::Track of the playback manager, which the object owns.
pub(crate) struct PlaybackTrack(NonNull<c_void>);

impl Drop for PlaybackTrack {
    fn drop(&mut self) {
        // SAFETY: The object owns the track, which nothing else frees.
        unsafe { web_media_track_destroy(self.0) };
    }
}

#[derive(Trace)]
pub(crate) struct MediaTrackBase {
    media_element: CppCell,
    #[gc(untraced = "a C++ value holds no cells")]
    track_in_playback_manager: PlaybackTrack,

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-id
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-id
    #[gc(untraced)]
    id: RefCell<Utf16String>,
    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-kind
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-kind
    #[gc(untraced = "a kind holds no cells")]
    kind: core::cell::Cell<u8>,
    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-label
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-label
    #[gc(untraced)]
    label: Utf16String,
    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-language
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-language
    #[gc(untraced)]
    language: Utf16String,

    // https://w3c.github.io/media-source/#active-source-buffer-changes
    source_buffer: GcRefCell<Option<Ref<SourceBuffer>>>,
}

/// The strings of Media::Track::Kind, as Media::track_kind_to_string() gives them.
const KIND_STRINGS: [&[u8]; 11] = [
    b"",
    b"alternative",
    b"captions",
    b"descriptions",
    b"main",
    b"maindesc",
    b"metadata",
    b"sign",
    b"subtitles",
    b"translation",
    b"commentary",
];

impl MediaTrackBase {
    pub(crate) fn new(
        media_element: CppCell,
        track_in_playback_manager: NonNull<c_void>,
        id: Utf16String,
        kind: u8,
        label: Utf16String,
        language: Utf16String,
    ) -> Self {
        Self {
            media_element,
            track_in_playback_manager: PlaybackTrack(track_in_playback_manager),
            id: RefCell::new(id),
            kind: core::cell::Cell::new(kind),
            label,
            language,
            source_buffer: GcRefCell::new(None),
        }
    }

    pub(crate) fn media_element(&self) -> &CppCell {
        &self.media_element
    }

    pub(crate) fn media_element_ptr(&self) -> *mut c_void {
        self.media_element.as_ptr()
    }

    pub(crate) fn id(&self) -> Utf16String {
        self.id.borrow().clone()
    }

    pub(crate) fn set_id(&self, id: Utf16String) {
        *self.id.borrow_mut() = id;
    }

    /// Sets the kind of the track to the Media::Track::Kind.
    pub(crate) fn set_kind(&self, kind: u8) {
        self.kind.set(kind);
    }

    /// Sets the SourceBuffer of the track, or clears it.
    pub(crate) fn set_source_buffer(&self, source_buffer: Option<Ref<SourceBuffer>>) {
        self.source_buffer.replace(source_buffer);
    }

    /// The SourceBuffer of the track, if it is one of the MediaSource that is attached to the media element.
    pub(crate) fn source_buffer_in_attached_media_source(&self) -> Option<Ref<SourceBuffer>> {
        let source_buffer = (*self.source_buffer.borrow())?;
        let attached_media_source = attached_media_source(self.media_element_ptr())?;
        source_buffer
            .media_source()
            .is_same_object(&attached_media_source)
            .then_some(source_buffer)
    }

    pub(crate) fn id_equals(&self, id: &Utf16String) -> bool {
        *self.id.borrow() == *id
    }

    pub(crate) fn kind(&self) -> Utf16String {
        Utf16String::from_ascii(KIND_STRINGS[usize::from(self.kind.get())])
    }

    pub(crate) fn label(&self) -> Utf16String {
        self.label.clone()
    }

    pub(crate) fn language(&self) -> Utf16String {
        self.language.clone()
    }

    /// Queues a media element task given the media element to fire an event named change at the list, the C++ event
    /// target of an AudioTrackList or a VideoTrackList.
    pub(crate) fn queue_change_event(&self, list: *mut c_void) {
        // SAFETY: The media element and the list are live.
        unsafe { web_html_media_element_queue_track_list_change_event(self.media_element_ptr(), list) };
    }
}

/// The base of the track of the cell, an AudioTrack or a VideoTrack.
fn base_of(track: &InterfaceCell) -> &MediaTrackBase {
    if let Some(audio_track) = track.implementation_if::<AudioTrack>() {
        return audio_track.base();
    }
    track.implementation::<VideoTrack>().base()
}

/// The media element of the track, an AudioTrack or a VideoTrack.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_track_media_element(track: &InterfaceCell) -> *mut c_void {
    base_of(track).media_element_ptr()
}

/// The Media::Track of the track, an AudioTrack or a VideoTrack.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_track_track_in_playback_manager(track: &InterfaceCell) -> *mut c_void {
    base_of(track).track_in_playback_manager.0.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_media_track_set_id(
    track: &InterfaceCell,
    id: crate::bindings::lent_string::LentUtf16String<'_>,
) {
    *base_of(track).id.borrow_mut() = id.to_utf16_string();
}
