/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AudioTrack, https://html.spec.whatwg.org/multipage/media.html#audiotrack

use core::cell::Cell;
use core::ffi::c_void;
use libmedia_rust::track::Track;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::world::BrandedCallContext;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::media_track::MediaTrackBase;

unsafe extern "C" {
    fn web_html_media_element_audio_track_enabled_changed(element: *mut c_void, track: *mut c_void, enabled: bool);
}

// https://html.spec.whatwg.org/multipage/media.html#audiotrack
#[derive(Trace)]
pub(crate) struct AudioTrack {
    base: MediaTrackBase,
    this: Cell<Option<Ref<AudioTrack>>>,
    #[gc(untraced = "a flag holds no cells")]
    enabled: Cell<bool>,
    audio_track_lists: GcRefCell<Vec<Ref<AudioTrackList>>>,
}

impl Wrappable for AudioTrack {}

impl AudioTrack {
    pub(crate) fn base(&self) -> &MediaTrackBase {
        &self.base
    }

    fn this(&self) -> Ref<AudioTrack> {
        self.this.get().expect("a track knows itself once created")
    }

    pub(crate) fn enabled_value(&self) -> bool {
        self.enabled.get()
    }

    pub(crate) fn add_audio_track_list(&self, vm: &Vm, list: Ref<AudioTrackList>) {
        self.audio_track_lists.borrow_mut(vm).push(list);
    }

    pub(crate) fn remove_audio_track_list(&self, vm: &Vm, list: Ref<AudioTrackList>) {
        let mut lists = self.audio_track_lists.borrow_mut(vm);
        if let Some(index) = lists.iter().position(|entry| entry.as_ptr() == list.as_ptr()) {
            lists.remove(index);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-enabled
    pub(crate) fn set_enabled_value(&self, vm: &Vm, enabled: bool) {
        // On setting, it must enable the track if the new value is true, and disable it otherwise. (If the track is no
        // longer in an AudioTrackList object, then the track being enabled or disabled has no effect beyond changing the
        // value of the attribute on the AudioTrack object.)
        if self.enabled.get() == enabled {
            return;
        }
        self.enabled.set(enabled);

        let mut in_list_of_media_element = false;
        for list in self.audio_track_lists.borrow().iter() {
            // Whenever an audio track in an AudioTrackList that was disabled is enabled, and whenever one that was
            // enabled is disabled, the user agent must queue a media element task given the media element to fire an
            // event named change at the AudioTrackList object.
            self.base.queue_change_event(list.event_target_ptr());
            in_list_of_media_element |= list.is_list_of(self.base.media_element());
        }

        // AD-HOC: Only the media element's list counts here, since a SourceBuffer's lists must not drive playback.
        if !in_list_of_media_element {
            return;
        }

        // SAFETY: The media element and the track are live.
        unsafe {
            web_html_media_element_audio_track_enabled_changed(
                self.base.media_element_ptr(),
                cell_into_abi(self.this()),
                enabled,
            );
        }

        // https://w3c.github.io/media-source/#active-source-buffer-changes
        if let Some(source_buffer) = self.base.source_buffer_in_attached_media_source() {
            source_buffer
                .media_source()
                .audio_track_enabled_changed(vm, source_buffer, enabled);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.id())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-kind
    pub(crate) fn kind(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.kind())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-label
    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.label())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-language
    pub(crate) fn language(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.language())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-enabled
    pub(crate) fn enabled(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.enabled.get())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-enabled
    pub(crate) fn set_enabled(&self, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        self.set_enabled_value(cx.vm(), value);
        Ok(())
    }
}

/// A new AudioTrack of the media element, which takes over the track of the playback manager, with the id, the
/// Media::Track::Kind, the label and the language.
///
/// # Safety
///
/// The track must be one that the media client gave out, which nothing else frees.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_audio_track_create(
    media_element: &LentCppCell<cpp_class::Cell>,
    track_in_playback_manager: *mut Track,
    id: LentUtf16String<'_>,
    kind: u8,
    label: LentUtf16String<'_>,
    language: LentUtf16String<'_>,
) -> *mut c_void {
    let vm = media_element.vm();
    let base = MediaTrackBase::new(
        CppCell::from_lent(media_element),
        // SAFETY: The caller hands over the track.
        *unsafe { Box::from_raw(track_in_playback_manager) },
        id.to_utf16_string(),
        kind,
        label.to_utf16_string(),
        language.to_utf16_string(),
    );
    let track = allocate(vm, |_| AudioTrack {
        base,
        this: Cell::new(None),
        enabled: Cell::new(false),
        audio_track_lists: GcRefCell::new(Vec::new()),
    });
    track.this.set(Some(track));
    cell_into_abi(track)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_enabled(track: &InterfaceCell) -> bool {
    track.implementation::<AudioTrack>().enabled.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_audio_track_set_enabled(track: &InterfaceCell, enabled: bool) {
    let vm = track.vm();
    track.implementation::<AudioTrack>().set_enabled_value(vm, enabled);
}
