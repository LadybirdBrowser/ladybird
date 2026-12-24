/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What AudioTrack and VideoTrack share: the media element, the track of the playback manager and the attributes that
//! describe the track, https://html.spec.whatwg.org/multipage/media.html#audiotrack

use core::cell::RefCell;
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Utf16View, parse_unicode_locale_id};
use libmedia_rust::track::Track;

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::media_source_extensions::media_source::attached_media_source;
use crate::media_source_extensions::source_buffer::SourceBuffer;

unsafe extern "C" {
    fn web_html_media_element_queue_track_list_change_event(element: *mut c_void, list: *mut c_void);
}

#[derive(Trace)]
pub(crate) struct MediaTrackBase {
    media_element: CppCell,
    #[gc(untraced = "a track of the playback manager holds no cells")]
    track_in_playback_manager: Track,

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
    pub(crate) fn new(media_element: &DomNode, track: &Track) -> Self {
        Self {
            // SAFETY: The media element is live.
            media_element: unsafe { CppCell::from_raw(media_element.as_ptr()) },
            track_in_playback_manager: track.clone(),
            id: RefCell::new(Utf16String::from_utf8(&track.identifier().to_string())),
            kind: core::cell::Cell::new(track.kind() as u8),
            label: Utf16String::from_utf16(&track.label().0),
            language: language_of(track),
            source_buffer: GcRefCell::new(None),
        }
    }

    pub(crate) fn media_element(&self) -> &CppCell {
        &self.media_element
    }

    pub(crate) fn media_element_ptr(&self) -> *mut c_void {
        self.media_element.as_ptr()
    }

    pub(crate) fn media_element_node(&self) -> DomNode {
        // SAFETY: The media element is live.
        unsafe { DomNode::from_ptr(self.media_element_ptr()) }.expect("a track has a media element")
    }

    pub(crate) fn track_in_playback_manager(&self) -> &Track {
        &self.track_in_playback_manager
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

// https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-language
// https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-language
fn language_of(track: &Track) -> Utf16String {
    // The AudioTrack language and VideoTrack language attributes must return the BCP 47 language tag of the language
    // of the track, if it has one, or the empty string otherwise. If the user agent is not able to express that language
    // as a BCP 47 language tag (for example because the language information in the media resource's format is a free-form
    // string without a defined interpretation), then the method must return the empty string, as if the track had no
    // language.
    let Some(locale) = parse_unicode_locale_id(Utf16View::Utf16(&track.language().0)) else {
        return Utf16String::default();
    };
    let language = locale.to_utf16_string();
    // NOTE: We specifically want to exclude "und" here, as RFC 5646 says:
    //
    //     The 'und' (Undetermined) primary language subtag identifies linguistic content whose language is not
    //     determined. This subtag SHOULD NOT be used unless a language tag is required and language information is
    //     not available or cannot be determined.  Omitting the language tag (where permitted) is preferred.  The 'und'
    //     subtag might be useful for protocols that require a language tag to be provided or where a primary language
    //     subtag is required (such as in "und-Latn").  The 'und' subtag MAY also be useful when matching language tags
    //     in certain situations.
    //
    // Matroska's TrackEntry->Language element is required, and will use "und" as a placeholder as mentioned above. We
    // don't want to return anything when that placeholder is found:
    if language == Utf16String::from_ascii(b"und") {
        return Utf16String::default();
    }
    language
}
