/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document highlights: its selection, its find-in-page matches, its spelling errors and its custom highlights,
//! https://drafts.csswg.org/css-highlight-api-1/.
//!
//! The DOCUMENT_HIGHLIGHT_* flags of the document's core say what of that is stale: the elements whose style a highlight
//! affects, which highlight_styles.rs finds, and the boxes it paints through, which highlight_states.rs finds. Whatever
//! moves a highlight sets the flags and asks for a frame, and the next style update and the next read of the paint state
//! find the elements and boxes again. The core allocates a DocumentHighlights for the rest once a document has
//! find-in-page matches or a highlight registry, which most never do.

use crate::bindings_hooks::bindings_hooks;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::dom::entry_node::EntryNode;
use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libgc_api::{ForeignCellRoot, Trace, Visitor};
use libsnapshot_rust::{SnapshotInParts, Writer};

use super::highlight_states::{paint_custom_highlights, paint_search_text, paint_selection, paint_spelling_errors};
use super::hooks;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::{
    DOCUMENT_HIGHLIGHT_CUSTOM_STATES_ARE_STALE, DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE,
    DOCUMENT_HIGHLIGHT_HAS_CUSTOM_HIGHLIGHTS, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES,
    DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STATES_ARE_STALE, DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE,
    DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE, DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE,
    DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STATES_ARE_STALE, DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE,
    DOCUMENT_STYLE_HAS_SPELLING_MARKERS,
};
use super::node_ref::NodeRef;
use super::queries::shadow_including_root;
use super::range::{
    AbstractRangeRef, RangeCell, RangeException, RangeMember, StartOrEnd, boundary_points_set, is_invalid_static_range,
    range_boundary_points, range_text, set_the_start_or_end,
};
use super::strings::{units_equal, units_slice};
use super::trace::{InterfaceObjectMember, InterfaceObjectRef};
use super::tree_version::{character_data_version, dom_tree_version};
use crate::dom::document::request_frame_for_pending_repaint;
use crate::layout::tree_update_marks::{FfiBoxMarks, render_state_mark_node_box};
use crate::painting::paint_changes::{
    clear_custom_highlights, clear_search_text, clear_spelling_errors, custom_highlight_row_generation,
    set_has_registered_custom_highlight_ranges, user_select_generation,
};
use crate::render_state::{BegunRead, DocumentHost};
use crate::selection::core::{BoundaryPoint, get_selection, selection_range_of};
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};

/// A custom highlight that a document registered, lent by its registry.
pub struct CustomHighlight<'a> {
    pub name: &'a Utf16String,
    pub ranges: &'a [AbstractRangeRef],
}

/// What a HighlightRegistry lends its custom highlights to.
pub type CustomHighlightCallback<'a> = &'a mut dyn FnMut(CustomHighlight<'_>);

/// What the Rust bindings do with a HighlightRegistry.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct HighlightRegistryOps {
    /// Whether a custom highlight registered in the registry has the range.
    pub contains_range: fn(registry: InterfaceObjectRef, range: NonNull<RangeCell>) -> bool,
    /// Calls back with each custom highlight registered in the registry, from the bottom of the stacking order to the
    /// top.
    pub for_each_highlight_in_stacking_order: fn(registry: InterfaceObjectRef, callback: CustomHighlightCallback<'_>),
}

fn registry_ops() -> &'static HighlightRegistryOps {
    &bindings_hooks().highlight_registries
}

/// A find-in-page match, and the text it matched, which the match stops being one of once its range no longer has it.
#[derive(Trace)]
struct Match {
    range: RangeMember,
    #[gc(untraced)]
    text: Utf16String,
}

impl Match {
    fn new(main_thread: &MainThread<'_>, range: &RangeCell) -> Self {
        let member = RangeMember::null();
        member.set(Some(NonNull::from(range)));
        Self {
            range: member,
            text: range_text(main_thread, range),
        }
    }

    fn range(&self) -> NonNull<RangeCell> {
        self.range.get().expect("a match has a range")
    }
}

#[derive(Default, Trace, SnapshotInParts)]
struct FindInPage {
    // https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
    #[snapshot(refused = "text that find in page found")]
    active_match: Option<Match>,
    #[snapshot(refused = "text that find in page found")]
    highlighted_matches: Vec<Match>,
}

/// The versions of a document's tree, of its character data and of its rows that the boxes of its custom highlights
/// were found at.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct CustomHighlightVersions {
    dom_tree: u64,
    character_data: u64,
    rows: u64,
}

/// What a document highlights beside its selection and its spelling errors.
#[derive(Default, SnapshotInParts)]
pub(crate) struct DocumentHighlights {
    /// The document's HighlightRegistry, which the Rust bindings make once script asks for it.
    /// https://drafts.csswg.org/css-highlight-api-1/#highlight-registry
    #[snapshot(refused = "the custom highlights of CSS.highlights")]
    registry: InterfaceObjectMember,
    #[snapshot(in_parts)]
    find_in_page: RefCell<FindInPage>,
    /// The versions of the document's tree and of its character data that the highlighted matches were last held against
    /// their texts at.
    #[snapshot(made_again = "a version")]
    highlighted_matches_versions: Cell<(u64, u64)>,
    /// Whether the page dims the document around its find-in-page matches.
    #[snapshot(refused = "text that find in page found")]
    is_dimmed_for_find_in_page: Cell<bool>,
    #[snapshot(made_again = "a version")]
    custom_highlight_states_versions: Cell<CustomHighlightVersions>,
    /// The generation of the `user-select` of the document's rows that the boxes of its selection were found at.
    #[snapshot(made_again = "a version")]
    selection_user_select_generation: Cell<u64>,
    /// The version of the character data of the document that the elements custom highlights affect were found at.
    #[snapshot(made_again = "a version")]
    pub(super) custom_highlight_observers_character_data_version: Cell<u64>,
}

/// The field of a document's core that owns its DocumentHighlights, allocated the first time it is needed.
#[repr(transparent)]
pub struct DocumentHighlightsField {
    highlights: Cell<*mut c_void>,
}

impl SnapshotInParts for DocumentHighlightsField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(highlights) = self.get() {
            highlights.refuse_what_files_lack(writer);
        }
    }
}

impl DocumentHighlightsField {
    pub(crate) const fn null() -> Self {
        Self {
            highlights: Cell::new(core::ptr::null_mut()),
        }
    }

    fn get(&self) -> Option<&DocumentHighlights> {
        // SAFETY: The field points at a state that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.highlights.get().cast::<DocumentHighlights>().as_ref() }
    }

    fn ensure(&self) -> &DocumentHighlights {
        if self.highlights.get().is_null() {
            self.highlights
                .set(Box::into_raw(Box::<DocumentHighlights>::default()).cast());
        }
        self.get().expect("the highlights were allocated")
    }

    /// Frees the highlights, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the highlights after this.
    pub(crate) unsafe fn release(&self) {
        let highlights = self.highlights.replace(core::ptr::null_mut());
        if !highlights.is_null() {
            // SAFETY: The highlights were allocated as a Box, and nothing reads them anymore.
            drop(unsafe { Box::from_raw(highlights.cast::<DocumentHighlights>()) });
        }
    }
}

// SAFETY: Visits the registry and the ranges in place, in the allocation the document owns, which only the functions of
//         this module grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for DocumentHighlightsField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(highlights) = self.get() else {
            return;
        };
        // SAFETY: Tracing runs while the main thread, which alone writes the matches, is stopped, and the main thread
        //         never allocates a cell while it borrows them.
        let find_in_page = unsafe { highlights.find_in_page.try_borrow_unguarded() }
            .expect("the matches are not borrowed during a collection");
        // SAFETY: See above.
        unsafe {
            visitor.visit_owned_slots(&highlights.registry);
            visitor.visit_owned_slots(find_in_page);
        }
    }
}

pub(super) fn highlights_of(document: &NodeRef) -> Option<&DocumentHighlights> {
    document.document_core().highlights().get()
}

pub(super) fn has_flag(document: NodeRef, flag: u16) -> bool {
    document.document_core().highlight_flags().get() & flag != 0
}

pub(super) fn set_flag(document: NodeRef, flag: u16, value: bool) {
    let flags = document.document_core().highlight_flags();
    flags.set(if value { flags.get() | flag } else { flags.get() & !flag });
}

/// Clears `flag`, and answers whether it was set.
fn take_flag(document: NodeRef, flag: u16) -> bool {
    let was_set = has_flag(document, flag);
    set_flag(document, flag, false);
    was_set
}

/// Marks the elements and boxes `stale_flags` name as stale, which the next style update and the next read of the paint
/// state find again: a highlight may change beside a frame in flight, which holds the boxes.
fn invalidate(_: &mut MainThread<'_>, document: NodeRef, stale_flags: u16) {
    set_flag(document, stale_flags, true);
    request_frame_for_pending_repaint(document);
}

/// Notes that the selection of `document` changed.
pub(crate) fn selection_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    invalidate(main_thread, document, DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE);
}

/// Notes that nodes of `document` became inert or stopped being so, which the selection excludes.
pub(crate) fn inertness_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if selection_range_of(document).is_some() {
        invalidate(main_thread, document, DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE);
    }
}

/// Notes that a slot of `document` shows other nodes, or in another order, which changes what the selection covers.
pub(crate) fn slot_assignment_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if selection_range_of(document).is_some() {
        invalidate(
            main_thread,
            document,
            DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE | DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE,
        );
    }
}

/// Whether the `user-select` of a row of `document` changed since the last call, where the document has a selection.
fn take_user_select_change(host: &DocumentHost, document: NodeRef, read: &BegunRead) -> bool {
    if selection_range_of(document).is_none() {
        return false;
    }
    let generation = user_select_generation(host, read);
    let highlights = document.document_core().highlights().ensure();
    highlights.selection_user_select_generation.replace(generation) != generation
}

/// Notes that the spelling markers of the text of `document` changed.
pub(crate) fn spelling_markers_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    invalidate(
        main_thread,
        document,
        DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE | DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STATES_ARE_STALE,
    );
}

// The custom highlights.

/// The HighlightRegistry of the document `document`, or none where script did not ask for it yet.
pub fn highlight_registry(cx: impl OnMainThread, document: &NodeCell) -> Option<InterfaceObjectRef> {
    let (_, document) = super::bindings::main_thread_and_node(cx, document);
    highlights_of(&document)?.registry.get()
}

/// Makes `registry`, a HighlightRegistry, that of the document `document`, which keeps it alive.
pub fn set_highlight_registry(cx: impl OnMainThread, document: &NodeCell, registry: InterfaceObjectRef) {
    let (_, document) = super::bindings::main_thread_and_node(cx, document);
    let highlights = document.document_core().highlights().ensure();
    highlights.registry.set(registry);
}

/// Handles a change to the custom highlights registered for `document`, which now are some where `has_highlights`
/// holds, and have a range where `has_ranges` does.
pub fn registered_custom_highlights_changed(
    cx: impl OnMainThread,
    document: &NodeCell,
    has_highlights: bool,
    has_ranges: bool,
) {
    let (mut main_thread, document) = super::bindings::main_thread_and_node(cx, document);
    set_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_HIGHLIGHTS, has_highlights);
    if has_ranges != has_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES) {
        set_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES, has_ranges);
        if let Some(host) = document.document_core().style_engine_host() {
            set_has_registered_custom_highlight_ranges(host, has_ranges);
        }
    }
    invalidate_custom_highlights(&mut main_thread, document);
}

fn invalidate_custom_highlights(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // https://drafts.csswg.org/css-highlight-api-1/#repaint
    // The addition or removal of a custom highlight in the highlight registry, or of a range in a registered custom
    // highlight, must cause the user agent to reevaluate the rendering, and to repaint if appropriate. The user agent
    // must also repaint highlights as needed in response to changes by the author to the priority, or to the boundary
    // points of Ranges of a registered custom highlight.
    // This repaint is asynchronous, and the APIs mentioned above must not block while waiting for the repaint to
    // happen.
    invalidate(
        main_thread,
        document,
        DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE | DOCUMENT_HIGHLIGHT_CUSTOM_STATES_ARE_STALE,
    );
}

/// Invalidates the custom highlights of `document` if `range`, whose boundary points changed, is a range of one.
#[inline]
pub(super) fn highlighted_range_changed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    range: NonNull<RangeCell>,
) {
    if !has_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES) {
        return;
    }
    let Some(registry) = highlights_of(&document).and_then(|highlights| highlights.registry.get()) else {
        return;
    };
    if (registry_ops().contains_range)(registry, range) {
        invalidate_custom_highlights(main_thread, document);
    }
}

/// Calls `callback` with each custom highlight registered for `document`, from the bottom of the stacking order to the
/// top. The callback must not change the highlights or their ranges.
pub(super) fn for_each_custom_highlight(document: NodeRef, mut callback: impl FnMut(CustomHighlight<'_>)) {
    let Some(registry) = highlights_of(&document).and_then(|highlights| highlights.registry.get()) else {
        return;
    };
    (registry_ops().for_each_highlight_in_stacking_order)(registry, &mut callback);
}

/// Whether `range`, a range of a custom highlight registered for `document`, is painted at all.
pub(super) fn range_is_paintable(main_thread: &MainThread<'_>, document: NodeRef, range: &RangeCell) -> bool {
    let ((start, start_offset), (end, end_offset)) = range_boundary_points(main_thread, range);
    // https://drafts.csswg.org/css-highlight-api-1/#range-invalidation
    // When computing how to render a document, if start node or end node of any range in the highlight registry
    // associated with that document’s window refer to a Node whose shadow-including root is not that document, the user
    // agent must ignore that range. If any StaticRange in the highlight registry associated with that document’s window
    // is not valid, the user agent must ignore that range.
    if shadow_including_root(start.into()) != document || shadow_including_root(end.into()) != document {
        return false;
    }
    if is_invalid_static_range(main_thread, range) {
        return false;
    }

    // https://drafts.csswg.org/css-highlight-api-1/#painting
    // Collapsed ranges are not rendered.
    start != end || start_offset != end_offset
}

// The find-in-page matches.

/// The ranges of the find-in-page matches of a document, rooted so that calls into C++ may collect garbage.
fn root(range: NonNull<RangeCell>) -> ForeignCellRoot {
    // SAFETY: The range is a live cell.
    unsafe { ForeignCellRoot::new(range.cast()) }
}

/// The range of the active find-in-page match of `document`, if it has one.
/// https://html.spec.whatwg.org/multipage/interaction.html#fip-active-match
pub(super) fn find_in_page_active_match(document: NodeRef) -> Option<NonNull<RangeCell>> {
    let find_in_page = highlights_of(&document)?.find_in_page.borrow();
    find_in_page.active_match.as_ref().map(Match::range)
}

/// Calls `callback` with the range of each highlighted find-in-page match of `document`.
pub(super) fn for_each_find_in_page_highlighted_match(document: NodeRef, mut callback: impl FnMut(&RangeCell)) {
    let Some(highlights) = highlights_of(&document) else {
        return;
    };
    for highlighted_match in &highlights.find_in_page.borrow().highlighted_matches {
        // SAFETY: The document keeps the range alive.
        callback(unsafe { highlighted_match.range().as_ref() });
    }
}

pub(super) fn has_find_in_page_highlighted_matches(document: NodeRef) -> bool {
    highlights_of(&document).is_some_and(|highlights| !highlights.find_in_page.borrow().highlighted_matches.is_empty())
}

fn invalidate_search_text(main_thread: &mut MainThread<'_>, document: NodeRef) {
    invalidate(
        main_thread,
        document,
        DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE | DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STATES_ARE_STALE,
    );
}

pub(super) fn set_find_in_page_active_match(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    range: Option<&RangeCell>,
) {
    if find_in_page_active_match(document) == range.map(NonNull::from) {
        return;
    }
    let active_match = range.map(|range| Match::new(main_thread, range));
    let highlights = document.document_core().highlights().ensure();
    highlights.find_in_page.borrow_mut().active_match = active_match;
    invalidate_search_text(main_thread, document);
}

pub(super) fn set_find_in_page_highlighted_matches<'a>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    ranges: impl ExactSizeIterator<Item = &'a RangeCell>,
) {
    if ranges.len() == 0 && !has_find_in_page_highlighted_matches(document) {
        return;
    }
    let matches = ranges.map(|range| Match::new(main_thread, range)).collect();
    let highlights = document.document_core().highlights().ensure();
    highlights.find_in_page.borrow_mut().highlighted_matches = matches;
    invalidate_search_text(main_thread, document);
}

/// Makes `range` cover `text`, the text it matched, again if text before it in the same node was typed into it. Answers
/// whether it covers the text.
fn realign_to_matched_text(main_thread: &mut MayRunScript<'_>, range: NonNull<RangeCell>, text: &Utf16String) -> bool {
    // SAFETY: The caller keeps the range alive.
    let cell = unsafe { range.as_ref() };
    {
        let (start, end) = range_boundary_points(main_thread, cell);
        if start == end {
            return false;
        }
        let current_text = range_text(main_thread, cell);
        let (current_units, units) = (current_text.as_units(), text.as_units());
        if units_equal(current_units, units) {
            return true;
        }
        let (start_node, start_offset) = start;
        if !NodeRef::from(start_node).class_id().is_a(NodeClassId::Text) || current_units.len() < units.len() {
            return false;
        }
        let excess = current_units.len() - units.len();
        if !units_equal(units_slice(current_units, excess, current_units.len()), units) {
            return false;
        }
        let new_start_offset = start_offset as usize + excess;
        if new_start_offset > start_node.length() {
            return false;
        }
        let exception = set_the_start_or_end(
            main_thread,
            cell.core(),
            start_node,
            super::range::offset(new_start_offset),
            StartOrEnd::Start,
        );
        assert!(exception == RangeException::None, "the offset is in the text node");
    }
    boundary_points_set(main_thread, range);
    true
}

/// Collapses the active find-in-page match of `document` to its start if it no longer covers the text it matched.
fn collapse_active_match_if_its_text_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let Some((range, text)) = highlights_of(&document).and_then(|highlights| {
        let find_in_page = highlights.find_in_page.borrow();
        let active_match = find_in_page.active_match.as_ref()?;
        Some((active_match.range(), active_match.text.clone()))
    }) else {
        return;
    };
    let _root = root(range);
    // SAFETY: The range is rooted.
    let cell = unsafe { range.as_ref() };
    let start = {
        let (start, end) = range_boundary_points(main_thread, cell);
        if start == end {
            return;
        }
        (NodeRef::from(start.0), start.1)
    };
    if realign_to_matched_text(main_thread, range, &text) {
        return;
    }
    let collapsed = hooks::create_range(main_thread, start.0, start.1, start.0, start.1);
    let _collapsed_root = root(collapsed);
    // SAFETY: The range is rooted.
    set_find_in_page_active_match(main_thread, document, Some(unsafe { collapsed.as_ref() }));
}

/// Drops the highlighted find-in-page matches of `document` that no longer cover the text they matched. Answers whether
/// that left the document, which had some, without any.
fn remove_highlighted_matches_whose_text_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> bool {
    let Some(highlights) = highlights_of(&document) else {
        return false;
    };
    if highlights.find_in_page.borrow().highlighted_matches.is_empty() {
        return false;
    }
    let versions = (dom_tree_version(document), character_data_version(document));
    if highlights.highlighted_matches_versions.replace(versions) == versions {
        return false;
    }

    let matches: Vec<(ForeignCellRoot, Utf16String)> = highlights
        .find_in_page
        .borrow()
        .highlighted_matches
        .iter()
        .map(|highlighted_match| (root(highlighted_match.range()), highlighted_match.text.clone()))
        .collect();
    let still_match: Vec<bool> = matches
        .iter()
        .map(|(range, text)| realign_to_matched_text(main_thread, range.cell().cast(), text))
        .collect();
    if still_match.iter().all(|&still_matches| still_matches) {
        return false;
    }
    let is_empty = {
        let highlighted_matches = &mut highlights.find_in_page.borrow_mut().highlighted_matches;
        let mut still_match = still_match.into_iter();
        highlighted_matches.retain(|_| still_match.next().unwrap_or(true));
        highlighted_matches.is_empty()
    };
    invalidate_search_text(main_thread, document);
    is_empty
}

// The boxes the highlights paint through.

fn update_search_text_states(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    read: &BegunRead,
) {
    let active_match = find_in_page_active_match(document);
    if active_match.is_none() && !has_find_in_page_highlighted_matches(document) {
        clear_search_text(host);
        return;
    }
    let is_dimmed = highlights_of(&document).is_some_and(|highlights| highlights.is_dimmed_for_find_in_page.get());
    paint_search_text(main_thread, host, document, read, active_match, is_dimmed);
}

fn update_spelling_error_states(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    read: &BegunRead,
) {
    if document
        .document_core()
        .has_style_flag(DOCUMENT_STYLE_HAS_SPELLING_MARKERS)
    {
        paint_spelling_errors(main_thread, host, document, read);
    } else {
        clear_spelling_errors(host);
    }
}

/// The start and end of what the user selected in `document`, if anything.
fn composed_selection_points_of(
    main_thread: &MainThread<'_>,
    document: NodeRef,
) -> Option<(BoundaryPoint, BoundaryPoint)> {
    get_selection(document)?.composed_points(main_thread)
}

fn custom_highlight_versions(host: &DocumentHost, document: NodeRef, read: &BegunRead) -> CustomHighlightVersions {
    CustomHighlightVersions {
        dom_tree: dom_tree_version(document),
        character_data: character_data_version(document),
        rows: custom_highlight_row_generation(host, read),
    }
}

fn update_custom_highlight_states(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    read: &BegunRead,
) {
    set_has_registered_custom_highlight_ranges(host, has_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES));
    if let Some(highlights) = highlights_of(&document) {
        highlights
            .custom_highlight_states_versions
            .set(custom_highlight_versions(host, document, read));
    }
    if has_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_HIGHLIGHTS) {
        paint_custom_highlights(main_thread, host, document, read);
    } else {
        clear_custom_highlights(host);
    }
}

/// Finds the boxes that the highlights of `document` that moved since the last call paint through, where the document
/// has its viewport's box, and has the document paint again if there are any.
///
/// # Safety
///
/// The document must be live, `read` a read of its render state, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_update_highlight_states_if_needed(document: EntryNode<'_>, read: &BegunRead) {
    let (mut main_thread, document) = document.enter();
    update_highlight_states_if_needed(&mut main_thread, document, read);
}

pub(crate) fn update_highlight_states_if_needed(main_thread: &mut MainThread<'_>, document: NodeRef, read: &BegunRead) {
    if !document.core().cpp_flags().is_rendered() {
        // NB: A document without its viewport's box paints nothing, and gets its highlights as it commits a layout.
        //     Only its custom highlights wait for it.
        set_flag(
            document,
            DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE
                | DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STATES_ARE_STALE
                | DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STATES_ARE_STALE,
            false,
        );
        return;
    }
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };

    let mut repaints = false;
    let user_select_changed = take_user_select_change(host, document, read);
    if take_flag(document, DOCUMENT_HIGHLIGHT_SELECTION_STATES_ARE_STALE) || user_select_changed {
        let points = composed_selection_points_of(main_thread, document);
        paint_selection(main_thread, host, document, read, points);
        repaints = true;
    }
    if take_flag(document, DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STATES_ARE_STALE) {
        update_search_text_states(main_thread, host, document, read);
        repaints = true;
    }
    if take_flag(document, DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STATES_ARE_STALE) {
        update_spelling_error_states(main_thread, host, document, read);
        repaints = true;
    }
    let custom_highlights_moved = has_flag(document, DOCUMENT_HIGHLIGHT_HAS_CUSTOM_RANGES)
        && highlights_of(&document).is_some_and(|highlights| {
            highlights.custom_highlight_states_versions.get() != custom_highlight_versions(host, document, read)
        });
    if take_flag(document, DOCUMENT_HIGHLIGHT_CUSTOM_STATES_ARE_STALE) || custom_highlights_moved {
        update_custom_highlight_states(main_thread, host, document, read);
        repaints = true;
    }
    if repaints {
        // The viewport's box paints again too, not just the display list.
        let marks = FfiBoxMarks {
            repaint: true,
            ..FfiBoxMarks::default()
        };
        render_state_mark_node_box(host, 0, marks);
        request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
    }
}

/// Finds the boxes that the selection, the find-in-page matches and the spelling errors of `document` paint through
/// again, as it committed a layout.
pub(crate) fn update_highlights_after_layout_commit(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
) {
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    // A tree update can replace layout nodes referenced by selection state.
    if let Some(points) = composed_selection_points_of(main_thread, document) {
        paint_selection(main_thread, host, document, read, Some(points));
    }
    collapse_active_match_if_its_text_changed(main_thread, document);
    let dropped_all_matches = remove_highlighted_matches_whose_text_changed(main_thread, document);
    update_search_text_states(main_thread, host, document, read);
    update_spelling_error_states(main_thread, host, document, read);
    if dropped_all_matches {
        crate::page::did_drop_highlighted_find_in_page_matches(document);
    }
}

/// The range of the active find-in-page match of `document`, for the page. A match whose text changed is collapsed first.
pub(super) fn current_find_in_page_active_match(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
) -> Option<NonNull<RangeCell>> {
    collapse_active_match_if_its_text_changed(main_thread, document);
    find_in_page_active_match(document)
}

/// Notes whether the page dims `document` around its find-in-page matches, which paint over the dim.
pub(super) fn set_is_dimmed_for_find_in_page(main_thread: &mut MainThread<'_>, document: NodeRef, is_dimmed: bool) {
    let highlights = document.document_core().highlights().ensure();
    highlights.is_dimmed_for_find_in_page.set(is_dimmed);
    invalidate(main_thread, document, DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STATES_ARE_STALE);
}
