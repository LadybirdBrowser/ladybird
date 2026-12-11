/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The writing suggestions of a document: Asks the UI process to predict how the text at the caret continues as the
//! user types, and keeps the prediction that shows after the caret. The suggestion is never in the DOM: Layout draws it
//! after the caret until the user accepts it, which types it in.
//! https://html.spec.whatwg.org/multipage/interaction.html#writing-suggestions
//!
//! The suggestion that shows and the requests whose answers are still to come hold their text nodes as traced members.
//! Nothing borrows the state across a call into C++.

use core::cell::RefCell;

use ak::{Utf16String, Utf16StringUnits};
use libgc_api::{Trace, Visitor};

use crate::dom::editability;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_SEARCH, INPUT_TYPE_STATE_TELEPHONE, INPUT_TYPE_STATE_TEXT,
    INPUT_TYPE_STATE_URL,
};
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{units_equal, units_slice};
use crate::editing::document_editing::{
    EDITING_SERVICE_INPUT_METHOD_COMPOSING, EDITING_SERVICE_WRITING_SUGGESTIONS,
    EDITING_TASK_WRITING_SUGGESTION_REQUEST, EDITING_TASK_WRITING_SUGGESTION_SELECTION_CHECK, caret_text_position,
    editing_of, ensure_editing, update_follows_caret,
};
use crate::editing::exec_command::is_mutable;
use crate::editing::history::HeldNode;
use crate::fast_hash::FastMap;
use crate::html::html_element;
use crate::html::input_state;
use crate::html::presentational_hints::{attribute, equals_ignoring_case};
use crate::layout::layout_changes;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// How much text on each side of the caret goes with a request, in UTF-16 code units.
const CONTEXT_SIZE: usize = 512;

/// How much of the text before the caret is remembered, to notice a script changing it.
const SHOWING_PREFIX_SIZE: usize = 64;

struct Showing {
    text: HeldNode,
    /// Where the caret is in the text node, which is where the suggestion shows.
    offset: usize,
    /// What the suggestion would add after the caret.
    remainder: Utf16String,
}

struct Request {
    generation: u64,
    text: HeldNode,
    offset: usize,
    /// The text sent, and where the caret is in it.
    sent_text: Utf16String,
    caret_offset: u32,
    text_length: usize,
}

#[derive(Default)]
struct State {
    showing: Option<Showing>,
    /// The length of the suggestion's text node when the suggestion showed, so typing through can tell an insertion at
    /// the caret from any other change.
    showing_text_length: usize,
    /// The text right before the caret when the suggestion showed, so text a script changed under it is noticed.
    showing_prefix: Utf16String,
    /// Bumped by every edit, caret move, and dismissal, so an answer to a request sent before one of them is dropped.
    generation: u64,
    /// The requests whose answers are still to come, by id.
    requests: FastMap<u64, Request>,
    next_request_id: u64,
    request_scheduled: bool,
    selection_check_scheduled: bool,
}

// SAFETY: Visits the nodes of the suggestion that shows and of the requests, in memory the document owns.
unsafe impl Trace for State {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(showing) = &self.showing {
            showing.text.trace(visitor);
        }
        for request in self.requests.values() {
            request.text.trace(visitor);
        }
    }
}

/// The writing suggestions of a document, which only the functions below borrow, and never across a call into C++.
pub(crate) struct WritingSuggestions {
    state: RefCell<State>,
}

impl WritingSuggestions {
    pub(crate) fn new() -> Self {
        Self {
            state: RefCell::new(State::default()),
        }
    }

    /// Visits the nodes of the writing suggestions in place, in the allocation the document owns.
    ///
    /// # Safety
    ///
    /// As for [`Visitor::visit_owned_slots`].
    pub(crate) unsafe fn trace_owned_slots<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Tracing runs while the main thread, which alone writes the state, is stopped, and the main thread
        //         never allocates a cell while it borrows the state.
        let state = unsafe { self.state.try_borrow_unguarded() }
            .expect("the writing suggestions are not borrowed during a collection");
        // SAFETY: Guaranteed by the caller.
        unsafe { visitor.visit_owned_slots(state) };
    }

    /// Whether a suggestion shows or is on its way, which a selection change may end.
    pub(crate) fn follows_caret(&self) -> bool {
        let state = self.state.borrow();
        state.showing.is_some() || !state.requests.is_empty() || state.request_scheduled
    }
}

fn suggestions_of(document: &NodeRef) -> Option<&WritingSuggestions> {
    editing_of(document).map(|editing| &editing.suggestions)
}

fn ensure_suggestions(document: &NodeRef) -> &WritingSuggestions {
    &ensure_editing(document).suggestions
}

fn writing_suggestions_available(services: u8) -> bool {
    services & EDITING_SERVICE_WRITING_SUGGESTIONS != 0
}

// https://html.spec.whatwg.org/multipage/interaction.html#writing-suggestions
fn is_eligible(main_thread: &mut MainThread<'_>, caret_container: NodeRef) -> bool {
    // User agents should only offer suggestions within an element's scope if the result of running the following
    // algorithm given element returns true:

    // NB: The element is a text control, for text in its user-agent shadow tree, or else the element the caret is in.
    let mut node = caret_container;
    loop {
        let root = node.root();
        if !root.is_user_agent_internal_shadow_root() {
            break;
        }
        node = root.host().expect("a shadow root has a host");
    }
    let element = if node.is_element() {
        Some(node)
    } else {
        node.parent().filter(|parent| parent.is_element())
    };
    let Some(element) = element else {
        return false;
    };

    // 1. If the user has disabled writing suggestions, then return false.
    // NB: The UI process asks the platform only if the user has them enabled, and answers with no suggestion otherwise.

    // 2. If none of the following conditions are true:
    //    - element is an input element whose type attribute is in either the Text, Search, Telephone, URL, or Email
    //      state and element is mutable;
    //    - element is a textarea element that is mutable; or
    //    - element is an editing host or is editable,
    //    then return false.
    let is_eligible_element = if element.class_id() == NodeClassId::HTMLInputElement {
        matches!(
            input_state::type_state(element),
            INPUT_TYPE_STATE_TEXT
                | INPUT_TYPE_STATE_SEARCH
                | INPUT_TYPE_STATE_TELEPHONE
                | INPUT_TYPE_STATE_URL
                | INPUT_TYPE_STATE_EMAIL
        ) && is_mutable(main_thread, element)
    } else if element.class_id() == NodeClassId::HTMLTextAreaElement {
        is_mutable(main_thread, element)
    } else {
        editability::is_editable_or_editing_host(main_thread, element)
    };
    if !is_eligible_element {
        return false;
    }

    // 3. If element has an inclusive ancestor with a writingsuggestions content attribute that's not in the Default and
    //    the nearest such ancestor's writingsuggestions content attribute is in the False state, then return false.
    let mut html_element = Some(element);
    while let Some(candidate) = html_element
        && !candidate.class_id().is_a(NodeClassId::HTMLElement)
    {
        html_element = candidate.parent();
    }
    if let Some(html_element) = html_element
        && html_element::writing_suggestions(main_thread, html_element) == "false"
    {
        return false;
    }

    // AD-HOC: The spec doesn't consider autocomplete. But a page that turns autocomplete off on a field likely doesn't
    //         want text predicted in it either.
    let element_data = element.read(main_thread).as_element().expect("the node is an element");
    if attribute(element_data, "autocomplete").is_some_and(|value| equals_ignoring_case(value.units(), "off")) {
        return false;
    }

    // 4. Otherwise, return true.
    true
}

fn data_length(main_thread: &MainThread<'_>, text: NodeRef) -> usize {
    text.read(main_thread).length()
}

fn text_before<'a>(main_thread: &'a MainThread<'_>, text: NodeRef, offset: usize) -> Utf16StringUnits<'a> {
    let data = text.read(main_thread).data().units();
    let offset = offset.min(data.len());
    units_slice(data, offset.saturating_sub(SHOWING_PREFIX_SIZE), offset)
}

/// Replaces the suggestion that shows, and has the layout of the text nodes it leaves and enters updated.
fn set_showing(main_thread: &mut MainThread<'_>, document: NodeRef, showing: Option<Showing>) {
    let suggestions = ensure_suggestions(&document);
    with_rooted_nodes(main_thread, |main_thread, old| {
        let (new_text, offset, remainder) = {
            let mut state = suggestions.state.borrow_mut();
            if let Some(old_showing) = state.showing.take() {
                // NB: The suggestion that showed is out of the state, so the list keeps its node alive meanwhile.
                old.push(old_showing.text.node());
            }
            let new = showing.as_ref().map(|showing| {
                let text = showing.text.node();
                (text, showing.offset, showing.remainder.clone())
            });
            if let Some((text, offset, _)) = new {
                state.showing_text_length = data_length(main_thread, text);
                state.showing_prefix = Utf16String::from_units_concatenation([text_before(main_thread, text, offset)]);
            }
            state.showing = showing;
            match new {
                Some((text, offset, remainder)) => (Some(text), offset, remainder),
                None => (None, 0, Utf16String::default()),
            }
        };
        let old_text = (!old.is_empty()).then(|| old.get(0));
        if let Some(old_text) = old_text {
            hooks::writing_suggestion_changed(main_thread, old_text);
        }
        publish_showing(main_thread, document, new_text, offset, &remainder);
        if let Some(new_text) = new_text {
            hooks::writing_suggestion_changed(main_thread, new_text);
        }
    });
}

/// Publishes the writing suggestion showing after the caret, `remainder` at `offset` in `text`, or that none shows where
/// there is no `text`. The tree build splits the text's box around it.
fn publish_showing(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    text: Option<NodeRef>,
    offset: usize,
    remainder: &Utf16String,
) {
    let document = document.read(main_thread);
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    // A text node without a style node identity has no box to show a suggestion in, so it publishes that none shows.
    let text = text.and_then(|text| text.read(main_thread).core().style_node_id());
    // Nothing is published before a layout tree exists, so there's nothing to withdraw.
    if text.is_none() && !host.host_tables().has_layout_arena() {
        return;
    }
    layout_changes::set_writing_suggestion(host, text, offset, &remainder.to_utf16());
}

fn dismiss(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(suggestions) = suggestions_of(&document) else {
        return;
    };
    let is_showing = {
        let mut state = suggestions.state.borrow_mut();
        state.generation += 1;
        state.showing.is_some()
    };
    if is_showing {
        set_showing(main_thread, document, None);
    }
}

/// The text node, offset and remainder of the suggestion that shows.
fn showing_of(suggestions: &WritingSuggestions) -> Option<(NodeRef, usize, Utf16String)> {
    let state = suggestions.state.borrow();
    state
        .showing
        .as_ref()
        .map(|showing| (showing.text.node(), showing.offset, showing.remainder.clone()))
}

/// Whether a suggestion is showing, with the caret still where it shows.
fn caret_is_at_showing_suggestion(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    let Some(suggestions) = suggestions_of(&document) else {
        return false;
    };
    let Some((text, offset, _)) = showing_of(suggestions) else {
        return false;
    };
    let Some(caret) = caret_text_position(main_thread, document) else {
        return false;
    };
    if !caret.is_collapsed || caret.text != text || caret.offset != offset {
        return false;
    }
    {
        let state = suggestions.state.borrow();
        if data_length(main_thread, text) != state.showing_text_length
            || !units_equal(text_before(main_thread, text, offset), state.showing_prefix.as_units())
        {
            return false;
        }
    }
    is_eligible(main_thread, text) && hooks::can_draw_writing_suggestion_at(main_thread, text)
}

/// Drops the suggestion that's showing, and returns what it would add if the caret is still where it shows.
fn accept(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<Utf16String> {
    let suggestions = suggestions_of(&document)?;
    let (_, _, remainder) = showing_of(suggestions)?;
    let remainder = caret_is_at_showing_suggestion(main_thread, document).then_some(remainder);
    dismiss(main_thread, document);
    remainder
}

pub(crate) fn did_focus(main_thread: &mut MainThread<'_>, document: NodeRef) {
    dismiss(main_thread, document);
}

// Typing what the suggestion proposes keeps the rest of it showing right away, so it doesn't flicker while a new one
// is on its way. Any other edit drops it. Either way, the text at the caret gets a new prediction.
pub(crate) fn did_user_edit(main_thread: &mut MainThread<'_>, document: NodeRef, services: u8) -> u8 {
    if !writing_suggestions_available(services) {
        return 0;
    }
    let suggestions = ensure_suggestions(&document);
    suggestions.state.borrow_mut().generation += 1;
    if let Some((text, offset, remainder)) = showing_of(suggestions) {
        let caret = caret_text_position(main_thread, document);
        let typed_through = caret.filter(|caret| {
            if !caret.is_collapsed || caret.text != text || caret.offset <= offset {
                return false;
            }
            let typed = caret.offset - offset;
            let data = text.read(main_thread).data().units();
            let remainder = remainder.as_units();
            typed < remainder.len()
                && data.len() == suggestions.state.borrow().showing_text_length + typed
                && units_equal(
                    units_slice(data, offset, offset + typed),
                    units_slice(remainder, 0, typed),
                )
        });
        let showing = typed_through.map(|caret| {
            let typed = caret.offset - offset;
            let remainder = remainder.as_units();
            Showing {
                text: HeldNode::new(Some(text)),
                offset: caret.offset,
                remainder: Utf16String::from_units_concatenation([units_slice(remainder, typed, remainder.len())]),
            }
        });
        set_showing(main_thread, document, showing);
    }
    // Committing a composition ends it, and did_end_input_method_composition() then sends the request.
    if services & EDITING_SERVICE_INPUT_METHOD_COMPOSING != 0 {
        return 0;
    }
    schedule_request(suggestions)
}

/// When a script changes the text under the suggestion that's showing, the caret moves without a selection change, so
/// the suggestion is checked against the text once the change is done. Answers whether that check is to be queued.
pub(crate) fn did_change_text(document: NodeRef, text: NodeRef) -> bool {
    let Some(suggestions) = suggestions_of(&document) else {
        return false;
    };
    let is_showing_in_text = suggestions
        .state
        .borrow()
        .showing
        .as_ref()
        .is_some_and(|showing| showing.text.get() == Some(text));
    is_showing_in_text && schedule_selection_check(suggestions) != 0
}

pub(crate) fn did_end_input_method_composition(document: NodeRef, services: u8) -> u8 {
    if !writing_suggestions_available(services) {
        return 0;
    }
    schedule_request(ensure_suggestions(&document))
}

// Selection changes come in the middle of edits too, so whether the caret left the suggestion is decided once the
// edit is done.
pub(crate) fn did_change_selection(document: NodeRef) -> u8 {
    let Some(suggestions) = suggestions_of(&document) else {
        return 0;
    };
    if !suggestions.follows_caret() {
        return 0;
    }
    schedule_selection_check(suggestions)
}

fn schedule_selection_check(suggestions: &WritingSuggestions) -> u8 {
    let mut state = suggestions.state.borrow_mut();
    if state.selection_check_scheduled {
        return 0;
    }
    state.selection_check_scheduled = true;
    EDITING_TASK_WRITING_SUGGESTION_SELECTION_CHECK
}

pub(crate) fn run_selection_check(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(suggestions) = suggestions_of(&document) else {
        return;
    };
    let is_showing = {
        let mut state = suggestions.state.borrow_mut();
        if !core::mem::take(&mut state.selection_check_scheduled) {
            return;
        }
        state.showing.is_some()
    };
    if is_showing && !caret_is_at_showing_suggestion(main_thread, document) {
        dismiss(main_thread, document);
    }
}

fn schedule_request(suggestions: &WritingSuggestions) -> u8 {
    let mut state = suggestions.state.borrow_mut();
    if state.request_scheduled {
        return 0;
    }
    state.request_scheduled = true;
    EDITING_TASK_WRITING_SUGGESTION_REQUEST
}

pub(crate) fn run_request(main_thread: &mut MainThread<'_>, document: NodeRef, services: u8) {
    let Some(suggestions) = suggestions_of(&document) else {
        return;
    };
    if !core::mem::take(&mut suggestions.state.borrow_mut().request_scheduled) {
        return;
    }
    if !writing_suggestions_available(services) || services & EDITING_SERVICE_INPUT_METHOD_COMPOSING != 0 {
        return;
    }
    let Some(caret) = caret_text_position(main_thread, document) else {
        return;
    };
    if !caret.is_collapsed
        || !caret.text.is_connected()
        || caret.text.document() != document
        || !is_eligible(main_thread, caret.text)
    {
        return;
    }

    let (request_id, sent_text, caret_offset) = {
        let data = caret.text.read(main_thread).data().units();
        let offset = caret.offset.min(data.len());
        let start = offset.saturating_sub(CONTEXT_SIZE);
        let end = data.len().min(offset + CONTEXT_SIZE);
        let sent_text = Utf16String::from_units_concatenation([units_slice(data, start, end)]);
        let caret_offset = u32::try_from(offset - start).expect("the caret offset is within the context size");
        let mut state = suggestions.state.borrow_mut();
        let request_id = state.next_request_id;
        state.next_request_id += 1;
        let generation = state.generation;
        state.requests.insert(
            request_id,
            Request {
                generation,
                text: HeldNode::new(Some(caret.text)),
                offset,
                sent_text: sent_text.clone(),
                caret_offset,
                text_length: data.len(),
            },
        );
        (request_id, sent_text, caret_offset)
    };
    hooks::request_writing_suggestion(main_thread, document, request_id, &sent_text, caret_offset);
}

/// A predicted continuation of the text around the caret: The text replaces the UTF-16 code units
/// [replacement_start, replacement_start + replacement_length) of the text that was sent.
struct Suggestion {
    replacement_start: u32,
    replacement_length: u32,
    text: Utf16String,
}

fn did_receive(main_thread: &mut MainThread<'_>, document: NodeRef, request_id: u64, suggestion: Option<Suggestion>) {
    let Some(suggestions) = suggestions_of(&document) else {
        return;
    };
    let Some(request) = suggestions.state.borrow_mut().requests.remove(&request_id) else {
        return;
    };
    // An answer to a request that an edit, a caret move, or a dismissal has overtaken describes text that's gone.
    if request.generation != suggestions.state.borrow().generation {
        return;
    }
    let Some(suggestion) = suggestion else {
        return;
    };
    let text = request.text.node();
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        // NB: The request is out of the state, so the list keeps its node alive while the answer is applied.
        nodes.push(text);
        let Some(caret) = caret_text_position(main_thread, document) else {
            return;
        };
        if !caret.is_collapsed || caret.text != text || caret.offset != request.offset {
            return;
        }
        // A script may have changed the text, or the element, while the request was out.
        let sent = request.sent_text.as_units();
        let caret_offset = request.caret_offset as usize;
        {
            if caret_offset > sent.len() || data_length(main_thread, text) != request.text_length {
                return;
            }
            let data = text.read(main_thread).data().units();
            if !units_equal(
                units_slice(data, request.offset - caret_offset, request.offset),
                units_slice(sent, 0, caret_offset),
            ) {
                return;
            }
        }
        if !is_eligible(main_thread, text) || !hooks::can_draw_writing_suggestion_at(main_thread, text) {
            return;
        }

        // Only a suggestion that continues the word that ends at the caret shows. One that corrects it, or that would
        // replace text after the caret, shows nothing.
        let typed_start = suggestion.replacement_start;
        if typed_start > request.caret_offset
            || typed_start.wrapping_add(suggestion.replacement_length) != request.caret_offset
        {
            return;
        }
        let typed = units_slice(sent, typed_start as usize, caret_offset);
        let suggested = suggestion.text.as_units();
        if suggested.len() <= typed.len() || !units_equal(units_slice(suggested, 0, typed.len()), typed) {
            return;
        }
        let remainder = Utf16String::from_units_concatenation([units_slice(suggested, typed.len(), suggested.len())]);
        set_showing(
            main_thread,
            document,
            Some(Showing {
                text: HeldNode::new(Some(text)),
                offset: request.offset,
                remainder,
            }),
        );
    });
}

fn is_settled(document: NodeRef) -> bool {
    let Some(suggestions) = suggestions_of(&document) else {
        return true;
    };
    let state = suggestions.state.borrow();
    !state.request_scheduled && !state.selection_check_scheduled && state.requests.is_empty()
}

/// Hands the answer to the writing suggestion request `request_id` of `document` to its writing suggestions: none if
/// `has_suggestion` is false, or else a suggestion whose text is the raw string `text`.
///
/// # Safety
///
/// The document must be live, `text` the raw value of a live string if `has_suggestion` is true, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_receive_writing_suggestion(
    document: &NodeCell,
    request_id: u64,
    has_suggestion: bool,
    replacement_start: u32,
    replacement_length: u32,
    text: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let suggestion = has_suggestion.then(|| Suggestion {
        replacement_start,
        replacement_length,
        // SAFETY: Guaranteed by the caller.
        text: unsafe { Utf16String::from_raw_borrowed(text) },
    });
    did_receive(&mut main_thread, document, request_id, suggestion);
    update_follows_caret(document);
}

/// Tells the writing suggestions of `document` that an input method composition started, which drops the suggestion.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_start_input_method_composition(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    dismiss(&mut main_thread, document);
    update_follows_caret(document);
}

/// Drops the writing suggestion that shows in `document`, if any.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_dismiss_writing_suggestion(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    dismiss_suggestion(&mut main_thread, document);
}

/// Drops the writing suggestion that shows in `document`, if any.
pub(crate) fn dismiss_suggestion(main_thread: &mut MainThread<'_>, document: NodeRef) {
    dismiss(main_thread, document);
    update_follows_caret(document);
}

/// Whether a writing suggestion shows in `document`, with the caret still where it shows.
pub(crate) fn can_accept(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    caret_is_at_showing_suggestion(main_thread, document)
}

/// Drops the writing suggestion that shows in `document`, and gives what it would add where the caret is still where it
/// shows.
pub(crate) fn accept_suggestion(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<Utf16String> {
    let accepted = accept(main_thread, document);
    update_follows_caret(document);
    accepted
}

/// Whether a writing suggestion shows in `document`.
pub(crate) fn is_showing(document: NodeRef) -> bool {
    suggestions_of(&document).and_then(showing_of).is_some()
}

/// Whether a writing suggestion shows in `document`, with what it would add as a new raw string in `remainder` if that
/// is not null.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_showing_writing_suggestion(
    document: &NodeCell,
    remainder: Option<&mut usize>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let Some(showing) = suggestions_of(&document).and_then(showing_of) else {
        return false;
    };
    if let Some(remainder) = remainder {
        *remainder = showing.2.into_raw();
    }
    true
}

/// Whether the writing suggestions of `document` have nothing queued or in flight.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_writing_suggestions_are_settled(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    is_settled(unsafe { NodeRef::from_cell(document, &main_thread) })
}
