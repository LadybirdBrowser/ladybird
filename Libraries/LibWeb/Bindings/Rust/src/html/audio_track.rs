/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AudioTrack, https://html.spec.whatwg.org/multipage/media.html#audiotrack

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libmedia_rust::track::Track;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::html_media_element;
use crate::html::media_track::MediaTrackBase;

// https://html.spec.whatwg.org/multipage/media.html#audiotrack
#[derive(Trace)]
pub(crate) struct AudioTrack {
    base: MediaTrackBase,
    #[gc(untraced = "a flag holds no cells")]
    enabled: Cell<bool>,
    audio_track_lists: GcRefCell<Vec<Ref<AudioTrackList>>>,
}

impl Wrappable for AudioTrack {}

impl AudioTrack {
    pub(crate) fn create(vm: &Vm, media_element: &DomNode, track: &Track) -> Ref<Self> {
        let base = MediaTrackBase::new(media_element, track);
        allocate(vm, |_| Self {
            base,
            enabled: Cell::new(false),
            audio_track_lists: GcRefCell::new(Vec::new()),
        })
    }

    pub(crate) fn base(&self) -> &MediaTrackBase {
        &self.base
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

        html_media_element::update_playback_of_audio_track(&self.base.media_element_node(), self, enabled);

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
