/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextTrackCueList, https://html.spec.whatwg.org/multipage/media.html#texttrackcuelist

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::interface::{InterfaceCell, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::text_track_cue::AnyTextTrackCue;

unsafe extern "C" {
    fn web_html_text_track_list_of_cues(track: *mut c_void, count: &mut usize) -> *const &'static InterfaceCell;
}

// https://html.spec.whatwg.org/multipage/media.html#texttrackcuelist
#[derive(Trace)]
pub(crate) struct TextTrackCueList {
    /// The TextTrack whose text track list of cues the list represents a subset of.
    track: CppCell,
    /// Whether the list represents only the cues whose active flag is set, rather than all of them.
    #[gc(untraced = "a flag holds no cells")]
    active_only: bool,
}

impl Wrappable for TextTrackCueList {}

impl TextTrackCueList {
    // FIXME: The cues list should only contain cues whose end times occur at or after the earliest possible position
    //        when the script started, and the active cues list should use the active flags as they were when the
    //        script started.
    fn cues(&self) -> impl Iterator<Item = AnyTextTrackCue> + '_ {
        let mut count = 0;
        // SAFETY: The track is a live TextTrack, which the list keeps alive.
        let cues = unsafe { web_html_text_track_list_of_cues(self.track.as_ptr(), &mut count) };
        // SAFETY: The track lends its `count` cues, which nothing changes while the list reads them.
        let cues = unsafe { ak::slice_from_raw_parts(cues, count) };
        cues.iter()
            .map(|cue| AnyTextTrackCue::from_abi(cue))
            .filter(|cue| !self.active_only || cue.is_active())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrackcuelist-length
    pub(crate) fn length(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        // The length attribute must return the number of cues in the list represented by the TextTrackCueList object.
        Ok(u32::try_from(self.cues().count()).expect("a track has fewer cues than an index can name"))
    }

    pub(crate) fn item(&self, _: &mut CallContext, index: u32) -> WebIdlResult<AnyTextTrackCue> {
        // To determine the value of an indexed property for a given index index, the user agent must return the
        // indexth text track cue in the list represented by the TextTrackCueList object.
        Ok(self.cues().nth(index as usize).expect("the bindings check the index"))
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrackcuelist-getcuebyid
    pub(crate) fn get_cue_by_id(&self, _: &mut CallContext, id: Utf16String) -> WebIdlResult<Option<AnyTextTrackCue>> {
        // The getCueById(id) method, when called with an argument other than the empty string, must return the first
        // text track cue in the list represented by the TextTrackCueList object whose text track cue identifier is id,
        // if any, or null otherwise. If the argument is the empty string, then the method must return null.
        if id.is_empty() {
            return Ok(None);
        }
        Ok(self.cues().find(|cue| cue.identifier_is(&id)))
    }
}

/// Creates the TextTrackCueList of `track` that represents all of its cues, or only its active ones.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_cue_list_create(
    vm: &Vm,
    track: &LentCppCell<cpp_class::TextTrack>,
    active_only: bool,
) -> *mut c_void {
    let track = CppCell::from_lent(track);
    cell_into_abi(allocate(vm, |_| TextTrackCueList { track, active_only }))
}
