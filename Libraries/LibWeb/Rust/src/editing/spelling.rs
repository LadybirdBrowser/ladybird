/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The spelling markers of a document's text nodes, and the spellchecker that decides what text of the document gets
//! checked and when, asks the UI process to check it, and applies the answers to the markers.
//! https://html.spec.whatwg.org/multipage/interaction.html#spelling-and-grammar-checking
//!
//! Script never reaches the markers:
//! "UAs that implement ::spelling-error and ::grammar-error must prevent pages from being able to read the styling of
//! such highlighted segments."
//! https://drafts.csswg.org/css-pseudo-4/#highlight-security
//!
//! The markers hold their text nodes weakly, as C++ did, so that a text node that leaves the document with its markers
//! dies as soon as nothing else keeps it alive. The spellchecker holds the nodes of its requests, of the word the user
//! is typing and of the paragraphs it still has to check as traced members. Nothing borrows the state across a call
//! into C++.

use core::cell::RefCell;
use std::collections::VecDeque;

use ak::{Utf16String, Utf16StringUnits};
use libgc_api::{Trace, Visitor};

use crate::dom::editability;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_SEARCH, INPUT_TYPE_STATE_TEXT, INPUT_TYPE_STATE_URL,
};
use crate::dom::hooks::{self, TextSegmenterGranularity};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DOCUMENT_STYLE_HAS_SPELLING_MARKERS, NodeType};
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::{units_equal, units_slice};
use crate::editing::algorithms::paragraph_bounds_containing;
use crate::editing::document_editing::{
    CaretTextPosition, EDITING_SERVICE_INPUT_METHOD_COMPOSING, EDITING_SERVICE_SPELL_CHECKING,
    EDITING_SERVICE_TRANSIENT_ACTIVATION, EDITING_TASK_SPELL_EXEMPT_WORD_CHECK, EDITING_TASK_SPELL_TYPING_CHECK,
    WeakNode, caret_text_position, editing_of, ensure_editing,
};
use crate::editing::exec_command::is_mutable;
use crate::editing::history::HeldNode;
use crate::fast_hash::FastMap;
use crate::html::focus::focused_area;
use crate::html::html_element;
use crate::html::input_state;
use crate::html::text_control;
use crate::selection::caret_navigation::CachedSegmenter;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

const TYPING_WINDOW_SIZE: usize = 1024;
const EXISTING_TEXT_CHUNK_SIZE: usize = 16384;

/// A run of a text node's data the spellchecker flagged, in UTF-16 code units.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpellingMarker {
    pub start: usize,
    pub end: usize,
}

/// A misspelled run of a checked text, in UTF-16 code units, as the UI process answers it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpellingError {
    pub offset: u32,
    pub length: u32,
}

struct NodeMarkers {
    text: WeakNode,
    /// Sorted by start; markers never overlap.
    markers: Vec<SpellingMarker>,
}

/// The markers of a document's text nodes, by the address of each node, which never moves while it lives. An entry
/// whose node died stays until a prune drops it, and never matches another node at the same address.
#[derive(Default)]
struct Markers {
    entries: FastMap<usize, NodeMarkers>,
    /// How many entries the map held after it was last pruned. A change prunes it again only once it holds twice as
    /// many, as a weak hash map does, so pruning costs amortized constant time per change.
    entry_count_after_prune: usize,
}

fn key_of(text: NodeRef) -> usize {
    core::ptr::from_ref(text.cell()) as usize
}

impl Markers {
    fn entry(&self, text: NodeRef) -> Option<&NodeMarkers> {
        self.entries
            .get(&key_of(text))
            .filter(|entry| entry.text.get() == Some(text))
    }

    fn entry_mut(&mut self, text: NodeRef) -> Option<&mut NodeMarkers> {
        self.entries
            .get_mut(&key_of(text))
            .filter(|entry| entry.text.get() == Some(text))
    }

    /// Notes whether `text` holds markers, and drops its entry where it holds none. Drops the entries of dead nodes
    /// once the map has doubled since it was last pruned.
    fn did_change(&mut self, document: NodeRef, text: NodeRef) {
        let has_markers = self.entry(text).is_some_and(|entry| !entry.markers.is_empty());
        if !has_markers {
            self.entries.remove(&key_of(text));
        }
        if self.entries.len() >= 2 * self.entry_count_after_prune.max(8) {
            self.prune_dead_entries();
        }
        text.set_has_spelling_markers(has_markers);
        self.update_document_flag(document);
    }

    /// Drops the entries of nodes that died.
    fn prune_dead_entries(&mut self) {
        self.entries.retain(|_, entry| entry.text.get().is_some());
        self.entry_count_after_prune = self.entries.len();
    }

    /// Notes on `document` whether any of its text nodes may hold markers.
    fn update_document_flag(&self, document: NodeRef) {
        document
            .document_core()
            .set_rust_style_flag(DOCUMENT_STYLE_HAS_SPELLING_MARKERS, !self.entries.is_empty());
    }

    fn add(&mut self, document: NodeRef, text: NodeRef, start: usize, end: usize) {
        let key = key_of(text);
        if self.entry(text).is_none() {
            self.entries.insert(
                key,
                NodeMarkers {
                    text: WeakNode::new(text),
                    markers: Vec::new(),
                },
            );
        }
        let markers = &mut self.entries.get_mut(&key).expect("the entry was made").markers;
        let index = markers
            .iter()
            .position(|marker| marker.start >= start)
            .unwrap_or(markers.len());
        markers.insert(index, SpellingMarker { start, end });
        self.did_change(document, text);
    }

    fn remove_overlapping(&mut self, document: NodeRef, text: NodeRef, start: usize, end: usize) -> bool {
        let Some(entry) = self.entry_mut(text) else {
            return false;
        };
        let length = entry.markers.len();
        entry
            .markers
            .retain(|marker| !(marker.start < end && start < marker.end));
        if entry.markers.len() == length {
            return false;
        }
        self.did_change(document, text);
        true
    }

    fn remove_all(&mut self, document: NodeRef, text: NodeRef) -> bool {
        if self.entry(text).is_none() {
            return false;
        }
        self.entries.remove(&key_of(text));
        self.did_change(document, text);
        true
    }
}

/// The word-like segment of a text node's data, as the spellchecker tracks the word the user is typing.
struct WordRange {
    text: HeldNode,
    start: usize,
    end: usize,
}

/// A word-like segment found on the stack.
#[derive(Clone, Copy)]
struct FoundWord {
    text: NodeRef,
    start: usize,
    end: usize,
}

/// A run of a text node's data that belongs to a paragraph, on the stack while a request is built.
#[derive(Clone, Copy)]
struct ParagraphPiece {
    text: NodeRef,
    node_start: usize,
    node_end: usize,
    checked: bool,
}

struct RequestPiece {
    text: HeldNode,
    /// The node's data from node_start to node_end, as it was when the text was sent.
    snapshot: Utf16String,
    node_start: usize,
    node_end: usize,
    /// Where the piece starts in the text sent.
    offset: usize,
    checked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    ExistingText,
    Typing,
    Other,
}

struct Request {
    kind: RequestKind,
    text: Utf16String,
    pieces: Vec<RequestPiece>,
    /// Where the window ended in the paragraph's text.
    window_end: usize,
}

/// The editable whose existing text is being checked, one chunk at a time. Each chunk is built from the text as it is
/// when the chunk goes out, so edits made while the pass runs don't make later chunks stale.
struct ExistingTextPass {
    /// The first text node of each paragraph still to check, the current one first. A paragraph leaves the queue once
    /// the pass is done with it, so the pass keeps no finished paragraph alive.
    paragraphs: VecDeque<HeldNode>,
    /// Where the next chunk starts in the current paragraph's text.
    next_offset: usize,
}

#[derive(Default)]
struct Controller {
    existing_text_pass: Option<ExistingTextPass>,
    existing_text_chunk_in_flight: bool,
    /// The requests whose answers are still to come, by id.
    requests: FastMap<u64, Request>,
    next_request_id: u64,
    /// The word the user is still typing, which no answer flags until the caret leaves it.
    exempt_word: Option<WordRange>,
    typing_check_scheduled: bool,
    typing_check_in_flight: bool,
    /// A typing check wanted while another was in flight, which goes out once that one's answer is in.
    typing_check_wanted: bool,
    exempt_word_check_scheduled: bool,
}

// SAFETY: Visits the nodes of the requests, of the word the user is typing and of the paragraphs still to check, in
//         memory the document owns.
unsafe impl Trace for Controller {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(pass) = &self.existing_text_pass {
            for paragraph in &pass.paragraphs {
                paragraph.trace(visitor);
            }
        }
        for request in self.requests.values() {
            for piece in &request.pieces {
                piece.text.trace(visitor);
            }
        }
        if let Some(word) = &self.exempt_word {
            word.text.trace(visitor);
        }
    }
}

/// The spelling markers and the spellchecker of a document, which only the functions below borrow, and never across a
/// call into C++.
pub(crate) struct Spelling {
    markers: RefCell<Markers>,
    controller: RefCell<Controller>,
}

impl Spelling {
    pub(crate) fn new() -> Self {
        Self {
            markers: RefCell::new(Markers::default()),
            controller: RefCell::new(Controller::default()),
        }
    }

    /// Visits the nodes of the spellchecker in place, in the allocation the document owns.
    ///
    /// # Safety
    ///
    /// As for [`Visitor::visit_owned_slots`].
    pub(crate) unsafe fn trace_owned_slots<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Tracing runs while the main thread, which alone writes the state, is stopped, and the main thread
        //         never allocates a cell while it borrows the state.
        let controller = unsafe { self.controller.try_borrow_unguarded() }
            .expect("the spellchecker is not borrowed during a collection");
        // SAFETY: Guaranteed by the caller.
        unsafe { visitor.visit_owned_slots(controller) };
    }

    /// Whether the spellchecker tracks the word the user is typing, which a selection change may end.
    pub(crate) fn follows_caret(&self) -> bool {
        self.controller.borrow().exempt_word.is_some()
    }
}

pub(crate) fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

fn is_character_data(node: NodeRef) -> bool {
    matches!(
        node.node_type(),
        NodeType::TEXT_NODE
            | NodeType::CDATA_SECTION_NODE
            | NodeType::PROCESSING_INSTRUCTION_NODE
            | NodeType::COMMENT_NODE
    )
}

fn is_html_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
}

fn is_input(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLInputElement
}

// https://html.spec.whatwg.org/multipage/interaction.html#spelling-and-grammar-checking
fn is_checkable_text_control(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // User agents should only consider the following pieces of text as checkable for the purposes of this feature:
    // - The value of input elements whose type attributes are in the Text, Search, URL, or Email states and that are
    //   mutable (i.e. that do not have the readonly attribute specified and that are not disabled).
    if is_input(element) {
        if !matches!(
            input_state::type_state(element),
            INPUT_TYPE_STATE_TEXT | INPUT_TYPE_STATE_SEARCH | INPUT_TYPE_STATE_URL | INPUT_TYPE_STATE_EMAIL
        ) {
            return false;
        }
        return is_mutable(main_thread, element) && html_element::spellcheck(main_thread, element);
    }
    // - The value of textarea elements that do not have a readonly attribute and that are not disabled.
    if element.class_id() == NodeClassId::HTMLTextAreaElement {
        return is_mutable(main_thread, element) && html_element::spellcheck(main_thread, element);
    }
    false
}

/// The editable a node's text belongs to for spellchecking: a checkable text control, for text in its user-agent shadow
/// tree, or else the node's editing host.
fn checkable_editable_for(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    let mut current = node;
    loop {
        let root = current.root();
        if !root.is_user_agent_internal_shadow_root() {
            break;
        }
        current = root.host().expect("a shadow root has a host");
    }
    if is_html_element(current) && text_control::is_text_control(&current) {
        return is_checkable_text_control(main_thread, current).then_some(current);
    }
    editability::editing_host(main_thread, current)
}

fn text_is_checkable(main_thread: &mut MainThread<'_>, text: NodeRef) -> bool {
    let Some(editable) = checkable_editable_for(main_thread, text) else {
        return false;
    };
    // For the values of input and textarea elements, it is the element itself.
    if text_control::is_text_control(&editable) {
        return true;
    }
    // - Text in Text nodes that are children of editing hosts or editable elements.
    // For text that is part of a Text node, the element with which the text is associated is the element that is the
    // immediate parent of the first character of the word, sentence, or other piece of text.
    let Some(parent) = text.parent().filter(|parent| is_html_element(*parent)) else {
        return false;
    };
    editability::is_editable_or_editing_host(main_thread, parent) && html_element::spellcheck(main_thread, parent)
}

// INTEROP: The value of an input is checked only while the input has focus, and its markers come off when focus leaves
//          it. A one-line field mostly holds names, addresses and such, so its errors only show while the user types.
fn is_checked_now(main_thread: &mut MainThread<'_>, text: NodeRef) -> bool {
    if !text_is_checkable(main_thread, text) {
        return false;
    }
    let editable = checkable_editable_for(main_thread, text).expect("checkable text has an editable");
    if !is_input(editable) {
        return true;
    }
    let Some(focused_area) = focused_area(main_thread, text.document()) else {
        return false;
    };
    checkable_editable_for(main_thread, focused_area) == Some(editable)
}

// A check only ever runs on the user's behalf. A check a page could start at will would let it test any words it likes
// against the user's dictionary.
fn has_user_activation(services: u8) -> bool {
    services & EDITING_SERVICE_TRANSIENT_ACTIVATION != 0
}

fn spell_checking_available(services: u8) -> bool {
    services & EDITING_SERVICE_SPELL_CHECKING != 0
}

fn is_separator(code_unit: u16) -> bool {
    matches!(code_unit, 0x20 | 0x09 | 0x0a | 0x0d | 0xa0)
}

fn data_length(main_thread: &MainThread<'_>, text: NodeRef) -> usize {
    text.read(main_thread).length()
}

/// The word-like segment containing offset, or ending or starting at it.
fn word_touching(main_thread: &mut MainThread<'_>, text: NodeRef, offset: usize) -> Option<FoundWord> {
    let segmenter = hooks::cached_text_segmenter(main_thread, text, TextSegmenterGranularity::Word);
    // SAFETY: The segmenter is the one the text node keeps, which is live.
    let segmenter = unsafe { CachedSegmenter::new(segmenter, main_thread) };
    for start in [
        segmenter.previous_boundary(offset, true),
        segmenter.previous_boundary(offset, false),
    ] {
        let Some(start) = start else {
            continue;
        };
        let Some(end) = segmenter.next_boundary(start, false) else {
            continue;
        };
        if end < offset {
            continue;
        }
        if segmenter.is_current_boundary_word_like() {
            return Some(FoundWord { text, start, end });
        }
    }
    None
}

/// The first node in tree order that comes after node and all of its descendants.
fn next_after_subtree(node: NodeRef) -> Option<NodeRef> {
    let mut current = Some(node);
    while let Some(node) = current {
        if let Some(sibling) = node.next_sibling() {
            return Some(sibling);
        }
        current = node.parent();
    }
    None
}

/// The first node in tree order at or after a boundary point.
fn node_at_boundary(container: NodeRef, offset: usize) -> Option<NodeRef> {
    if is_character_data(container) {
        return Some(container);
    }
    if let Some(child) = crate::editing::algorithms::child_at_index(container, offset) {
        return Some(child);
    }
    next_after_subtree(container)
}

fn next_in_pre_order(node: NodeRef) -> Option<NodeRef> {
    node.first_child().or_else(|| next_after_subtree(node))
}

/// Text the document still holds. A node that left it, for another document or for none, gets no checks or answers here.
fn owns(document: NodeRef, text: NodeRef) -> bool {
    text.is_connected() && text.document() == document
}

fn paragraph_containing(main_thread: &mut MainThread<'_>, text: NodeRef, offset: usize) -> Vec<ParagraphPiece> {
    let mut paragraph = Vec::new();
    let Some(editable) = checkable_editable_for(main_thread, text) else {
        return paragraph;
    };

    // A text control's value is one text node.
    if text_control::is_text_control(&editable) {
        paragraph.push(ParagraphPiece {
            text,
            node_start: 0,
            node_end: data_length(main_thread, text),
            checked: true,
        });
        return paragraph;
    }

    // Visit only the nodes between the paragraph's boundary points.
    let offset = u32::try_from(offset).expect("an offset fits in an unsigned long");
    let ((start_node, start_offset), (end_node, end_offset)) = paragraph_bounds_containing(main_thread, text, offset);
    let (start_offset, end_offset) = (start_offset as usize, end_offset as usize);
    let stop = if is_character_data(end_node) {
        next_after_subtree(end_node)
    } else {
        node_at_boundary(end_node, end_offset)
    };
    let mut node = node_at_boundary(start_node, start_offset);
    while let Some(current) = node
        && Some(current) != stop
    {
        node = next_in_pre_order(current);
        if !is_text(current)
            || !editable
                .read(main_thread)
                .is_inclusive_ancestor_of(current.read(main_thread))
        {
            continue;
        }
        let node_start = if current == start_node { start_offset } else { 0 };
        let node_end = if current == end_node {
            end_offset
        } else {
            data_length(main_thread, current)
        };
        if node_start < node_end {
            let checked = text_is_checkable(main_thread, current);
            paragraph.push(ParagraphPiece {
                text: current,
                node_start,
                node_end,
                checked,
            });
        }
    }
    paragraph
}

/// The first text node of each of an editable's paragraphs, in order, pushed to `paragraphs`.
fn paragraphs_of(main_thread: &mut MainThread<'_>, editable: NodeRef, paragraphs: &mut RootedNodes<'_>) {
    if text_control::is_text_control(&editable) {
        if let Some(text) = text_control::text_node(&editable) {
            paragraphs.push(text);
        }
        return;
    }
    let mut covered = crate::fast_hash::FastSet::default();
    let mut node = Some(editable);
    while let Some(current) = node {
        node = current.next_in_subtree(editable);
        if !is_text(current) || covered.contains(&key_of(current)) {
            continue;
        }
        let paragraph = paragraph_containing(main_thread, current, 0);
        for piece in &paragraph {
            covered.insert(key_of(piece.text));
        }
        if let Some(first) = paragraph.first() {
            paragraphs.push(first.text);
        }
    }
}

/// Builds the request for a window of a paragraph's text, widened to whitespace so no word is cut. Text whose checking
/// is disabled goes as spaces of the same length, so offsets stay put and the words on either side don't merge.
fn make_request(
    main_thread: &MainThread<'_>,
    paragraph: &[ParagraphPiece],
    window_start: usize,
    window_end: usize,
    kind: RequestKind,
) -> Request {
    let length: usize = paragraph.iter().map(|piece| piece.node_end - piece.node_start).sum();
    let code_unit_at = |mut offset: usize| -> u16 {
        for piece in paragraph {
            let piece_length = piece.node_end - piece.node_start;
            if offset < piece_length {
                return piece
                    .text
                    .read(main_thread)
                    .data()
                    .units()
                    .code_unit_at(piece.node_start + offset);
            }
            offset -= piece_length;
        }
        unreachable!("the offset is inside the paragraph")
    };
    let mut window_start = window_start.min(length);
    let mut window_end = window_end.min(length);
    while window_start > 0 && !is_separator(code_unit_at(window_start - 1)) {
        window_start -= 1;
    }
    while window_end < length && !is_separator(code_unit_at(window_end)) {
        window_end += 1;
    }

    let mut pieces = Vec::new();
    let mut text: Vec<Utf16StringUnits<'_>> = Vec::new();
    let mut spaces = Vec::new();
    let mut text_length = 0;
    let mut paragraph_offset = 0;
    for piece in paragraph {
        let piece_length = piece.node_end - piece.node_start;
        let overlap_start = paragraph_offset.max(window_start);
        let overlap_end = (paragraph_offset + piece_length).min(window_end);
        if overlap_start < overlap_end {
            let node_start = piece.node_start + (overlap_start - paragraph_offset);
            let node_end = piece.node_start + (overlap_end - paragraph_offset);
            let data = units_slice(piece.text.read(main_thread).data().units(), node_start, node_end);
            pieces.push(RequestPiece {
                text: HeldNode::new(Some(piece.text)),
                snapshot: Utf16String::from_units_concatenation([data]),
                node_start,
                node_end,
                offset: text_length,
                checked: piece.checked,
            });
            if piece.checked {
                text.push(data);
            } else {
                spaces.push((text.len(), node_end - node_start));
                text.push(Utf16StringUnits::Ascii(&[]));
            }
            text_length += node_end - node_start;
        }
        paragraph_offset += piece_length;
    }
    let blank: Vec<Vec<u8>> = spaces.iter().map(|&(_, length)| vec![b' '; length]).collect();
    for (&(index, _), blank) in spaces.iter().zip(&blank) {
        text[index] = Utf16StringUnits::Ascii(blank);
    }
    Request {
        kind,
        text: Utf16String::from_units_concatenation(text),
        pieces,
        window_end,
    }
}

fn spelling_of(document: &NodeRef) -> Option<&Spelling> {
    editing_of(document).map(|editing| &editing.spelling)
}

fn ensure_spelling(document: &NodeRef) -> &Spelling {
    &ensure_editing(document).spelling
}

fn send_window_around(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    text: NodeRef,
    offset: usize,
    kind: RequestKind,
) {
    if !owns(document, text) {
        return;
    }
    let request = {
        let paragraph = paragraph_containing(main_thread, text, offset);
        let mut paragraph_offset = 0;
        let mut caret = None;
        for piece in &paragraph {
            if piece.text == text && piece.node_start <= offset && offset <= piece.node_end {
                caret = Some(paragraph_offset + (offset - piece.node_start));
                break;
            }
            paragraph_offset += piece.node_end - piece.node_start;
        }
        let Some(caret) = caret else {
            return;
        };
        let half = TYPING_WINDOW_SIZE / 2;
        make_request(main_thread, &paragraph, caret.saturating_sub(half), caret + half, kind)
    };
    send(main_thread, document, request);
}

fn send(main_thread: &mut MainThread<'_>, document: NodeRef, request: Request) {
    let text = request.text.clone();
    let request_id = {
        let mut controller = ensure_spelling(&document).controller.borrow_mut();
        let request_id = controller.next_request_id;
        controller.next_request_id += 1;
        if request.kind == RequestKind::Typing {
            controller.typing_check_in_flight = true;
        }
        controller.requests.insert(request_id, request);
        request_id
    };
    hooks::request_spell_check(main_thread, document, request_id, &text);
}

// Checking while typing: Every user edit queues one check of the paragraph around the caret per turn of the event
// loop, and while one is in flight, the next waits for its answer.
pub(crate) fn did_user_edit(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef, services: u8) -> u8 {
    if !spell_checking_available(services)
        || !has_user_activation(services)
        || checkable_editable_for(main_thread, node).is_none()
    {
        return 0;
    }
    // Committing a composition ends it, and did_end_input_method_composition() takes the check from there.
    if services & EDITING_SERVICE_INPUT_METHOD_COMPOSING != 0 {
        return 0;
    }
    schedule_typing_check(document)
}

// NB: Only the platform's input method commits a composition, so the user is behind it, with or without activation.
pub(crate) fn did_end_input_method_composition(document: NodeRef, services: u8) -> u8 {
    if spell_checking_available(services) {
        return schedule_typing_check(document);
    }
    0
}

fn schedule_typing_check(document: NodeRef) -> u8 {
    let mut controller = ensure_spelling(&document).controller.borrow_mut();
    if controller.typing_check_scheduled {
        return 0;
    }
    controller.typing_check_scheduled = true;
    EDITING_TASK_SPELL_TYPING_CHECK
}

pub(crate) fn run_typing_check(main_thread: &mut MainThread<'_>, document: NodeRef) -> u8 {
    let Some(spelling) = spelling_of(&document) else {
        return 0;
    };
    {
        let mut controller = spelling.controller.borrow_mut();
        if !core::mem::take(&mut controller.typing_check_scheduled) {
            return 0;
        }
        if controller.typing_check_in_flight {
            controller.typing_check_wanted = true;
            return 0;
        }
    }
    let Some(CaretTextPosition { text, offset, .. }) = caret_text_position(main_thread, document) else {
        return 0;
    };
    if !owns(document, text) || checkable_editable_for(main_thread, text).is_none() {
        return 0;
    }
    // Right after an edit, the word touching the caret is still being typed. Its markers come off, and no answer flags
    // it until the caret leaves it.
    let word = word_touching(main_thread, text, offset);
    spelling.controller.borrow_mut().exempt_word = word.map(|word| WordRange {
        text: HeldNode::new(Some(word.text)),
        start: word.start,
        end: word.end,
    });
    if let Some(word) = word
        && spelling
            .markers
            .borrow_mut()
            .remove_overlapping(document, text, word.start, word.end)
    {
        hooks::spelling_markers_changed(main_thread, document);
    }
    send_window_around(main_thread, document, text, offset, RequestKind::Typing);
    0
}

pub(crate) fn did_change_selection(document: NodeRef) -> u8 {
    let Some(spelling) = spelling_of(&document) else {
        return 0;
    };
    let mut controller = spelling.controller.borrow_mut();
    if controller.exempt_word.is_none() || controller.exempt_word_check_scheduled {
        return 0;
    }
    controller.exempt_word_check_scheduled = true;
    EDITING_TASK_SPELL_EXEMPT_WORD_CHECK
}

pub(crate) fn run_exempt_word_check(main_thread: &mut MainThread<'_>, document: NodeRef) -> u8 {
    let Some(spelling) = spelling_of(&document) else {
        return 0;
    };
    let (text, exempt_start) = {
        let mut controller = spelling.controller.borrow_mut();
        if !core::mem::take(&mut controller.exempt_word_check_scheduled) {
            return 0;
        }
        let Some(exempt) = &controller.exempt_word else {
            return 0;
        };
        (exempt.text.node(), exempt.start)
    };
    if !owns(document, text) {
        spelling.controller.borrow_mut().exempt_word = None;
        return 0;
    }
    // A caret still inside the same word, which typing may have lengthened, keeps it exempt.
    if let Some(caret) = caret_text_position(main_thread, document)
        && caret.text == text
        && let Some(word) = word_touching(main_thread, text, caret.offset)
        && word.start <= exempt_start
        && exempt_start <= word.end
    {
        spelling.controller.borrow_mut().exempt_word = Some(WordRange {
            text: HeldNode::new(Some(word.text)),
            start: word.start,
            end: word.end,
        });
        return 0;
    }
    spelling.controller.borrow_mut().exempt_word = None;
    let offset = exempt_start.min(data_length(main_thread, text));
    send_window_around(main_thread, document, text, offset, RequestKind::Other);
    0
}

/// Answers the misspellings `errors` of the request `request_id` of the spellchecker of `document`, given what
/// `services` says of the services it uses, and answers the tasks it wants queued.
fn did_check_spelling(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    request_id: u64,
    errors: &[SpellingError],
) -> u8 {
    let Some(spelling) = spelling_of(&document) else {
        return 0;
    };
    let Some(request) = spelling.controller.borrow_mut().requests.remove(&request_id) else {
        return 0;
    };
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        // NB: The request is out of the spellchecker's state, so the list keeps its nodes alive while it is applied.
        for piece in &request.pieces {
            nodes.push(piece.text.node());
        }
        apply(main_thread, document, &request, errors);
    });
    match request.kind {
        RequestKind::ExistingText => {
            spelling.controller.borrow_mut().existing_text_chunk_in_flight = false;
            send_next_existing_text_chunk(main_thread, document);
            0
        }
        RequestKind::Typing => {
            let wanted = {
                let mut controller = spelling.controller.borrow_mut();
                controller.typing_check_in_flight = false;
                core::mem::take(&mut controller.typing_check_wanted)
            };
            if wanted { schedule_typing_check(document) } else { 0 }
        }
        RequestKind::Other => 0,
    }
}

// Checking existing text goes one chunk at a time: The next chunk goes out once the previous one's answer is in.
// A chunk takes as many paragraphs as fit, so a document of many short paragraphs doesn't take a round trip for each.
fn send_next_existing_text_chunk(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let spelling = ensure_spelling(&document);
    {
        let controller = spelling.controller.borrow();
        if controller.existing_text_pass.is_none() || controller.existing_text_chunk_in_flight {
            return;
        }
    }
    let chunk = with_rooted_nodes(main_thread, |main_thread, nodes| {
        let mut pieces = Vec::new();
        let mut chunk_text = Vec::new();
        let mut chunk_length = 0;
        loop {
            // NB: The pass stays in the spellchecker's state, which traces it, while each paragraph is found.
            let (anchor, next_offset) = {
                let controller = spelling.controller.borrow();
                let pass = controller.existing_text_pass.as_ref().expect("the pass runs");
                let Some(paragraph) = pass.paragraphs.front() else {
                    break;
                };
                if chunk_length >= EXISTING_TEXT_CHUNK_SIZE {
                    break;
                }
                (paragraph.node(), pass.next_offset)
            };
            let next_paragraph = || {
                let mut controller = spelling.controller.borrow_mut();
                let pass = controller.existing_text_pass.as_mut().expect("the pass runs");
                pass.paragraphs.pop_front();
                pass.next_offset = 0;
            };
            if !owns(document, anchor) {
                next_paragraph();
                continue;
            }
            let paragraph = paragraph_containing(main_thread, anchor, 0);
            let length: usize = paragraph.iter().map(|piece| piece.node_end - piece.node_start).sum();
            if next_offset >= length {
                next_paragraph();
                continue;
            }
            // A paragraph that doesn't fit in what's left of a chunk waits for the next one, unless the chunk is empty.
            let room = EXISTING_TEXT_CHUNK_SIZE - chunk_length;
            if chunk_length > 0 && length - next_offset > room {
                break;
            }
            let request = make_request(
                main_thread,
                &paragraph,
                next_offset,
                next_offset + room,
                RequestKind::ExistingText,
            );
            if request.window_end <= next_offset {
                next_paragraph();
                continue;
            }
            {
                let mut controller = spelling.controller.borrow_mut();
                let pass = controller.existing_text_pass.as_mut().expect("the pass runs");
                pass.next_offset = request.window_end;
            }
            if request.window_end >= length {
                next_paragraph();
            }

            // A line break keeps the paragraphs in one chunk apart, so their words don't run together.
            if chunk_length > 0 {
                chunk_text.push(Utf16String::from_ascii(b"\n"));
                chunk_length += 1;
            }
            for mut piece in request.pieces {
                piece.offset += chunk_length;
                nodes.push(piece.text.node());
                pieces.push(piece);
            }
            chunk_length += request.text.length_in_code_units();
            chunk_text.push(request.text);
        }

        if pieces.is_empty() {
            let mut controller = spelling.controller.borrow_mut();
            let pass = controller.existing_text_pass.as_ref().expect("the pass runs");
            if pass.paragraphs.is_empty() {
                controller.existing_text_pass = None;
            }
            return None;
        }
        Some(Request {
            kind: RequestKind::ExistingText,
            text: Utf16String::from_units_concatenation(chunk_text.iter().map(Utf16String::as_units)),
            pieces,
            window_end: 0,
        })
    });
    let Some(chunk) = chunk else {
        return;
    };
    spelling.controller.borrow_mut().existing_text_chunk_in_flight = true;
    send(main_thread, document, chunk);
}

fn overlaps_exempt_word(spelling: &Spelling, text: NodeRef, start: usize, end: usize) -> bool {
    let controller = spelling.controller.borrow();
    let Some(exempt) = &controller.exempt_word else {
        return false;
    };
    exempt.text.get() == Some(text) && start <= exempt.end && exempt.start <= end
}

fn apply(main_thread: &mut MainThread<'_>, document: NodeRef, request: &Request, errors: &[SpellingError]) {
    let spelling = ensure_spelling(&document);

    // NB: An answer can come back after the user told the spellchecker to ignore or learn one of its words, since the
    //     check ran before that. So, no answer marks a word the user accepted.
    let request_text = request.text.as_units();
    let request_length = request_text.len();
    let mut misspellings = Vec::new();
    for error in errors {
        let in_range = error.offset as usize + error.length as usize <= request_length;
        if !in_range {
            misspellings.push(*error);
            continue;
        }
        let word = Utf16String::from_units_concatenation([units_slice(
            request_text,
            error.offset as usize,
            error.offset as usize + error.length as usize,
        )]);
        if !hooks::is_accepted_spelling_word(main_thread, document, &word) {
            misspellings.push(*error);
        }
    }

    let mut changed = false;
    for piece in &request.pieces {
        let text = piece.text.node();
        // Text that left the document, or whose checking turned off, since the text was sent takes nothing from the
        // answer.
        if !piece.checked || !owns(document, text) || !is_checked_now(main_thread, text) {
            continue;
        }
        // A node edited since the text was sent is dirty again, and the next check takes it.
        {
            let data = text.read(main_thread).data().units();
            if piece.node_end > data.len()
                || !units_equal(
                    units_slice(data, piece.node_start, piece.node_end),
                    piece.snapshot.as_units(),
                )
            {
                continue;
            }
        }
        let mut markers = spelling.markers.borrow_mut();
        changed |= markers.remove_overlapping(document, text, piece.node_start, piece.node_end);
        let piece_length = piece.node_end - piece.node_start;
        for error in &misspellings {
            let error_start = (error.offset as usize).max(piece.offset);
            let error_end = (error.offset as usize + error.length as usize).min(piece.offset + piece_length);
            if error_start >= error_end {
                continue;
            }
            let start = piece.node_start + (error_start - piece.offset);
            let end = piece.node_start + (error_end - piece.offset);
            if !overlaps_exempt_word(spelling, text, start, end) {
                assert!(start < end && end <= text.read(main_thread).length());
                markers.add(document, text, start, end);
                changed = true;
            }
        }
    }
    if changed {
        hooks::spelling_markers_changed(main_thread, document);
    }
}

// Checking existing text: When a checkable editable gains focus, its whole text is checked, one chunk at a time.
pub(crate) fn did_focus(main_thread: &mut MainThread<'_>, document: NodeRef, node: Option<NodeRef>, services: u8) {
    let spelling = ensure_spelling(&document);

    // Focus moving ends the typing that came before. The word the user was typing is no longer being typed, so it gets
    // checked now, unless it is in an input that focus left. And a typing check queued for an earlier edit no longer
    // runs, since it would read a caret that edit didn't put there.
    let exempt = spelling
        .controller
        .borrow_mut()
        .exempt_word
        .take()
        .map(|word| (word.text.node(), word.start));
    if let Some((text, start)) = exempt
        && owns(document, text)
        && is_checked_now(main_thread, text)
        && spell_checking_available(services)
    {
        let offset = start.min(data_length(main_thread, text));
        send_window_around(main_thread, document, text, offset, RequestKind::Other);
    }

    // An input that focus left takes its markers with it.
    // NB: The checks read no markers, so each marked text node is looked up again by its key and checked without
    //     holding the marker store, and its markers come off right away. Nothing here allocates, so no node needs to
    //     be rooted.
    let keys: Vec<usize> = {
        let mut markers = spelling.markers.borrow_mut();
        markers.prune_dead_entries();
        markers.update_document_flag(document);
        markers
            .entries
            .iter()
            .filter(|(_, entry)| !entry.markers.is_empty())
            .map(|(key, _)| *key)
            .collect()
    };
    let mut changed = false;
    for key in keys {
        let text = spelling
            .markers
            .borrow()
            .entries
            .get(&key)
            .and_then(|entry| entry.text.get());
        let Some(text) = text else {
            continue;
        };
        if let Some(editable) = checkable_editable_for(main_thread, text)
            && is_input(editable)
            && !is_checked_now(main_thread, text)
        {
            changed |= spelling.markers.borrow_mut().remove_all(document, text);
        }
    }
    if changed {
        hooks::spelling_markers_changed(main_thread, document);
    }

    {
        let mut controller = spelling.controller.borrow_mut();
        controller.typing_check_scheduled = false;
        controller.typing_check_wanted = false;
        controller.exempt_word_check_scheduled = false;
        controller.existing_text_pass = None;
    }

    let Some(node) = node else {
        return;
    };
    if !spell_checking_available(services) || !has_user_activation(services) {
        return;
    }
    let Some(editable) = checkable_editable_for(main_thread, node) else {
        return;
    };
    let paragraphs = with_rooted_nodes(main_thread, |main_thread, paragraphs| {
        paragraphs_of(main_thread, editable, paragraphs);
        paragraphs
            .as_slice()
            .iter()
            .map(|paragraph| HeldNode::new(Some(*paragraph)))
            .collect()
    });
    spelling.controller.borrow_mut().existing_text_pass = Some(ExistingTextPass {
        paragraphs,
        next_offset: 0,
    });
    send_next_existing_text_chunk(main_thread, document);
}

/// Pushes the live text nodes that hold markers to `texts`, dropping the entries of nodes that died on the way, and
/// notes on `document` whether any remain.
fn for_each_marked_text(spelling: &Spelling, document: NodeRef, texts: &mut RootedNodes<'_>) {
    let mut markers = spelling.markers.borrow_mut();
    markers.prune_dead_entries();
    markers.update_document_flag(document);
    for entry in markers.entries.values() {
        if let Some(text) = entry.text.get()
            && !entry.markers.is_empty()
        {
            texts.push(text);
        }
    }
}

// https://html.spec.whatwg.org/multipage/interaction.html#spelling-and-grammar-checking
fn did_change_checking_state(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let document = element.document();
    let Some(spelling) = spelling_of(&document) else {
        return;
    };
    // If checking is disabled, the user agent should not indicate spelling or grammar errors for that text.
    with_rooted_nodes(main_thread, |main_thread, marked| {
        for_each_marked_text(spelling, document, marked);
        let mut changed = false;
        for index in 0..marked.len() {
            let text = marked.get(index);
            if is_shadow_including_inclusive_descendant_of(text, element) && !text_is_checkable(main_thread, text) {
                changed |= spelling.markers.borrow_mut().remove_all(document, text);
            }
        }
        if changed {
            hooks::spelling_markers_changed(main_thread, document);
        }
    });

    // NB: Checking that turns on starts no check of its own. A script turns it on, not the user, and a check it could
    //     start at will would let a page test any words it likes against the user's dictionary.
}

fn is_settled(document: NodeRef) -> bool {
    let Some(spelling) = spelling_of(&document) else {
        return true;
    };
    let controller = spelling.controller.borrow();
    controller.existing_text_pass.is_none()
        && controller.requests.is_empty()
        && !controller.typing_check_scheduled
        && !controller.typing_check_wanted
        && !controller.exempt_word_check_scheduled
}

/// Moves the markers of `text` for the replace data steps, which replaced `count` code units from `offset` with data
/// `data_length` code units long, and answers whether they changed.
pub(crate) fn did_replace_data(
    document: NodeRef,
    text: NodeRef,
    offset: usize,
    count: usize,
    data_length: usize,
) -> bool {
    let Some(spelling) = spelling_of(&document) else {
        return false;
    };
    let mut markers = spelling.markers.borrow_mut();
    let Some(entry) = markers.entry_mut(text) else {
        return false;
    };
    let removed_end = offset + count;
    entry.markers.retain_mut(|marker| {
        // Data inserted right after a marker leaves it in place; the next check judges the word.
        if marker.end <= offset {
            return true;
        }
        if marker.start >= removed_end {
            marker.start = marker.start + data_length - count;
            marker.end = marker.end + data_length - count;
            return true;
        }
        // Any other marker overlaps the removed data or has the insertion point inside it, so its word changed.
        false
    });
    markers.did_change(document, text);
    true
}

/// Drops the spelling markers of `text`, a Text node that moved from `old_document` to another document: Markers belong
/// to the document whose spellchecker flagged the text, so they stay behind.
pub(crate) fn did_adopt_text(main_thread: &mut MainThread<'_>, old_document: NodeRef, text: NodeRef) {
    if !text.has_spelling_markers() {
        return;
    }
    let Some(spelling) = spelling_of(&old_document) else {
        return;
    };
    if spelling.markers.borrow_mut().remove_all(old_document, text) {
        hooks::spelling_markers_changed(main_thread, old_document);
    }
}

/// Hands the misspellings of the spell check request `request_id` of `document`, `errors`, to its spellchecker, and
/// answers the tasks it wants queued.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_check_spelling(
    document: &NodeCell,
    request_id: u64,
    errors: ak::Span<'_, SpellingError>,
) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let tasks = did_check_spelling(&mut main_thread, document, request_id, errors.as_slice());
    crate::editing::document_editing::update_follows_caret(document);
    tasks
}

/// Tells the spellchecker of the document of `element` that whether its text is checked may have changed.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_change_checking_state(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    did_change_checking_state(&mut main_thread, element);
}

/// Whether the spellchecker of `document` has nothing queued or in flight.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_spell_checking_is_settled(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    is_settled(unsafe { NodeRef::from_cell(document, &main_thread) })
}

/// Calls `callback` with `context`, each live text node of `document` that holds spelling markers and its markers.
/// `callback` must not call into Rust.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_for_each_spelling_marked_text(
    document: &NodeCell,
    context: *mut core::ffi::c_void,
    callback: unsafe extern "C" fn(
        context: *mut core::ffi::c_void,
        text: RawNodeRef,
        markers: ak::Span<'_, SpellingMarker>,
    ),
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    for_each_spelling_marked_text(&main_thread, document, |text, markers| {
        // SAFETY: The callback reads the markers during the call, and calls nothing that changes them.
        unsafe { callback(context, text, ak::Span::new(markers)) };
    });
}

/// Calls `callback` with each live text node of `document` that holds spelling markers and its markers. `callback`
/// must not change the markers.
pub(crate) fn for_each_spelling_marked_text(
    _main_thread: &MainThread<'_>,
    document: NodeRef,
    mut callback: impl FnMut(NodeRef, &[SpellingMarker]),
) {
    let Some(spelling) = spelling_of(&document) else {
        return;
    };
    let mut saw_dead_entry = false;
    {
        let markers = spelling.markers.borrow();
        for entry in markers.entries.values() {
            let Some(text) = entry.text.get() else {
                saw_dead_entry = true;
                continue;
            };
            if !entry.markers.is_empty() {
                callback(text, &entry.markers);
            }
        }
    }
    // NB: This traversal runs for every layout commit while the document has markers, so it drops the entries of dead
    //     nodes it met, and lets a document whose markers are all gone skip the next one.
    if saw_dead_entry {
        let mut markers = spelling.markers.borrow_mut();
        markers.prune_dead_entries();
        markers.update_document_flag(document);
    }
}

/// The spelling marker of `text` that contains `offset`, or ends or starts at it, into `marker`. Answers whether it has
/// one.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_spelling_marker_containing(
    text: &NodeCell,
    offset: usize,
    marker: &mut SpellingMarker,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let text = unsafe { NodeRef::from_cell(text, &main_thread) };
    if !text.has_spelling_markers() {
        return false;
    }
    let document = text.document();
    let Some(spelling) = spelling_of(&document) else {
        return false;
    };
    let markers = spelling.markers.borrow();
    let found = markers.entry(text).and_then(|entry| {
        entry
            .markers
            .iter()
            .find(|marker| marker.start <= offset && offset <= marker.end)
            .copied()
    });
    let Some(found) = found else {
        return false;
    };
    *marker = found;
    true
}

/// Removes the spelling markers of the text of `document` that flag the word whose raw word is `word`, which the user
/// told the spellchecker to ignore or learn.
///
/// # Safety
///
/// The document must be live, `word` the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_remove_spelling_markers_for_word(document: &NodeCell, word: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let word = unsafe { Utf16String::from_raw_borrowed(word) };
    let Some(spelling) = spelling_of(&document) else {
        return;
    };
    with_rooted_nodes(&mut main_thread, |main_thread, changed| {
        {
            let mut markers = spelling.markers.borrow_mut();
            for entry in markers.entries.values_mut() {
                let Some(text) = entry.text.get() else {
                    continue;
                };
                let data = text.read(main_thread).data().units();
                let length = entry.markers.len();
                entry
                    .markers
                    .retain(|marker| !units_equal(units_slice(data, marker.start, marker.end), word.as_units()));
                if entry.markers.len() != length {
                    changed.push(text);
                }
            }
        }
        if changed.is_empty() {
            return;
        }
        let mut markers = spelling.markers.borrow_mut();
        for index in 0..changed.len() {
            markers.did_change(document, changed.get(index));
        }
        drop(markers);
        hooks::spelling_markers_changed(main_thread, document);
    });
}

/// Flags the code units from `start` to `end` of the data of `text` as misspelled, for tests.
///
/// # Safety
///
/// The node must be a live Text node, the range must be inside its data and not empty, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_add_spelling_marker_for_testing(text: &NodeCell, start: usize, end: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let text = unsafe { NodeRef::from_cell(text, &main_thread) };
    assert!(start < end && end <= text.read(&main_thread).length());
    let document = text.document();
    ensure_spelling(&document)
        .markers
        .borrow_mut()
        .add(document, text, start, end);
    hooks::spelling_markers_changed(&mut main_thread, document);
}

/// The spelling markers of `text`, as "start-end" pairs separated by spaces, as the raw word of a new string, for tests.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_spelling_marker_ranges_for_testing(text: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let text = unsafe { NodeRef::from_cell(text, &main_thread) };
    let mut ranges = String::new();
    let document = text.document();
    if text.has_spelling_markers()
        && let Some(spelling) = spelling_of(&document)
        && let Some(entry) = spelling.markers.borrow().entry(text)
    {
        for marker in &entry.markers {
            if !ranges.is_empty() {
                ranges.push(' ');
            }
            ranges.push_str(&format!("{}-{}", marker.start, marker.end));
        }
    }
    Utf16String::from_utf8(&ranges).into_raw()
}
