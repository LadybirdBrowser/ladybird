/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! VideoTrack, https://html.spec.whatwg.org/multipage/media.html#videotrack

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, RecordedCell, Trace, Vm};
use libmedia_rust::track::Track;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::html_media_element;
use crate::html::media_track::MediaTrackBase;
use crate::html::video_track_list::VideoTrackList;

// https://html.spec.whatwg.org/multipage/media.html#videotrack
#[derive(Trace)]
pub(crate) struct VideoTrack {
    base: MediaTrackBase,
    this: RecordedCell<Option<Ref<VideoTrack>>>,
    #[gc(untraced = "a flag holds no cells")]
    selected: Cell<bool>,
    video_track_lists: GcRefCell<Vec<Ref<VideoTrackList>>>,
}

impl Wrappable for VideoTrack {}

impl VideoTrack {
    pub(crate) fn create(vm: &Vm, media_element: &DomNode, track: &Track) -> Ref<Self> {
        let base = MediaTrackBase::new(media_element, track);
        let track = allocate(vm, |_| Self {
            base,
            this: RecordedCell::new(None),
            selected: Cell::new(false),
            video_track_lists: GcRefCell::new(Vec::new()),
        });
        track.this.set(Some(track));
        track
    }

    pub(crate) fn base(&self) -> &MediaTrackBase {
        &self.base
    }

    fn this(&self) -> Ref<VideoTrack> {
        self.this.get().expect("a track knows itself once created")
    }

    pub(crate) fn selected_value(&self) -> bool {
        self.selected.get()
    }

    pub(crate) fn add_video_track_list(&self, vm: &Vm, list: Ref<VideoTrackList>) {
        self.video_track_lists.borrow_mut(vm).push(list);
    }

    pub(crate) fn remove_video_track_list(&self, vm: &Vm, list: Ref<VideoTrackList>) {
        let mut lists = self.video_track_lists.borrow_mut(vm);
        if let Some(index) = lists.iter().position(|entry| entry.as_ptr() == list.as_ptr()) {
            lists.remove(index);
        }
    }

    fn is_in_list(&self, list: &Ref<VideoTrackList>) -> bool {
        self.video_track_lists
            .borrow()
            .iter()
            .any(|entry| entry.as_ptr() == list.as_ptr())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-selected
    pub(crate) fn set_selected_value(&self, vm: &Vm, selected: bool) {
        // On setting, it must select the track if the new value is true, and unselect it otherwise.
        if self.selected.get() == selected {
            return;
        }

        // If the track is in a VideoTrackList, then all the other VideoTrack objects in that list must be unselected.
        // (If the track is no longer in a VideoTrackList object, then the track being selected or unselected has no
        // effect beyond changing the value of the attribute on the VideoTrack object.)
        let previously_unselected_track_is_selected = !self.selected.get() && selected;
        let selected_track_was_unselected_without_another_selection = self.selected.get() && !selected;
        let mut previously_selected_track = if self.selected.get() { Some(self.this()) } else { None };

        let mut in_list_of_media_element = false;
        for list in self.video_track_lists.borrow().iter() {
            for video_track in list.video_tracks().iter() {
                if video_track.as_ptr() == self.this().as_ptr() {
                    continue;
                }
                if video_track.selected.get() {
                    previously_selected_track = Some(*video_track);
                }
                video_track.selected.set(false);
            }

            // Whenever a track in a VideoTrackList that was previously not selected is selected, and whenever the
            // selected track in a VideoTrackList is unselected without a new track being selected in its stead, the
            // user agent must queue a media element task given the media element to fire an event named change at the
            // VideoTrackList object. This task must be queued before the task that fires the resize event, if any.
            if previously_unselected_track_is_selected || selected_track_was_unselected_without_another_selection {
                self.base.queue_change_event(list.event_target_ptr());
            }
            in_list_of_media_element |= list.is_list_of(self.base.media_element());
        }

        self.selected.set(selected);

        // AD-HOC: Only the media element's list counts here, since a SourceBuffer's lists must not drive playback.
        if !in_list_of_media_element {
            return;
        }

        // AD-HOC: Inform the element node that we have (un)selected a video track for layout.
        html_media_element::select_video_track(&self.base.media_element_node(), selected.then(|| self.this()));

        // https://w3c.github.io/media-source/#active-source-buffer-changes
        if let Some(source_buffer) = self.base.source_buffer_in_attached_media_source() {
            let previously_selected_track_source_buffer = previously_selected_track.map(|track| {
                track
                    .base
                    .source_buffer_in_attached_media_source()
                    .expect("the previously selected track is from a SourceBuffer of the same MediaSource")
            });
            let newly_selected_track_source_buffer = selected.then_some(source_buffer);
            source_buffer.media_source().selected_video_track_changed(
                vm,
                previously_selected_track_source_buffer,
                newly_selected_track_source_buffer,
            );
        }
    }

    /// Unselects the other tracks of the media element's list of video tracks, where this track is selected.
    pub(crate) fn unselect_the_other_tracks_in_the_media_element(
        &self,
        vm: &Vm,
        media_element_tracks: &Ref<VideoTrackList>,
    ) {
        assert!(self.selected.get());

        let mut previously_selected_track = None;
        for video_track in media_element_tracks.video_tracks().iter() {
            if video_track.as_ptr() == self.this().as_ptr() || !video_track.selected.get() {
                continue;
            }
            previously_selected_track = Some(*video_track);
            video_track.selected.set(false);
        }

        let Some(previously_selected_track) = previously_selected_track else {
            return;
        };

        // The other track's SourceBuffer list has no selected track in its stead, so that list's selection changed.
        for list in previously_selected_track.video_track_lists.borrow().iter() {
            if self.is_in_list(list) {
                continue;
            }
            self.base.queue_change_event(list.event_target_ptr());
        }

        // The other track's SourceBuffer may have been active only because of that track. Making this track's own
        // SourceBuffer active is left to the algorithm that selected it.
        if let Some(previously_selected_track_source_buffer) =
            previously_selected_track.base.source_buffer_in_attached_media_source()
        {
            previously_selected_track_source_buffer
                .media_source()
                .selected_video_track_changed(vm, Some(previously_selected_track_source_buffer), None);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.id())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-kind
    pub(crate) fn kind(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.kind())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-label
    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.label())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-language
    pub(crate) fn language(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.base.language())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-selected
    pub(crate) fn selected(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.selected.get())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-selected
    pub(crate) fn set_selected(&self, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        self.set_selected_value(cx.vm(), value);
        Ok(())
    }
}
