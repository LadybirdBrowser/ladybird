/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextTrackList, https://html.spec.whatwg.org/multipage/media.html#texttracklist, and the steps of a media element
//! that walk the cues of its list of text tracks, https://html.spec.whatwg.org/multipage/media.html#time-marches-on
//!
//! The TextTrackList of a media element keeps the state of the time marches on steps of the element. C++ keeps the
//! playback of the element, which the steps here reach through the web_html_media_element_* hooks.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::compare_document_position;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::queries::DOCUMENT_POSITION_FOLLOWING;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::html::text_track::{ReadinessState, TextTrack, TextTrackKind, TextTrackMode, TrackListEvent};
use crate::html::text_track_cue::AnyTextTrackCue;

unsafe extern "C" {
    fn web_html_media_element_current_playback_position(element: *mut c_void) -> f64;
    fn web_html_media_element_show_poster(element: *mut c_void) -> bool;
    fn web_html_media_element_pause_element(element: *mut c_void);
    fn web_html_media_element_queue_time_update_event_if_due(element: *mut c_void);
    fn web_html_media_element_text_track_mode_changed(element: *mut c_void);
    fn web_html_media_element_queue_text_track_event_task(
        element: *mut c_void,
        task: TextTrackEventTask,
        target: *mut c_void,
        other: *mut c_void,
    );
    fn web_html_media_element_queue_task(
        element: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

/// The tasks that the media element queues for its text tracks, which
/// web_html_media_element_queue_text_track_event_task() queues.
#[repr(u8)]
#[derive(Clone, Copy)]
enum TextTrackEventTask {
    /// Fires an event named enter at the target, a TextTrackCue.
    Enter,
    /// Fires an event named exit at the target, a TextTrackCue.
    Exit,
    /// Fires an event named cuechange at the target, a TextTrack, and then at the other, its track element, if any.
    CueChange,
    /// Fires an event named addtrack at the target, a TextTrackList, using TrackEvent, with the track attribute
    /// initialized to the other, a TextTrack.
    AddTrack,
    /// Fires an event named removetrack at the target, a TextTrackList, using TrackEvent, with the track attribute
    /// initialized to the other, a TextTrack.
    RemoveTrack,
}

/// HTMLMediaElement::TimeMarchesOnReason.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TimeMarchesOnReason {
    NormalPlayback,
    Other,
}

// https://html.spec.whatwg.org/multipage/media.html#texttracklist
#[derive(Trace)]
pub(crate) struct TextTrackList {
    event_target: CppEventTarget,
    text_tracks: GcRefCell<Vec<Ref<TextTrack>>>,

    /// The media element whose list of text tracks this is, if any.
    media_element: Option<CppCell>,
    // https://html.spec.whatwg.org/multipage/media.html#list-of-newly-introduced-cues
    list_of_newly_introduced_cues: GcRefCell<Vec<AnyTextTrackCue>>,
    /// The current playback position at the time the time marches on steps were last run for the media element, if
    /// they have run.
    #[gc(untraced = "a time holds no cells")]
    time_marches_on_last_time: Cell<Option<f64>>,
    // NB: This flag and the next are flags of the media element, which keeps them with its list of text tracks.
    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    blocked_on_parser: Cell<bool>,
    // https://html.spec.whatwg.org/multipage/media.html#did-perform-automatic-track-selection
    did_perform_automatic_track_selection: Cell<bool>,
    /// Whether a media element task is queued that honors user preferences for automatic text track selection.
    automatic_track_selection_task_queued: Cell<bool>,
}

impl Wrappable for TextTrackList {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for TextTrackList {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// An event that the time marches on steps prepare, https://html.spec.whatwg.org/multipage/media.html#time-marches-on
#[derive(Clone, Trace)]
struct CueEvent {
    #[gc(untraced = "an enum holds no cells")]
    task: TextTrackEventTask,
    target: AnyTextTrackCue,
    #[gc(untraced = "a time holds no cells")]
    time: f64,
}

impl TextTrackList {
    pub(crate) fn create(vm: &Vm, media_element: Option<CppCell>) -> Ref<TextTrackList> {
        let list = allocate(vm, |_| TextTrackList {
            event_target: CppEventTarget::new(),
            text_tracks: GcRefCell::new(Vec::new()),
            media_element,
            list_of_newly_introduced_cues: GcRefCell::new(Vec::new()),
            time_marches_on_last_time: Cell::new(None),
            blocked_on_parser: Cell::new(false),
            did_perform_automatic_track_selection: Cell::new(false),
            automatic_track_selection_task_queued: Cell::new(false),
        });
        list.event_target.set_owner(list);
        list
    }

    fn media_element_ptr(&self) -> *mut c_void {
        self.media_element
            .as_ref()
            .expect("only the list of text tracks of a media element has a media element")
            .as_ptr()
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn first_track(&self) -> Option<Ref<TextTrack>> {
        self.text_tracks.borrow().first().copied()
    }

    pub(crate) fn add_track(&self, vm: &Vm, track: Ref<TextTrack>) {
        // https://html.spec.whatwg.org/multipage/media.html#list-of-text-tracks
        // The text tracks are sorted as follows:
        // 1. The text tracks corresponding to track element children of the media element, in tree order.
        // 2. Any text tracks added using the addTextTrack() method, in the order they were added, oldest first.
        // 3. Any media-resource-specific text tracks (text tracks corresponding to data in the media resource), in the
        //    order defined by the media resource's format specification.
        let mut tracks = self.text_tracks.borrow_mut(vm);
        let index = match track.track_element() {
            Some(track_element) => tracks
                .iter()
                .position(|entry| match entry.track_element() {
                    // SAFETY: The track elements are live nodes, and this runs on the main thread.
                    Some(entry_element) => unsafe {
                        compare_document_position(node_cell(track_element), node_cell(entry_element))
                            & DOCUMENT_POSITION_FOLLOWING
                            != 0
                    },
                    None => true,
                })
                .unwrap_or(tracks.len()),
            None => tracks.len(),
        };
        tracks.insert(index, track);
    }

    pub(crate) fn remove_track(&self, vm: &Vm, track: Ref<TextTrack>) {
        let mut tracks = self.text_tracks.borrow_mut(vm);
        if let Some(index) = tracks.iter().position(|entry| entry.as_ptr() == track.as_ptr()) {
            tracks.remove(index);
        }
    }

    pub(crate) fn contains(&self, track: &Ref<TextTrack>) -> bool {
        self.text_tracks
            .borrow()
            .iter()
            .any(|entry| entry.as_ptr() == track.as_ptr())
    }

    pub(crate) fn show_poster(&self) -> bool {
        // SAFETY: The media element is live.
        unsafe { web_html_media_element_show_poster(self.media_element_ptr()) }
    }

    pub(crate) fn text_track_mode_changed(&self) {
        // SAFETY: The media element is live.
        unsafe { web_html_media_element_text_track_mode_changed(self.media_element_ptr()) };
    }

    fn queue_task(&self, task: TextTrackEventTask, target: *mut c_void, other: *mut c_void) {
        // SAFETY: The media element, the target and the other cell, if any, are live.
        unsafe { web_html_media_element_queue_text_track_event_task(self.media_element_ptr(), task, target, other) };
    }

    // https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
    pub(crate) fn text_track_corresponding_to_track_element_added(vm: &Vm, list: Ref<TextTrackList>) {
        // When a text track corresponding to a track element is added to a media element's list of text tracks, the
        // user agent must queue a media element task given the media element to run the following steps for the media
        // element:
        Self::queue_automatic_track_selection_task(vm, list);
    }

    fn queue_automatic_track_selection_task(vm: &Vm, list: Ref<TextTrackList>) {
        list.automatic_track_selection_task_queued.set(true);
        let cell = crate::bindings::promise::pending_steps(vm, list, |vm, list: Ref<TextTrackList>| {
            list.automatic_track_selection_task_queued.set(false);

            // 1. If the element's blocked-on-parser flag is true, then return.
            if list.blocked_on_parser.get() {
                return;
            }

            // 2. If the element's did-perform-automatic-track-selection flag is true, then return.
            if list.did_perform_automatic_track_selection.get() {
                return;
            }

            // 3. Honor user preferences for automatic text track selection for this element.
            list.honor_user_preferences_for_automatic_text_track_selection(vm);
        });
        // SAFETY: The media element and the cell are live.
        unsafe {
            web_html_media_element_queue_task(
                list.media_element_ptr(),
                cell,
                crate::bindings::promise::run_pending_steps,
            );
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#honor-user-preferences-for-automatic-text-track-selection
    fn honor_user_preferences_for_automatic_text_track_selection(&self, vm: &Vm) {
        // INTEROP: Engines do not use up the automatic text track selection of a media element whose list of text
        //          tracks is empty, so they still select a default track that script adds to it later.
        if self.text_tracks.borrow().is_empty() {
            return;
        }

        // 1. Perform automatic text track selection for subtitles and captions.
        self.perform_automatic_text_track_selection(vm, &[TextTrackKind::Subtitles, TextTrackKind::Captions]);

        // 2. Perform automatic text track selection for descriptions.
        self.perform_automatic_text_track_selection(vm, &[TextTrackKind::Descriptions]);

        // 3. If there are any text tracks in the media element's list of text tracks whose text track kind is chapters
        //    or metadata that correspond to track elements with a default attribute set whose text track mode is set to
        //    disabled, then set the text track mode of all such tracks to hidden.
        let tracks = MarkedVec::new(vm);
        for track in self.text_tracks.borrow().iter() {
            if matches!(track.kind_value(), TextTrackKind::Chapters | TextTrackKind::Metadata)
                && track.corresponds_to_track_element_with_default_attribute()
                && track.mode_value() == TextTrackMode::Disabled
            {
                tracks.push(*track);
            }
        }
        for track in tracks.values().iter() {
            track.set_mode_value(vm, TextTrackMode::Hidden);
        }

        // 4. Set the element's did-perform-automatic-track-selection flag to true.
        self.did_perform_automatic_track_selection.set(true);
    }

    // https://html.spec.whatwg.org/multipage/media.html#perform-automatic-text-track-selection
    fn perform_automatic_text_track_selection(&self, vm: &Vm, kinds: &[TextTrackKind]) {
        // 1. Let candidates be a list consisting of the text tracks in the media element's list of text tracks whose
        //    text track kind is one of the kinds that were passed to the algorithm, if any, in the order given in the
        //    list of text tracks.
        let candidates = MarkedVec::new(vm);
        for track in self.text_tracks.borrow().iter() {
            if kinds.contains(&track.kind_value()) {
                candidates.push(*track);
            }
        }
        let candidates = candidates.values();

        // 2. If candidates is empty, then return.
        if candidates.is_empty() {
            return;
        }

        // 3. If any of the text tracks in candidates have a text track mode set to showing, return.
        if candidates
            .iter()
            .any(|track| track.mode_value() == TextTrackMode::Showing)
        {
            return;
        }

        // 4. If the user has expressed an interest in having a track from candidates enabled based on its text track
        //    kind, text track language, and text track label, then set its text track mode to showing.
        // NB: The user has expressed no such interest, as there is no way to.

        // Otherwise, if there are any text tracks in candidates that correspond to track elements with a default
        // attribute set whose text track mode is set to disabled, then set the text track mode of the first such track
        // to showing.
        if let Some(track) = candidates.iter().find(|track| {
            track.corresponds_to_track_element_with_default_attribute() && track.mode_value() == TextTrackMode::Disabled
        }) {
            track.set_mode_value(vm, TextTrackMode::Showing);
        }
    }

    pub(crate) fn queue_track_event_task(&self, event: TrackListEvent, track: Ref<TextTrack>) {
        let task = match event {
            TrackListEvent::AddTrack => TextTrackEventTask::AddTrack,
            TrackListEvent::RemoveTrack => TextTrackEventTask::RemoveTrack,
        };
        self.queue_task(task, self.event_target.as_ptr(), cell_into_abi(track));
    }

    // https://html.spec.whatwg.org/multipage/media.html#list-of-newly-introduced-cues
    pub(crate) fn add_newly_introduced_cues(&self, vm: &Vm, cues: &[AnyTextTrackCue]) {
        if cues.is_empty() {
            return;
        }

        // Whenever a text track cue is added to the list of cues of a text track that is in the list of text tracks
        // for a media element, that cue must be added to the media element's list of newly introduced cues. Whenever a
        // text track is added to the list of text tracks for a media element, all of the cues in that text track's list
        // of cues must be added to the media element's list of newly introduced cues.
        self.list_of_newly_introduced_cues
            .borrow_mut(vm)
            .extend_from_slice(cues);

        // When a media element's list of newly introduced cues has new cues added while the media element's show
        // poster flag is not set, then the user agent must run the time marches on steps.
        if !self.show_poster() {
            self.time_marches_on(vm, TimeMarchesOnReason::Other);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#list-of-newly-introduced-cues
    pub(crate) fn text_track_cue_or_text_track_removed(&self, vm: &Vm) {
        // When a text track cue is removed from the list of cues of a text track that is in the list of text tracks
        // for a media element, and whenever a text track is removed from the list of text tracks of a media element,
        // if the media element's show poster flag is not set, then the user agent must run the time marches on steps.
        if !self.show_poster() {
            self.time_marches_on(vm, TimeMarchesOnReason::Other);
        }
    }

    fn text_track_index(&self, track: &Ref<TextTrack>) -> usize {
        self.text_tracks
            .borrow()
            .iter()
            .position(|entry| entry.as_ptr() == track.as_ptr())
            .expect("an affected track is in the list of text tracks")
    }

    // https://html.spec.whatwg.org/multipage/media.html#time-marches-on
    pub(crate) fn time_marches_on(&self, vm: &Vm, reason: TimeMarchesOnReason) {
        let media_element = self.media_element_ptr();
        // SAFETY: The media element is live.
        let current_position = unsafe { web_html_media_element_current_playback_position(media_element) };

        // 1. Let current cues be a list of cues, initialized to contain all the cues of all the hidden or showing text
        //    tracks of the media element (not the disabled ones) whose start times are less than or equal to the
        //    current playback position and whose end times are greater than the current playback position.
        // 2. Let other cues be a list of cues, initialized to contain all the cues of hidden and showing text tracks of
        //    the media element that are not present in current cues.
        let current_cues = MarkedVec::new(vm);
        let other_cues = MarkedVec::new(vm);
        for track in self.text_tracks.borrow().iter() {
            if track.mode_value() == TextTrackMode::Disabled {
                continue;
            }
            for cue in track.list_of_cues().iter() {
                if cue.start_time_value() <= current_position && cue.end_time_value() > current_position {
                    current_cues.push(*cue);
                } else {
                    other_cues.push(*cue);
                }
            }
        }
        let (current_cues, other_cues) = (current_cues.values(), other_cues.values());

        // 3. Let last time be the current playback position at the time this algorithm was last run for this media
        //    element, if this is not the first time it has run.
        let last_time = self.time_marches_on_last_time.replace(Some(current_position));

        // 4. If the current playback position has, since the last time this algorithm was run, only changed through its
        //    usual monotonic increase during normal playback, then let missed cues be the list of cues in other cues
        //    whose start times are greater than or equal to last time and whose end times are less than or equal to the
        //    current playback position. Otherwise, let missed cues be an empty list.
        // 5. Remove all the cues in missed cues that are also in the media element's list of newly introduced cues,
        //    and then empty the element's list of newly introduced cues.
        // NB: Missed cues are collected without the newly introduced ones.
        let missed_cues = MarkedVec::new(vm);
        if reason == TimeMarchesOnReason::NormalPlayback
            && let Some(last_time) = last_time
        {
            let newly_introduced_cues = self.list_of_newly_introduced_cues.borrow();
            for cue in other_cues.iter() {
                if cue.start_time_value() >= last_time
                    && cue.end_time_value() <= current_position
                    && !newly_introduced_cues.iter().any(|entry| entry.ptr_eq(cue))
                {
                    missed_cues.push(*cue);
                }
            }
        }
        self.list_of_newly_introduced_cues.borrow_mut(vm).clear();
        let missed_cues = missed_cues.values();

        // 6. If the time was reached through the usual monotonic increase of the current playback position during
        //    normal playback, and if the user agent has not fired a timeupdate event at the element in the past 15 to
        //    250ms and is not still running event handlers for such an event, then the user agent must queue a media
        //    element task given the media element to fire an event named timeupdate at the element. (In the other
        //    cases, such as explicit seeks, relevant events get fired as part of the overall process of changing the
        //    current playback position.)
        if reason == TimeMarchesOnReason::NormalPlayback {
            // SAFETY: The media element is live.
            unsafe { web_html_media_element_queue_time_update_event_if_due(media_element) };
        }

        let is_missed = |cue: &AnyTextTrackCue| missed_cues.iter().any(|entry| entry.ptr_eq(cue));

        // 7. If all of the cues in current cues have their text track cue active flag set, none of the cues in other
        //    cues have their text track cue active flag set, and missed cues is empty, then return.
        if current_cues.iter().all(|cue| cue.is_active())
            && !other_cues.iter().any(|cue| cue.is_active())
            && missed_cues.is_empty()
        {
            return;
        }

        // 8. If the time was reached through the usual monotonic increase of the current playback position during
        //    normal playback, and there are cues in other cues that have their text track cue pause-on-exit flag set
        //    and that either have their text track cue active flag set or are also in missed cues, then immediately
        //    pause the media element.
        if reason == TimeMarchesOnReason::NormalPlayback {
            let should_pause = other_cues
                .iter()
                .any(|cue| cue.pause_on_exit_flag() && (cue.is_active() || is_missed(cue)));
            if should_pause {
                // SAFETY: The media element is live.
                unsafe { web_html_media_element_pause_element(media_element) };
            }
        }

        // 9. Let events be a list of tasks, initially empty. Each task in this list will be associated with a text
        //    track, a text track cue, and a time, which are used to sort the list before the tasks are queued.
        //
        //    Let affected tracks be a list of text tracks, initially empty.
        let events = MarkedVec::new(vm);
        let affected_tracks = MarkedVec::new(vm);

        //    When the steps below say to prepare an event named event for a text track cue target with a time time, the
        //    user agent must run these steps:
        let prepare_an_event = |task: TextTrackEventTask, target: AnyTextTrackCue, time: f64| {
            // 1. Let track be the text track with which the text track cue target is associated.
            let track = target
                .track_object()
                .expect("a cue of a text track is associated with it");

            // 2. Create a task to fire an event named event at target.
            // 3. Add the newly created task to events, associated with the time time, the text track track, and the
            //    text track cue target.
            events.push(CueEvent { task, target, time });

            // 4. Add track to affected tracks.
            if !affected_tracks
                .values()
                .iter()
                .any(|entry: &Ref<TextTrack>| entry.as_ptr() == track.as_ptr())
            {
                affected_tracks.push(track);
            }
        };

        // 10. For each text track cue in missed cues, prepare an event named enter for the TextTrackCue object with the
        //     text track cue start time.
        for cue in missed_cues.iter() {
            prepare_an_event(TextTrackEventTask::Enter, *cue, cue.start_time_value());
        }

        // 11. For each text track cue in other cues that either has its text track cue active flag set or is in missed
        //     cues, prepare an event named exit for the TextTrackCue object with the later of the text track cue end
        //     time and the text track cue start time.
        for cue in other_cues.iter() {
            if cue.is_active() || is_missed(cue) {
                let time = cue.end_time_value().max(cue.start_time_value());
                prepare_an_event(TextTrackEventTask::Exit, *cue, time);
            }
        }

        // 12. For each text track cue in current cues that does not have its text track cue active flag set, prepare an
        //     event named enter for the TextTrackCue object with the text track cue start time.
        for cue in current_cues.iter() {
            if !cue.is_active() {
                prepare_an_event(TextTrackEventTask::Enter, *cue, cue.start_time_value());
            }
        }

        // 13. Sort the tasks in events in ascending time order (tasks with earlier times first).
        //
        //     Further sort tasks in events that have the same time by the relative text track cue order of the text
        //     track cues associated with these tasks.
        //
        //     Finally, sort tasks in events that have the same time and same text track cue order by placing tasks that
        //     fire enter events before those that fire exit events.
        let index_in_text_track_list_of_cues = |cue: &AnyTextTrackCue| {
            let track = cue.track_object().expect("a cue of a text track is associated with it");
            let index = track.list_of_cues().iter().position(|entry| entry.ptr_eq(cue));
            index.expect("a cue is in the list of cues of its track")
        };
        let precedes = |a: &CueEvent, b: &CueEvent| {
            if a.time != b.time {
                return a.time < b.time;
            }
            let a_track_index = self.text_track_index(&a.target.track_object().expect("a cue has a track"));
            let b_track_index = self.text_track_index(&b.target.track_object().expect("a cue has a track"));
            if a_track_index != b_track_index {
                return a_track_index < b_track_index;
            }
            let a_cue_index = index_in_text_track_list_of_cues(&a.target);
            let b_cue_index = index_in_text_track_list_of_cues(&b.target);
            if a_cue_index != b_cue_index {
                return a_cue_index < b_cue_index;
            }
            matches!(a.task, TextTrackEventTask::Enter) && matches!(b.task, TextTrackEventTask::Exit)
        };
        events
            .values_mut()
            .sort_by(|a, b| ordering_of(precedes(a, b), precedes(b, a)));

        // 14. Queue a media element task given the media element for each task in events, in list order.
        for event in events.values().iter() {
            self.queue_task(event.task, event.target.event_target().as_ptr(), core::ptr::null_mut());
        }

        // 15. Sort affected tracks in the same order as the text tracks appear in the media element's list of text
        //     tracks, and remove duplicates.
        affected_tracks
            .values_mut()
            .sort_by_key(|track| self.text_track_index(track));

        // 16. For each text track in affected tracks, in the list order, queue a media element task given the media
        //     element to fire an event named cuechange at the TextTrack object, and, if the text track has a
        //     corresponding track element, to then fire an event named cuechange at the track element as well.
        for track in affected_tracks.values().iter() {
            let track_element = track.track_element().map_or(core::ptr::null_mut(), CppCell::as_ptr);
            self.queue_task(
                TextTrackEventTask::CueChange,
                track.event_target().as_ptr(),
                track_element,
            );
        }

        // 17. Set the text track cue active flag of all the cues in the current cues, and unset the text track cue
        //     active flag of all the cues in the other cues.
        for cue in current_cues.iter() {
            cue.set_active(true);
        }
        for cue in other_cues.iter() {
            cue.set_active(false);
        }

        // FIXME: 18. Run the rules for updating the text track rendering of each of the text tracks in affected tracks
        //            that are showing, providing the text track's text track language as the fallback language if it
        //            is not the empty string. For example, for text tracks based on WebVTT, the rules for updating the
        //            display of WebVTT text tracks.
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttracklist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.text_tracks.borrow().len()).expect("a list has fewer tracks than an index can name"))
    }

    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Ref<TextTrack>> {
        // To determine the value of an indexed property of a TextTrackList object for a given index index, the user
        // agent must return the indexth text track in the list represented by the TextTrackList object.
        Ok(self.text_tracks.borrow()[index as usize])
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttracklist-gettrackbyid
    pub(crate) fn get_track_by_id(
        &self,
        _: &BrandedCallContext<'_>,
        id: Utf16String,
    ) -> WebIdlResult<Option<Ref<TextTrack>>> {
        // The getTrackById(id) method must return the first TextTrack in the TextTrackList object whose id IDL
        // attribute would return a value equal to the value of the id argument. When no tracks match the given
        // argument, the method must return null.
        Ok(self
            .text_tracks
            .borrow()
            .iter()
            .find(|track| track.identifier_is(&id))
            .copied())
    }
}

/// The ordering of two elements, of which `less` says whether the first sorts before the second, and `greater` whether
/// the second sorts before the first.
fn ordering_of(less: bool, greater: bool) -> core::cmp::Ordering {
    if less {
        core::cmp::Ordering::Less
    } else if greater {
        core::cmp::Ordering::Greater
    } else {
        core::cmp::Ordering::Equal
    }
}

/// Creates a TextTrackList, which is the list of text tracks of the media element if one is given.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_create(media_element: Option<&LentCppCell<cpp_class::Cell>>) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(TextTrackList::create(vm, media_element.map(CppCell::from_lent)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_event_target(list: &InterfaceCell) -> *mut c_void {
    list.implementation::<TextTrackList>().event_target.as_ptr()
}

// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_time_marches_on(list: &InterfaceCell, reason: TimeMarchesOnReason) {
    let vm = list.vm();
    list.implementation::<TextTrackList>().time_marches_on(vm, reason);
}

/// Sets the blocked-on-parser flag of the media element whose list of text tracks this is, which an HTML or XML parser
/// created. https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_set_blocked_on_parser(list: &InterfaceCell) {
    list.implementation::<TextTrackList>().blocked_on_parser.set(true);
}

// https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_media_element_popped_off_parser_stack(list: &InterfaceCell) {
    let vm = list.vm();
    let list = list.implementation::<TextTrackList>();

    // When a media element is popped off the stack of open elements of an HTML parser or XML parser, the user agent
    // must honor user preferences for automatic text track selection, populate the list of pending text tracks, and set
    // the element's blocked-on-parser flag to false.
    list.honor_user_preferences_for_automatic_text_track_selection(vm);
    // FIXME: Populate the list of pending text tracks.
    list.blocked_on_parser.set(false);
}

/// The node that a cell that is a node is.
fn node_cell(cell: &CppCell) -> &NodeCell {
    // SAFETY: The cell is a live node, which the CppCell keeps alive for as long as it is borrowed.
    unsafe { &*cell.as_ptr().cast_const().cast::<NodeCell>() }
}

/// Queues the media element task that honors user preferences for automatic text track selection again, if the media
/// element load algorithm removed it.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_media_element_tasks_removed(list: &InterfaceCell) {
    let vm = list.vm();
    let list = list.object::<TextTrackList>();
    if list.automatic_track_selection_task_queued.get() {
        TextTrackList::queue_automatic_track_selection_task(vm, list);
    }
}

/// Unsets the text track cue active flag of the cues of the text tracks of the list.
/// https://html.spec.whatwg.org/multipage/media.html#text-track-cue-active-flag
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_list_unset_active_flag_of_cues(list: &InterfaceCell) {
    for track in list.implementation::<TextTrackList>().text_tracks.borrow().iter() {
        track.unset_active_flag_of_cues();
    }
}

// https://html.spec.whatwg.org/multipage/media.html#dom-media-addtexttrack
pub(crate) fn add_text_track(
    vm: &Vm,
    list: Ref<TextTrackList>,
    kind: TextTrackKind,
    label: Utf16String,
    language: Utf16String,
) -> Ref<TextTrack> {
    // 1. Create a new TextTrack object.
    let text_track = TextTrack::create(vm, None);

    // 2. Create a new text track corresponding to the new object, and set its text track kind to kind, its text track
    //    label to label, its text track language to language, its text track readiness state to the text track loaded
    //    state, its text track mode to the text track hidden mode, and its text track list of cues to an empty list.
    text_track.set_kind(kind);
    text_track.set_label(label);
    text_track.set_language(language);
    text_track.set_readiness_state(vm, ReadinessState::Loaded);
    text_track.set_mode_value(vm, TextTrackMode::Hidden);

    // FIXME: 3. Initially, the text track list of cues is not associated with any rules for updating the text track
    //           rendering. When a text track cue is added to it, the text track list of cues has its rules
    //           permanently set accordingly.

    // 4. Add the new text track to the media element's list of text tracks.
    list.add_track(vm, text_track);
    text_track.set_media_element_text_tracks(vm, Some(list));

    // 5. Queue a media element task given the media element to fire an event named addtrack at the media element's
    //    textTracks attribute's TextTrackList object, using TrackEvent, with the track attribute initialized to the new
    //    text track's TextTrack object.
    list.queue_track_event_task(TrackListEvent::AddTrack, text_track);

    // 6. Return the new TextTrack object.
    text_track
}
