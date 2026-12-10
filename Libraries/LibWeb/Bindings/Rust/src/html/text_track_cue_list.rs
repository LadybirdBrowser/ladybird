/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextTrackCueList, https://html.spec.whatwg.org/multipage/media.html#texttrackcuelist

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::text_track::TextTrack;
use crate::html::text_track_cue::AnyTextTrackCue;

// https://html.spec.whatwg.org/multipage/media.html#texttrackcuelist
#[derive(Trace)]
pub(crate) struct TextTrackCueList {
    /// The TextTrack whose text track list of cues the list represents a subset of.
    track: Ref<TextTrack>,
    /// Whether the list represents only the cues whose active flag is set, rather than all of them.
    #[gc(untraced = "a flag holds no cells")]
    active_only: bool,
}

impl Wrappable for TextTrackCueList {}

impl TextTrackCueList {
    // FIXME: The cues list should only contain cues whose end times occur at or after the earliest possible position
    //        when the script started, and the active cues list should use the active flags as they were when the
    //        script started.
    fn is_in_list(&self, cue: &AnyTextTrackCue) -> bool {
        !self.active_only || cue.is_active()
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrackcuelist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length attribute must return the number of cues in the list represented by the TextTrackCueList object.
        Ok(u32::try_from(
            self.track
                .list_of_cues()
                .iter()
                .filter(|cue| self.is_in_list(cue))
                .count(),
        )
        .expect("a track has fewer cues than an index can name"))
    }

    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<AnyTextTrackCue> {
        // To determine the value of an indexed property for a given index index, the user agent must return the
        // indexth text track cue in the list represented by the TextTrackCueList object.
        let cues = self.track.list_of_cues();
        let mut cues = cues.iter().filter(|cue| self.is_in_list(cue));
        Ok(*cues.nth(index as usize).expect("the bindings check the index"))
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrackcuelist-getcuebyid
    pub(crate) fn get_cue_by_id(
        &self,
        _: &BrandedCallContext<'_>,
        id: Utf16String,
    ) -> WebIdlResult<Option<AnyTextTrackCue>> {
        // The getCueById(id) method, when called with an argument other than the empty string, must return the first
        // text track cue in the list represented by the TextTrackCueList object whose text track cue identifier is id,
        // if any, or null otherwise. If the argument is the empty string, then the method must return null.
        if id.is_empty() {
            return Ok(None);
        }
        let cues = self.track.list_of_cues();
        let mut cues = cues.iter().filter(|cue| self.is_in_list(cue));
        Ok(cues.find(|cue| cue.identifier_is(&id)).copied())
    }
}

impl TextTrackCueList {
    /// Creates the TextTrackCueList of `track` that represents all of its cues, or only its active ones.
    pub(crate) fn create(vm: &Vm, track: Ref<TextTrack>, active_only: bool) -> Ref<TextTrackCueList> {
        allocate(vm, |_| TextTrackCueList { track, active_only })
    }
}
