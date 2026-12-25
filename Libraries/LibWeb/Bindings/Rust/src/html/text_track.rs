/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextTrack, https://html.spec.whatwg.org/multipage/media.html#texttrack, and the steps of the track element whose
//! text track it is, https://html.spec.whatwg.org/multipage/media.html#the-track-element
//!
//! A track element keeps a TextTrack, which keeps the state of the track processing model of the element.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, RecordedCell, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::{TimeMarchesOnReason, TrackElementAttribute};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::deferred_invoke;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::html::text_track_cue::AnyTextTrackCue;
use crate::html::text_track_cue_list::TextTrackCueList;
use crate::html::text_track_list::TextTrackList;
use crate::web_vtt::parser::{ParsedCue, parse_webvtt_file};
use crate::web_vtt::vtt_cue::VTTCue;

use crate::bindings::dom_node::dom_exception;

unsafe extern "C" {
    fn web_html_track_element_fetch(
        element: *mut c_void,
        track: *mut c_void,
        url: usize,
        src_generation: u64,
    ) -> *mut c_void;
    fn web_html_track_element_abort_fetch(element: *mut c_void, fetch_controller: *mut c_void);
    fn web_html_track_element_queue_task(
        element: *mut c_void,
        task_source: u8,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

/// HTML::Task::Source, of the tasks that the track element queues.
#[repr(u8)]
#[derive(Clone, Copy)]
enum TrackElementTaskSource {
    DOMManipulation = 1,
    Networking = 3,
}

// https://html.spec.whatwg.org/multipage/media.html#texttrackkind
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextTrackKind {
    Subtitles,
    Captions,
    Descriptions,
    Chapters,
    Metadata,
}

// https://html.spec.whatwg.org/multipage/media.html#texttrackmode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextTrackMode {
    Disabled,
    Hidden,
    Showing,
}

// https://html.spec.whatwg.org/multipage/media.html#text-track-readiness-state
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadinessState {
    NotLoaded,
    Loading,
    Loaded,
    FailedToLoad,
}

// https://html.spec.whatwg.org/multipage/media.html#texttrack
#[derive(Trace)]
pub(crate) struct TextTrack {
    event_target: CppEventTarget,
    this: RecordedCell<Option<Ref<TextTrack>>>,

    // https://html.spec.whatwg.org/multipage/media.html#text-track-kind
    #[gc(untraced = "an enum holds no cells")]
    kind: Cell<TextTrackKind>,
    // https://html.spec.whatwg.org/multipage/media.html#text-track-label
    #[gc(untraced)]
    label: RefCell<Utf16String>,
    // https://html.spec.whatwg.org/multipage/media.html#text-track-language
    #[gc(untraced)]
    language: RefCell<Utf16String>,
    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-id
    #[gc(untraced)]
    id: RefCell<Utf16String>,
    // https://html.spec.whatwg.org/multipage/media.html#text-track-mode
    #[gc(untraced = "an enum holds no cells")]
    mode: Cell<TextTrackMode>,
    // https://html.spec.whatwg.org/multipage/media.html#text-track-readiness-state
    #[gc(untraced = "an enum holds no cells")]
    readiness_state: Cell<ReadinessState>,

    // https://html.spec.whatwg.org/multipage/media.html#text-track-list-of-cues
    list_of_cues: GcRefCell<Vec<AnyTextTrackCue>>,
    next_cue_order_added: Cell<u64>,

    /// The track element that the text track corresponds to, if any.
    track_element: Option<CppCell>,
    /// Whether the track element that the text track corresponds to, if any, has a default attribute.
    track_element_has_default_attribute: Cell<bool>,
    /// The list of text tracks of the media element whose list of text tracks the text track is in, if any.
    media_element_text_tracks: GcRefCell<Option<Ref<TextTrackList>>>,

    cues: GcRefCell<Option<Ref<TextTrackCueList>>>,
    active_cues: GcRefCell<Option<Ref<TextTrackCueList>>>,

    // https://html.spec.whatwg.org/multipage/media.html#track-url
    #[gc(untraced)]
    track_url: RefCell<Utf16String>,
    /// Whether an occurrence of the track processing model is running for the text track and its track element.
    loading: Cell<bool>,
    /// Whether the track processing model waits until the track URL changes, at step 12.
    awaiting_track_url_change: Cell<bool>,
    /// The URL that the track processing model took from the track URL at step 7.
    #[gc(untraced)]
    processing_model_url: RefCell<Utf16String>,
    /// Whether the track processing model waits until the readiness state is no longer loading, at step 11.
    awaiting_readiness: Cell<bool>,
    /// Incremented whenever the src attribute changes, so cues from a previously given URL are not added.
    src_generation: Cell<u64>,
    fetch_controller: GcRefCell<Option<CppFetchController>>,
    /// The src generation of the fetch that the track processing model started last.
    fetch_src_generation: Cell<u64>,
    /// The src generation of the fetch that the track processing model aborted last, whose pending tasks are
    /// discarded.
    aborted_src_generation: Cell<Option<u64>>,
    /// Whether the track processing model jumped to the step labeled top and awaits a stable state.
    awaiting_stable_state: Cell<bool>,
}

impl Wrappable for TextTrack {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for TextTrack {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// The text track kind that a value of the kind attribute of a track element maps to,
/// https://html.spec.whatwg.org/multipage/media.html#attr-track-kind
fn text_track_kind_from_string(value: &Utf16String) -> TextTrackKind {
    let value = value.to_utf16();
    let is = |keyword: &str| {
        value.len() == keyword.len()
            && value
                .iter()
                .zip(keyword.bytes())
                .all(|(unit, byte)| u8::try_from(*unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
    };
    if value.is_empty() || is("subtitles") {
        return TextTrackKind::Subtitles;
    }
    if is("captions") {
        return TextTrackKind::Captions;
    }
    if is("descriptions") {
        return TextTrackKind::Descriptions;
    }
    if is("chapters") {
        return TextTrackKind::Chapters;
    }
    TextTrackKind::Metadata
}

// https://html.spec.whatwg.org/multipage/media.html#text-track-cue-order
fn cue_order_precedes(a: &AnyTextTrackCue, b: &AnyTextTrackCue) -> bool {
    // Within each group, cues must be sorted by their start time, earliest first; then, any cues with the same start
    // time must be sorted by their end time, latest first; and finally, any cues with identical end times must be
    // sorted in the order they were last added to their respective text track list of cues, oldest first.
    if a.start_time_value() != b.start_time_value() {
        return a.start_time_value() < b.start_time_value();
    }
    if a.end_time_value() != b.end_time_value() {
        return a.end_time_value() > b.end_time_value();
    }
    a.order_added() < b.order_added()
}

impl TextTrack {
    pub(crate) fn create(vm: &Vm, track_element: Option<CppCell>) -> Ref<TextTrack> {
        let track = allocate(vm, |_| TextTrack {
            event_target: CppEventTarget::new(),
            this: RecordedCell::new(None),
            kind: Cell::new(TextTrackKind::Subtitles),
            label: RefCell::default(),
            language: RefCell::default(),
            id: RefCell::default(),
            mode: Cell::new(TextTrackMode::Disabled),
            readiness_state: Cell::new(ReadinessState::NotLoaded),
            list_of_cues: GcRefCell::new(Vec::new()),
            next_cue_order_added: Cell::new(0),
            track_element,
            track_element_has_default_attribute: Cell::new(false),
            media_element_text_tracks: GcRefCell::new(None),
            cues: GcRefCell::new(None),
            active_cues: GcRefCell::new(None),
            track_url: RefCell::default(),
            loading: Cell::new(false),
            awaiting_track_url_change: Cell::new(false),
            processing_model_url: RefCell::default(),
            awaiting_readiness: Cell::new(false),
            src_generation: Cell::new(0),
            fetch_controller: GcRefCell::new(None),
            fetch_src_generation: Cell::new(0),
            aborted_src_generation: Cell::new(None),
            awaiting_stable_state: Cell::new(false),
        });
        track.this.set(Some(track));
        track.event_target.set_owner(track);
        track
    }

    fn this(&self) -> Ref<TextTrack> {
        self.this.get().expect("a text track knows itself after allocation")
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    pub(crate) fn track_element(&self) -> Option<&CppCell> {
        self.track_element.as_ref()
    }

    pub(crate) fn mode_value(&self) -> TextTrackMode {
        self.mode.get()
    }

    pub(crate) fn kind_value(&self) -> TextTrackKind {
        self.kind.get()
    }

    pub(crate) fn corresponds_to_track_element_with_default_attribute(&self) -> bool {
        self.track_element.is_some() && self.track_element_has_default_attribute.get()
    }

    pub(crate) fn readiness_state(&self) -> ReadinessState {
        self.readiness_state.get()
    }

    pub(crate) fn identifier_is(&self, id: &Utf16String) -> bool {
        *self.id.borrow() == *id
    }

    /// The cues of the text track list of cues, for as long as nothing changes the list.
    pub(crate) fn list_of_cues(&self) -> core::cell::Ref<'_, Vec<AnyTextTrackCue>> {
        self.list_of_cues.borrow()
    }

    pub(crate) fn media_element_text_tracks(&self) -> Option<Ref<TextTrackList>> {
        *self.media_element_text_tracks.borrow()
    }

    pub(crate) fn set_media_element_text_tracks(&self, vm: &Vm, list: Option<Ref<TextTrackList>>) {
        *self.media_element_text_tracks.borrow_mut(vm) = list;
    }

    pub(crate) fn set_id(&self, id: Utf16String) {
        *self.id.borrow_mut() = id;
    }

    pub(crate) fn set_kind(&self, kind: TextTrackKind) {
        self.kind.set(kind);
    }

    pub(crate) fn set_label(&self, label: Utf16String) {
        *self.label.borrow_mut() = label;
    }

    pub(crate) fn set_language(&self, language: Utf16String) {
        *self.language.borrow_mut() = language;
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-mode
    pub(crate) fn set_mode_value(&self, vm: &Vm, mode: TextTrackMode) {
        if self.mode.get() == mode {
            return;
        }
        self.mode.set(mode);

        if mode == TextTrackMode::Disabled {
            self.unset_active_flag_of_cues();
        }

        if let Some(list) = self.media_element_text_tracks() {
            list.text_track_mode_changed();
        }

        // https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
        // When a text track corresponding to a track element experiences any of the following circumstances, the user
        // agent must start the track processing model for that text track and its track element:
        // - The text track has its text track mode changed.
        if self.track_element.is_some() && !self.continue_after_track_url_change(vm) {
            self.start_the_track_processing_model(vm);
        }

        // FIXME: Update activeSourceBuffers for tracks from a SourceBuffer:
        //        https://w3c.github.io/media-source/#active-source-buffer-changes
    }

    pub(crate) fn set_readiness_state(&self, vm: &Vm, readiness_state: ReadinessState) {
        self.readiness_state.set(readiness_state);

        // 11. Wait until the text track readiness state is no longer set to loading.
        if self.awaiting_readiness.get() && readiness_state != ReadinessState::Loading {
            self.track_became_ready(vm);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#text-track-cue-active-flag
    pub(crate) fn unset_active_flag_of_cues(&self) {
        // The user agent must synchronously unset this flag whenever the text track cue is removed from its text
        // track's text track list of cues; whenever the text track itself is removed from its media element's list of
        // text tracks or has its text track mode changed to disabled; and whenever the media element's readyState is
        // changed back to HAVE_NOTHING.
        // FIXME: When the flag is unset in this way for one or more cues in text tracks that were showing prior to the
        //        relevant incident, the user agent must, after having unset the flag for all the affected cues, apply
        //        the rules for updating the text track rendering of those text tracks.
        for cue in self.list_of_cues.borrow().iter() {
            cue.set_active(false);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#text-track-cue-order
    fn sort_text_track_list_of_cues(&self, vm: &Vm) {
        // NB: No two cues of a track tie in text track cue order, as they were added to the track in turn.
        self.list_of_cues.borrow_mut(vm).sort_by(|a, b| {
            if cue_order_precedes(a, b) {
                core::cmp::Ordering::Less
            } else if cue_order_precedes(b, a) {
                core::cmp::Ordering::Greater
            } else {
                core::cmp::Ordering::Equal
            }
        });
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrackcue-starttime
    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrackcue-endtime
    pub(crate) fn cue_timing_changed(&self, vm: &Vm) {
        self.sort_text_track_list_of_cues(vm);

        // ...if the TextTrackCue object's text track cue is in a text track's list of cues, and that text track is in
        // a media element's list of text tracks, and the media element's show poster flag is not set, then run the
        // time marches on steps for that media element.
        if let Some(list) = self.media_element_text_tracks()
            && !list.show_poster()
        {
            list.time_marches_on(vm, TimeMarchesOnReason::Other);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-addcue
    pub(crate) fn add_cue_to_list(&self, vm: &Vm, cue: AnyTextTrackCue) {
        // 1. Let list be this's text track list of cues.
        // FIXME: 2. If list does not yet have any associated rules for updating the text track rendering, then
        //           associate list with the rules for updating the text track rendering appropriate to cue.
        // FIXME: 3. If list's associated rules for updating the text track rendering are not the same rules for
        //           updating the text track rendering as appropriate for cue, then throw an "InvalidStateError"
        //           DOMException.

        // 4. If the given cue is in a text track list of cues, then remove cue from that text track list of cues.
        if let Some(track) = cue.track_object() {
            {
                let mut cues = track.list_of_cues.borrow_mut(vm);
                if let Some(index) = cues.iter().position(|entry| entry.ptr_eq(&cue)) {
                    cues.remove(index);
                }
            }
            cue.set_active(false);
            if let Some(list) = track.media_element_text_tracks() {
                list.text_track_cue_or_text_track_removed(vm);
            }
        }

        // 5. Add cue to list.
        cue.set_track_object(vm, Some(self.this()));
        let order_added = self.next_cue_order_added.get();
        self.next_cue_order_added.set(order_added + 1);
        cue.set_order_added(order_added);
        {
            let mut cues = self.list_of_cues.borrow_mut(vm);
            let index = cues.partition_point(|entry| cue_order_precedes(entry, &cue));
            cues.insert(index, cue);
        }

        if let Some(list) = self.media_element_text_tracks() {
            list.add_newly_introduced_cues(vm, &[cue]);
        }
    }

    fn empty_text_track_list_of_cues(&self, vm: &Vm) {
        if self.list_of_cues.borrow().is_empty() {
            return;
        }

        for cue in self.list_of_cues.borrow().iter() {
            cue.set_track_object(vm, None);
            cue.set_active(false);
        }
        self.list_of_cues.borrow_mut(vm).clear();

        if let Some(list) = self.media_element_text_tracks() {
            list.text_track_cue_or_text_track_removed(vm);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-kind
    pub(crate) fn kind(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<TextTrackKind> {
        Ok(self.kind.get())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-label
    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.label.borrow().clone())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-language
    pub(crate) fn language(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.language.borrow().clone())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.id.borrow().clone())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-mode
    pub(crate) fn mode(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<TextTrackMode> {
        Ok(self.mode.get())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-mode
    pub(crate) fn set_mode(&self, cx: &BrandedCallContext<'_>, value: TextTrackMode) -> WebIdlResult<()> {
        self.set_mode_value(cx.vm(), value);
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-cues
    pub(crate) fn cues(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<TextTrackCueList>>> {
        // 1. If this's mode is the text track disabled mode, then return null.
        if self.mode.get() == TextTrackMode::Disabled {
            return Ok(None);
        }

        // 2. Return a live TextTrackCueList object that represents the subset of this's text track list of cues whose
        //    end times occur at or after the earliest possible position when the script started, in text track cue
        //    order.
        // For each TextTrack object, when an object is returned, the same TextTrackCueList object must be returned
        // each time.
        if self.cues.borrow().is_none() {
            let list = TextTrackCueList::create(cx.vm(), self.this(), false);
            *self.cues.borrow_mut(cx.vm()) = Some(list);
        }
        Ok(*self.cues.borrow())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-activecues
    pub(crate) fn active_cues(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<TextTrackCueList>>> {
        // 1. If this's mode is the text track disabled mode, then return null.
        if self.mode.get() == TextTrackMode::Disabled {
            return Ok(None);
        }

        // 2. Return a live TextTrackCueList object that represents the subset of this's text track list of cues whose
        //    active flag was set when the script started, in text track cue order.
        // For each TextTrack object, when an object is returned, the same TextTrackCueList object must be returned
        // each time.
        if self.active_cues.borrow().is_none() {
            let list = TextTrackCueList::create(cx.vm(), self.this(), true);
            *self.active_cues.borrow_mut(cx.vm()) = Some(list);
        }
        Ok(*self.active_cues.borrow())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-addcue
    pub(crate) fn add_cue(&self, cx: &BrandedCallContext<'_>, cue: AnyTextTrackCue) -> WebIdlResult<()> {
        self.add_cue_to_list(cx.vm(), cue);
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-removecue
    pub(crate) fn remove_cue(&self, cx: &BrandedCallContext<'_>, cue: AnyTextTrackCue) -> WebIdlResult<()> {
        // 1. If the given cue is not in this's text track list of cues, then throw a "NotFoundError" DOMException.
        let index = self.list_of_cues.borrow().iter().position(|entry| entry.ptr_eq(&cue));
        let Some(index) = index else {
            return Err(dom_exception(
                "NotFoundError",
                "Cue is not in this text track's list of cues",
            ));
        };

        // 2. Remove cue from this's text track list of cues.
        self.list_of_cues.borrow_mut(cx.vm()).remove(index);
        cue.set_track_object(cx.vm(), None);
        cue.set_active(false);

        if let Some(list) = self.media_element_text_tracks() {
            list.text_track_cue_or_text_track_removed(cx.vm());
        }
        Ok(())
    }

    fn track_element_ptr(&self) -> *mut c_void {
        self.track_element
            .as_ref()
            .expect("only the text track of a track element runs the track processing model")
            .as_ptr()
    }

    fn track_element_cell(&self) -> &NodeCell {
        // SAFETY: The track element is live.
        unsafe { &*self.track_element_ptr().cast::<NodeCell>() }
    }

    fn track_is_hidden_or_showing(&self) -> bool {
        matches!(self.mode.get(), TextTrackMode::Hidden | TextTrackMode::Showing)
    }

    // https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
    fn attribute_changed(&self, vm: &Vm, attribute: TrackElementAttribute, value: Option<Utf16String>) {
        let value_or_empty = || value.clone().unwrap_or_default();

        // As the kind, label, and srclang attributes are set, changed, or removed, the text track must update
        // accordingly, as per the definitions above.
        match attribute {
            TrackElementAttribute::Kind => self.kind.set(text_track_kind_from_string(&value_or_empty())),
            TrackElementAttribute::Label => self.set_label(value_or_empty()),
            TrackElementAttribute::Srclang => self.set_language(value_or_empty()),
            TrackElementAttribute::Src => {
                // https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks:attr-track-src
                // Whenever a track element has its src attribute set, changed, or removed, the user agent must
                // immediately empty the element's text track's text track list of cues. (This also causes the
                // algorithm above to stop adding cues from the resource being obtained using the previously given
                // URL, if any.)
                self.empty_text_track_list_of_cues(vm);
                self.src_generation.set(self.src_generation.get() + 1);

                let Some(value) = value else {
                    return;
                };

                // https://html.spec.whatwg.org/multipage/media.html#attr-track-src
                // When the element's src attribute is set, run these steps:
                // 1. Let trackURL be failure.
                let mut track_url = None;

                // 2. Let value be the element's src attribute value.
                // 3. If value is not the empty string, then set trackURL to the result of encoding-parsing-and-
                //    serializing a URL given value, relative to the element's node document.
                if !value.is_empty() {
                    track_url = dom_bindings::encoding_parse_and_serialize_url(
                        on_main_thread(vm),
                        self.track_element_cell(),
                        value.as_units(),
                    );
                }

                // 4. Set the element's track URL to trackURL if it is not failure; otherwise to the empty string.
                self.set_track_url(vm, track_url.unwrap_or_default());
            }
            TrackElementAttribute::Id => {
                // https://html.spec.whatwg.org/multipage/media.html#dom-texttrack-id
                // For tracks that correspond to track elements, the track's identifier is the value of the element's
                // id attribute, if any.
                *self.id.borrow_mut() = value_or_empty();
            }
            TrackElementAttribute::Default => self.track_element_has_default_attribute.set(value.is_some()),
        }
    }

    fn set_track_url(&self, vm: &Vm, track_url: Utf16String) {
        if *self.track_url.borrow() == track_url {
            return;
        }
        *self.track_url.borrow_mut() = track_url;

        let track_is_hidden_or_showing = self.track_is_hidden_or_showing();

        // https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
        // If, while fetching is ongoing, either:
        // - the track URL changes so that it is no longer equal to URL, while the text track mode is set to hidden or
        //   showing; or
        // - the text track mode changes to hidden or showing, while the track URL is not equal to URL,
        // ...then the user agent must abort fetching, discarding any pending tasks generated by that algorithm (and in
        // particular, not adding any cues to the text track list of cues after the moment the URL changed), and then
        // queue an element task on the DOM manipulation task source given the track element that first changes the
        // text track readiness state to failed to load and then fires an event named error at the track element.
        let fetch_controller = self.fetch_controller.borrow().clone();
        if self.loading.get()
            && track_is_hidden_or_showing
            && let Some(fetch_controller) = fetch_controller
        {
            self.loading.set(false);
            // SAFETY: The track element and the fetch controller are live.
            unsafe { web_html_track_element_abort_fetch(self.track_element_ptr(), fetch_controller.as_ptr()) };
            self.aborted_src_generation.set(Some(self.fetch_src_generation.get()));
            self.track_failed_to_load(vm);
        }

        self.continue_after_track_url_change(vm);
    }

    // https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
    fn continue_after_track_url_change(&self, vm: &Vm) -> bool {
        // 12. Wait until the track URL is no longer equal to URL, at the same time as the text track mode is set to
        //     hidden or showing.
        if !self.awaiting_track_url_change.get()
            || *self.track_url.borrow() == *self.processing_model_url.borrow()
            || !self.track_is_hidden_or_showing()
        {
            return false;
        }
        self.awaiting_track_url_change.set(false);

        // 13. Jump to the step labeled top.
        // NB: The step labeled top awaits a stable state, so the steps that follow it run once whatever changed the
        //     track URL or the text track mode has finished.
        self.awaiting_stable_state.set(true);
        deferred_invoke(vm, self.this(), |vm, track| {
            track.awaiting_stable_state.set(false);
            track.start_the_track_processing_model_parallel_steps(vm);
        });
        true
    }

    // https://html.spec.whatwg.org/multipage/media.html#sourcing-out-of-band-text-tracks
    fn parent_changed(&self, vm: &Vm, old_list: Option<Ref<TextTrackList>>, new_list: Option<Ref<TextTrackList>>) {
        // When a track element's parent element changes and the old parent was a media element, then the user agent
        // must remove the track element's corresponding text track from the media element's list of text tracks, and
        // then queue a media element task given the media element to fire an event named removetrack at the media
        // element's textTracks attribute's TextTrackList object, using TrackEvent, with the track attribute initialized
        // to the text track.
        if let Some(list) = old_list {
            list.remove_track(vm, self.this());
            self.set_media_element_text_tracks(vm, None);
            self.unset_active_flag_of_cues();
            list.text_track_cue_or_text_track_removed(vm);
            list.queue_track_event_task(TrackListEvent::RemoveTrack, self.this());
        }

        // When a track element's parent element changes and the new parent is a media element, then the user agent
        // must add the track element's corresponding text track to the media element's list of text tracks, and then
        // queue a media element task given the media element to fire an event named addtrack at the media element's
        // textTracks attribute's TextTrackList object, using TrackEvent, with the track attribute initialized to the
        // text track.
        if let Some(list) = new_list {
            list.add_track(vm, self.this());
            self.set_media_element_text_tracks(vm, Some(list));
            list.add_newly_introduced_cues(vm, &self.list_of_cues.borrow());
            list.queue_track_event_task(TrackListEvent::AddTrack, self.this());
            TextTrackList::text_track_corresponding_to_track_element_added(vm, list);

            // https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
            // When a text track corresponding to a track element experiences any of the following circumstances, the
            // user agent must start the track processing model for that text track and its track element:
            // - The track element's parent element changes and the new parent is a media element.
            self.start_the_track_processing_model(vm);
        }
    }

    fn inserted(&self, vm: &Vm, parent_list: Option<Ref<TextTrackList>>) {
        if let Some(list) = parent_list
            && !list.contains(&self.this())
        {
            self.parent_changed(vm, None, Some(list));
        }

        self.start_the_track_processing_model(vm);
    }

    // https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
    fn start_the_track_processing_model(&self, vm: &Vm) {
        // 1. If another occurrence of this algorithm is already running for this text track and its track element,
        //    return, letting that other algorithm take care of this element.
        // NB: An occurrence that got past step 4 runs from then on, as it either loads or waits at step 11 or 12.
        if self.loading.get()
            || self.awaiting_readiness.get()
            || self.awaiting_track_url_change.get()
            || self.awaiting_stable_state.get()
        {
            return;
        }

        // 2. If the text track's text track mode is not set to one of hidden or showing, then return.
        if !self.track_is_hidden_or_showing() {
            return;
        }

        // 3. If the text track's track element does not have a media element as a parent, return.
        if !dom_bindings::track_element_parent_is_media_element(on_main_thread(vm), self.track_element_cell()) {
            return;
        }

        self.loading.set(true);

        // 4. Run the remainder of these steps in parallel, allowing whatever caused these steps to run to continue.
        deferred_invoke(vm, self.this(), |vm, track| {
            track.start_the_track_processing_model_parallel_steps(vm);
        });
    }

    fn start_the_track_processing_model_parallel_steps(&self, vm: &Vm) {
        // 5. Top: Await a stable state. The synchronous section consists of the following steps.

        // 6. ⌛ Set the text track readiness state to loading.
        self.set_readiness_state(vm, ReadinessState::Loading);

        // 7. ⌛ Let URL be the track URL of the track element.
        let url = self.track_url.borrow().clone();
        *self.processing_model_url.borrow_mut() = url.clone();

        // 8. ⌛ If the track element's parent is a media element, then let corsAttributeState be the state of the
        //    parent media element's crossorigin content attribute. Otherwise, let corsAttributeState be No CORS.
        // NB: web_html_track_element_fetch() takes this step, as it fetches.

        // 9. End the synchronous section, continuing the remaining steps in parallel.

        // 10. If URL is not the empty string, then:
        if !url.is_empty() {
            // 1. Let request be the result of creating a potential-CORS request given URL, "track", and
            //    corsAttributeState, and with the same-origin fallback flag set.
            // 2. Set request's client to the track element's node document's relevant settings object.
            // 3. Set request's initiator type to "track".
            // 4. Fetch request.
            self.loading.set(true);
            self.fetch_src_generation.set(self.src_generation.get());
            // SAFETY: The track element and the text track are live, the URL is a live string while the call borrows it,
            //         and LibWeb returns a live fetch controller.
            let fetch_controller = unsafe {
                CppFetchController::from_raw(web_html_track_element_fetch(
                    self.track_element_ptr(),
                    cell_into_abi(self.this()),
                    url.raw_identity(),
                    self.src_generation.get(),
                ))
            };
            *self.fetch_controller.borrow_mut(vm) = Some(fetch_controller);
        } else {
            self.loading.set(false);
            self.track_failed_to_load(vm);
        }

        // 11. Wait until the text track readiness state is no longer set to loading.
        if self.readiness_state.get() == ReadinessState::Loading {
            self.awaiting_readiness.set(true);
        } else {
            self.track_became_ready(vm);
        }
    }

    fn track_became_ready(&self, vm: &Vm) {
        self.awaiting_readiness.set(false);

        // 12. Wait until the track URL is no longer equal to URL, at the same time as the text track mode is set to
        //     hidden or showing.
        // NB: The track URL may have changed while the track was loading, in which case the wait is already over.
        self.awaiting_track_url_change.set(true);
        self.continue_after_track_url_change(vm);
    }

    fn queue_track_element_task<C: Trace + Clone + 'static>(
        &self,
        vm: &Vm,
        task_source: TrackElementTaskSource,
        captures: C,
        steps: fn(&Vm, C),
    ) {
        let cell = crate::bindings::promise::pending_steps(vm, captures, steps);
        // SAFETY: The track element and the cell are live.
        unsafe {
            web_html_track_element_queue_task(
                self.track_element_ptr(),
                task_source as u8,
                cell,
                crate::bindings::promise::run_pending_steps,
            );
        }
    }

    fn track_failed_to_load(&self, vm: &Vm) {
        self.queue_track_element_task(vm, TrackElementTaskSource::DOMManipulation, self.this(), |vm, track| {
            track.set_readiness_state(vm, ReadinessState::FailedToLoad);
            dom_bindings::track_element_fire_load_or_error_event(on_main_thread(vm), track.track_element_cell(), false);
        });
    }

    // https://html.spec.whatwg.org/multipage/media.html#start-the-track-processing-model
    fn process_response(&self, vm: &Vm, src_generation: u64, body: Option<&[u8]>) {
        // NB: The response of an aborted fetch is one of the pending tasks that aborting discards.
        if self.aborted_src_generation.get() == Some(src_generation) {
            return;
        }
        self.loading.set(false);

        // If fetching fails for any reason (network error, the server returns an error code, CORS fails, etc.), or if
        // URL is the empty string, then queue an element task on the DOM manipulation task source given the media
        // element to first change the text track readiness state to failed to load and then fire an event named error
        // at the track element.
        let Some(body) = body else {
            self.track_failed_to_load(vm);
            return;
        };

        // If fetching does not fail, but the type of the resource is not a supported text track format, or the file
        // was not successfully processed (e.g., the format in question is an XML format and the file contained a
        // well-formedness error that XML requires be detected and reported to the application), then the task that is
        // queued on the networking task source in which the aforementioned problem is found must change the text track
        // readiness state to failed to load and fire an event named error at the track element.
        // FIXME: Support text track formats other than WebVTT, and parse the file incrementally as it is received.
        let Some(cues) = parse_webvtt_file(body) else {
            self.track_failed_to_load(vm);
            return;
        };

        // If fetching does not fail, and the file was successfully processed, then the final task that is queued by
        // the networking task source, after it has finished parsing the data, must change the text track readiness
        // state to loaded, and fire an event named load at the track element.
        let loaded = LoadedCues {
            track: self.this(),
            src_generation,
            cues: std::rc::Rc::new(cues),
        };
        self.queue_track_element_task(vm, TrackElementTaskSource::Networking, loaded, |vm, loaded| {
            let track = loaded.track;
            if track.aborted_src_generation.get() == Some(loaded.src_generation) {
                return;
            }
            if loaded.src_generation == track.src_generation.get() {
                for parsed_cue in loaded.cues.iter() {
                    let Ok(cue) =
                        VTTCue::create(vm, parsed_cue.start_time, parsed_cue.end_time, parsed_cue.text.clone())
                    else {
                        unreachable!("the parser makes cues whose end time is neither negative infinity nor NaN");
                    };
                    cue.parent().set_identifier(parsed_cue.identifier.clone());
                    track.add_cue_to_list(vm, AnyTextTrackCue::VTTCue(cue));
                }
            }

            track.set_readiness_state(vm, ReadinessState::Loaded);
            dom_bindings::track_element_fire_load_or_error_event(on_main_thread(vm), track.track_element_cell(), true);
        });
    }
}

/// The cues that the track processing model parsed from the resource at the track URL that it fetched while the src
/// attribute had changed `src_generation` times.
#[derive(Clone, Trace)]
struct LoadedCues {
    track: Ref<TextTrack>,
    #[gc(untraced = "a number holds no cells")]
    src_generation: u64,
    #[gc(untraced = "parsed cues hold no cells")]
    cues: std::rc::Rc<Vec<ParsedCue>>,
}

/// The events that a TextTrackList fires for a track that is added to or removed from it.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum TrackListEvent {
    AddTrack,
    RemoveTrack,
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_create(track_element: &LentCppCell<cpp_class::Element>) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(TextTrack::create(vm, Some(CppCell::from_lent(track_element))))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_text_track_event_target(track: &InterfaceCell) -> *mut c_void {
    track.implementation::<TextTrack>().event_target.as_ptr()
}

/// The steps of a track element whose attribute changed, to the value given, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_track_element_attribute_changed(
    track: &InterfaceCell,
    attribute: TrackElementAttribute,
    value: Option<LentUtf16String<'_>>,
) {
    let vm = track.vm();
    let value = value.map(|value| value.to_utf16_string());
    track
        .implementation::<TextTrack>()
        .attribute_changed(vm, attribute, value);
}

/// The steps of a track element that was inserted, whose parent is a media element with the list of text tracks given,
/// if any.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_track_element_inserted(
    track: &InterfaceCell,
    parent_text_tracks: Option<&InterfaceCell>,
) {
    let vm = track.vm();
    let parent_list = parent_text_tracks.map(|list| list.object::<TextTrackList>());
    track.implementation::<TextTrack>().inserted(vm, parent_list);
}

/// The steps of a track element whose parent changed, from a media element with the old list of text tracks given, if
/// any, to one with the new list of text tracks given, if any.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_track_element_parent_changed(
    track: &InterfaceCell,
    old_text_tracks: Option<&InterfaceCell>,
    new_text_tracks: Option<&InterfaceCell>,
) {
    let vm = track.vm();
    let old_list = old_text_tracks.map(|list| list.object::<TextTrackList>());
    let new_list = new_text_tracks.map(|list| list.object::<TextTrackList>());
    track
        .implementation::<TextTrack>()
        .parent_changed(vm, old_list, new_list);
}

/// The steps of a track element whose fetch of its track URL, which it started while the src attribute had changed
/// `src_generation` times, processed its response, whose body is given where the fetch did not fail.
///
/// # Safety
///
/// Where `succeeded` is true, `body` must point to `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_track_element_process_response(
    track: &InterfaceCell,
    src_generation: u64,
    succeeded: bool,
    body: *const u8,
    length: usize,
) {
    let vm = track.vm();
    // SAFETY: The caller passes `length` bytes where the fetch succeeded.
    let body = succeeded.then(|| unsafe { ak::slice_from_raw_parts(body, length) });
    track
        .implementation::<TextTrack>()
        .process_response(vm, src_generation, body);
}
