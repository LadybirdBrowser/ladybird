/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The composition of text with an input method of the platform: the composition events it fires, and the marked text,
//! which it edits by means of the InputEventsTarget that typing uses, so that observers see the same input events.
//! https://w3c.github.io/uievents/#events-compositionevents

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libgc_api::{Trace, Visitor};

use crate::dom::bindings::{InputType, OnMainThread, main_thread_and_node};
use crate::dom::dispatch::{
    PlatformInputEvent, UserInputEventType, create_beforeinput_event, create_composition_event, fire_user_input_event,
};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::editing::document_editing::{did_end_composition, editing_of, ensure_editing};
use crate::editing::history::HeldNode;
use crate::editing::writing_suggestions::dismiss_suggestion;
use crate::html::focus::focused_area;
use crate::html::key_input::{
    InputEventsTarget, TargetRange, active_input_events_target, body_or_root, editing_follows_caret,
    is_text_entry_control,
};
use crate::html::text_control;
use crate::selection::core::{BoundaryPoint, get_selection, selected_string};
use crate::stage::MainThread;

/// The composition of text that goes on in a document, if any.
#[derive(Default)]
pub(crate) struct Composition {
    /// Whether a composition session has begun, that is, whether compositionstart was dispatched and not canceled.
    is_in_progress: Cell<bool>,
    /// Where the marked (preedit) text starts, which spans from there to the caret.
    start: RefCell<Option<(HeldNode, u32)>>,
    /// The most recent marked text: what compositionend reports as the final result when the input method finishes the
    /// composition without committing new text.
    last_marked_text: RefCell<Utf16String>,
}

impl Composition {
    /// Visits the node that the marked text starts in, in the allocation the document owns.
    ///
    /// # Safety
    ///
    /// As for [`Visitor::visit_owned_slots`].
    pub(crate) unsafe fn trace_owned_slots<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Tracing runs while the main thread, which alone writes the state, is stopped, and the main thread
        //         never allocates a cell while it borrows the state.
        let start =
            unsafe { self.start.try_borrow_unguarded() }.expect("the composition is not borrowed during a collection");
        if let Some((node, _)) = start {
            node.trace(visitor);
        }
    }

    fn start(&self) -> Option<BoundaryPoint> {
        self.start
            .borrow()
            .as_ref()
            .map(|(node, offset)| (node.node(), *offset))
    }

    fn set_start(&self, start: Option<BoundaryPoint>) {
        *self.start.borrow_mut() = start.map(|(node, offset)| (HeldNode::new(Some(node)), offset));
    }

    /// Drops every trace of the session, and answers its last marked text, if it had begun.
    fn take(&self) -> Option<Utf16String> {
        self.set_start(None);
        let last_marked_text = self.last_marked_text.take();
        self.is_in_progress.replace(false).then_some(last_marked_text)
    }
}

/// Whether an input method is composing text in `document`.
pub(crate) fn is_composing(document: NodeRef) -> bool {
    editing_of(&document).is_some_and(|editing| editing.composition.is_in_progress.get())
}

/// See [`is_composing`], for the node document of `node`.
pub fn is_composing_in_document_of(cx: impl OnMainThread, node: &NodeCell) -> bool {
    let (_, node) = main_thread_and_node(cx, node);
    is_composing(node.document())
}

/// The position of the user's cursor in the focused area of `document`, which only a collapsed selection has.
fn cursor_position(main_thread: &MainThread<'_>, document: NodeRef) -> Option<BoundaryPoint> {
    let focused_area = focused_area(document)?;
    if text_control::is_text_control(&focused_area) {
        // Some types of <input> tags shouldn't have a cursor, like buttons
        if !is_text_entry_control(focused_area) {
            return None;
        }
        let core = text_control::text_control_core(&focused_area);
        let text = text_control::text_node(&focused_area)?;
        return (core.selection_start() == core.selection_end()).then(|| (text, core.selection_end()));
    }
    if !is_editable_or_editing_host(main_thread, focused_area) {
        return None;
    }
    let selection = get_selection(document).filter(|selection| selection.is_collapsed_steps(main_thread))?;
    selection.points(main_thread).map(|(start, _)| start)
}

/// Whether `target` is what the user edits in `document`. Dispatching an event runs author script, which may move
/// focus, detach the editable, or navigate, so anything that edits through a target after a dispatch checks this first,
/// and abandons the composition when it no longer holds.
fn target_is_still(main_thread: &mut MainThread<'_>, document: NodeRef, target: InputEventsTarget) -> bool {
    hooks::is_fully_active(main_thread, document)
        && active_input_events_target(main_thread, document, None) == Some(target)
}

/// Dispatches the composition event in `document`, and answers whether it was not canceled.
fn dispatch_composition_event(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    event_type: UserInputEventType,
    data: &Utf16String,
) -> bool {
    // https://w3c.github.io/uievents/#events-compositionevents
    if !hooks::is_fully_active(main_thread, document) {
        return true;
    }

    // https://w3c.github.io/uievents/#event-type-compositionstart
    // Event.target: focused element processing the composition
    let target = focused_area(document).unwrap_or_else(|| body_or_root(document));

    // https://w3c.github.io/uievents/#dom-compositionevent-data
    // data holds the value of the characters generated by an input method.
    let event = create_composition_event(main_thread, target, event_type, data);
    fire_user_input_event(main_thread, event, target).not_canceled
}

/// Dispatches the beforeinput that precedes an insertion of an input method. Every such insertion needs one: neither
/// editing hosts nor text controls dispatch it themselves, as the editing command and the text control's value change
/// each fire only the matching input event.
fn dispatch_beforeinput(main_thread: &mut MainThread<'_>, document: NodeRef, text: &Utf16String) {
    // https://w3c.github.io/input-events/#event-order-during-composition
    // The beforeinput and input events:
    // - Have a targetRange that surrounds the active text passage of the composition
    let target_range = get_selection(document)
        .and_then(|selection| selection.points(main_thread))
        .map_or_else(TargetRange::none, |(start, end)| TargetRange::new(start, end));
    let mut event = PlatformInputEvent {
        input_type: InputType::InsertCompositionText,
        data: text.raw_identity(),
        has_data: true,
        is_composition: true,
        target_range,
        input_type_name: 0,
    };
    let target = focused_area(document).unwrap_or_else(|| body_or_root(document));
    let event = create_beforeinput_event(main_thread, target, &mut event);
    fire_user_input_event(main_thread, event, target);
}

/// Ends the composition of `document`, whose final text is `final_text`, or else the marked text, which stays in place.
fn end(main_thread: &mut MainThread<'_>, document: NodeRef, final_text: Option<&Utf16String>) {
    // Only a session that actually began (and so dispatched compositionstart) ends with compositionend.
    // https://w3c.github.io/uievents/#events-compositionevents
    let Some(last_marked_text) = editing_of(&document).and_then(|editing| editing.composition.take()) else {
        return;
    };
    did_end_composition(main_thread, document);

    // https://w3c.github.io/uievents/#event-type-compositionend
    // A user agent MUST dispatch this event when a text composition system completes or cancels the current composition
    // session, and the compositionend event MUST be dispatched after the control is updated.
    // https://w3c.github.io/uievents/#events-composition-input-events
    // Since there are no DOM updates associated with the compositionend event, beforeinput and input events should not
    // be sent at that time.
    // https://w3c.github.io/uievents/#event-type-compositionend
    // CompositionEvent.data: the string comprising the final result of the composition session
    // NB: When the input method finishes without committing new text, the marked text stays in place and is that final
    //     result.
    dispatch_composition_event(
        main_thread,
        document,
        UserInputEventType::CompositionEnd,
        final_text.unwrap_or(&last_marked_text),
    );
}

fn abandon(main_thread: &mut MainThread<'_>, document: NodeRef) {
    end(main_thread, document, Some(&Utf16String::default()));
}

/// Drops the start of the marked text of `document` where it is stale, for example where the editable content was
/// replaced, or where focus moved to a different editable.
fn drop_stale_start(main_thread: &MainThread<'_>, document: NodeRef, target: InputEventsTarget) {
    let composition = &ensure_editing(&document).composition;
    // NB: The offset is checked against the node's current length as well, which script that runs from a composition
    //     event can have shortened.
    if composition.start().is_some_and(|(node, offset)| {
        !node.is_connected()
            || active_input_events_target(main_thread, document, Some(node)) != Some(target)
            || offset as usize > node.read(main_thread).length()
    }) {
        composition.set_start(None);
    }
}

/// Replaces the marked text of `document`, which begins a composition where none goes on, with `text`.
fn replace_marked_text(main_thread: &mut MainThread<'_>, document: NodeRef, text: &Utf16String) {
    let composition = &ensure_editing(&document).composition;
    if !hooks::is_fully_active(main_thread, document) {
        // There is no page left to dispatch compositionend at.
        composition.take();
        return;
    }
    let Some(target) = active_input_events_target(main_thread, document, None) else {
        // Nothing editable to compose into. The document is still here, so end the session properly rather than
        // forgetting it.
        abandon(main_thread, document);
        return;
    };
    drop_stale_start(main_thread, document, target);

    // https://w3c.github.io/uievents/#event-type-compositionstart
    // A user agent MUST dispatch this event when a text composition system is enabled and a new composition session is
    // about to begin (or has begun, depending on the text composition system) in preparation for composing a passage
    // of text.
    if !composition.is_in_progress.get() {
        // https://w3c.github.io/uievents/#event-type-compositionstart
        // CompositionEvent.data: the original string being edited, otherwise the empty string
        let original_string =
            get_selection(document).map_or_else(Utf16String::default, |it| selected_string(main_thread, it));
        composition.is_in_progress.set(true);
        if editing_follows_caret(document) {
            dismiss_suggestion(main_thread, document);
        }
        // https://w3c.github.io/uievents/#events-composition-canceling
        // If the initial compositionstart event is canceled then the text composition session SHOULD be terminated.
        // Regardless of whether or not the composition session is terminated, the compositionend event MUST be sent.
        // INTEROP: Other browsers honor the cancel the same way.
        let event_type = UserInputEventType::CompositionStart;
        if !dispatch_composition_event(main_thread, document, event_type, &original_string)
            || !target_is_still(main_thread, document, target)
        {
            abandon(main_thread, document);
            return;
        }
    }

    // When the start of the marked text is known, select it [composition start, caret], so this update replaces it.
    // Otherwise, on the first update with a caret, remember that caret as where the marked text begins: the pre-insert
    // caret is used (rather than one derived after the insertion) because inserting into an editing host can replace
    // the text node, which would leave a post-insert start stale on the next update.
    // A caret is available whenever the selection is collapsed; a text control with a non-collapsed selection has none.
    if let Some(caret) = cursor_position(main_thread, document) {
        match composition.start() {
            Some(start) => select(main_thread, target, start, caret),
            None => composition.set_start(Some(caret)),
        }
    }

    // https://w3c.github.io/input-events/#event-order-during-composition
    // During a composition session, whenever a text composition system updates its active text passage, a
    // compositionupdate event is dispatched. After each compositionupdate event, a pair of beforeinput and input events
    // are dispatched. The beforeinput and input events:
    //   Are not cancellable
    //   Have an inputType set to "insertCompositionText"
    //   Have a data attribute equal to that of the compositionupdate event
    //   Have a targetRange that surrounds the active text passage of the composition
    // The DOM contents of the active text passage are updated after the beforeinput event is dispatched and before the
    // input event is dispatched.
    //
    // NB: The UI Events spec (https://w3c.github.io/uievents/#events-composition-input-events) orders those the other
    //     way around: beforeinput, then compositionupdate, then the DOM update, then input.
    // https://github.com/w3c/uievents/issues/354
    // INTEROP: We match the ordering in other browsers and the Input Events spec, rather than the UI Events spec.
    //
    // https://w3c.github.io/uievents/#event-type-compositionupdate
    // A user agent SHOULD dispatch this event during a composition session when a text composition system updates its
    // active text passage with a new character, which is reflected in the string in CompositionEvent.data. In text
    // composition systems which keep the ongoing composition in sync with the input control, the compositionupdate
    // event MUST be dispatched before the control is updated.
    composition.last_marked_text.replace(text.clone());
    dispatch_composition_event(main_thread, document, UserInputEventType::CompositionUpdate, text);
    dispatch_beforeinput(main_thread, document, text);
    if !target_is_still(main_thread, document, target) {
        abandon(main_thread, document);
        return;
    }

    // The DOM update, which fires the matching input event (inputType insertCompositionText, isComposing true) from the
    // editing command for an editing host, or from the text control's value change for a form control.
    target.insert_composition_text(main_thread, text);

    // The first update over a non-collapsed selection had no pre-insert caret to remember as the marked-text start.
    // Derive it now from the post-insert caret, which the insertion above collapsed to the end of the inserted text.
    // So the marked text begins text's length before it.
    if composition.start().is_none()
        && let Some((node, offset)) = cursor_position(main_thread, document)
        && let Some(offset) = (offset as usize).checked_sub(text.as_units().len())
    {
        composition.set_start(Some((node, offset as u32)));
    }
}

fn select(main_thread: &mut MainThread<'_>, target: InputEventsTarget, start: BoundaryPoint, end: BoundaryPoint) {
    target.set_selection_anchor(main_thread, start.0, start.1, false);
    target.set_selection_focus(main_thread, end.0, end.1, false);
}

/// Fires the events that precede the insertion of a commit that replaces a range. Answers whether the insertion may
/// still proceed.
// INTEROP: Other browsers fire the same pair for such a commit.
fn dispatch_replacement_events(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    target: InputEventsTarget,
    text: &Utf16String,
) -> bool {
    // Only within a session; a compositionupdate outside one would've had no compositionstart to belong to. A
    // replacement can arrive without a session at all, as an input method corrects a word that was never composed.
    if is_composing(document) {
        ensure_editing(&document)
            .composition
            .last_marked_text
            .replace(text.clone());
        dispatch_composition_event(main_thread, document, UserInputEventType::CompositionUpdate, text);
        if !target_is_still(main_thread, document, target) {
            return false;
        }
    }

    dispatch_beforeinput(main_thread, document, text);
    target_is_still(main_thread, document, target)
}

/// Commits `text` in place of the `replacement_length` code units that start `replacement_start` after the start of the
/// marked text, or after the caret where there is none. Answers false where there is no such range.
fn commit_replacement(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    text: &Utf16String,
    replacement_start: i32,
    replacement_length: i32,
) -> bool {
    let Ok(replacement_length) = u32::try_from(replacement_length) else {
        return false;
    };
    let composition = &ensure_editing(&document).composition;
    if !hooks::is_fully_active(main_thread, document) {
        composition.take();
        return true;
    }
    let Some(target) = active_input_events_target(main_thread, document, None) else {
        abandon(main_thread, document);
        return true;
    };
    drop_stale_start(main_thread, document, target);

    let start = composition.start();
    let caret = cursor_position(main_thread, document);
    if caret.is_none() && start.is_some() {
        return false;
    }
    if let Some(caret) = caret {
        let (node, offset) = start.unwrap_or(caret);
        if node != caret.0 {
            return false;
        }
        let Some(start) = offset.checked_add_signed(replacement_start) else {
            return false;
        };
        let Some(end) = start
            .checked_add(replacement_length)
            .filter(|&end| end as usize <= node.read(main_thread).length())
        else {
            return false;
        };
        select(main_thread, target, (node, start), (node, end));
    }

    // INTEROP: A commit that replaces text around the caret is still composition-typed input in other browsers, so it
    //          carries inputType insertCompositionText, like every other insertion of an input method.
    if dispatch_replacement_events(main_thread, document, target, text) {
        target.insert_composition_text(main_thread, text);
    }
    true
}

/// Sets the marked text of `document`, the active document of its navigable. Runs script.
///
/// # Safety
///
/// `text` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_set_marked_text(document: EntryNode<'_>, text: usize) {
    let (mut main_thread, document) = document.enter();
    let main_thread = &mut main_thread;
    // SAFETY: Guaranteed by the caller.
    let text = unsafe { Utf16String::from_raw_borrowed(text) };
    // Platform input methods call this on each composition update, with the current marked/preedit text. LibWeb owns
    // the marked-text range, so each update replaces the previously-marked text. The UI doesn't track the preedit
    // extent or pass a replacement length. An empty marked string means there's no preedit: so, clear any text marked
    // thus far, and end the composition, rather than starting or keeping a composition that has no marked text.
    let is_empty = text.as_units().is_empty();
    let has_start = editing_of(&document).is_some_and(|editing| editing.composition.start().is_some());
    if !is_empty || has_start {
        replace_marked_text(main_thread, document, &text);
    }
    if is_empty {
        // https://w3c.github.io/uievents/#event-type-compositionend
        // CompositionEvent.data: the string comprising the final result of the composition session, which MAY be
        // the empty string if the content has been deleted or if the composition process has been canceled
        end(main_thread, document, Some(&text));
    }
}

/// Commits `text` to `document`, the active document of its navigable, which ends the composition. `replacement_start`
/// and `replacement_length` are both zero where it replaces the marked text, if any. Runs script.
///
/// # Safety
///
/// `text` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_commit_composition(
    document: EntryNode<'_>,
    text: usize,
    replacement_start: i32,
    replacement_length: i32,
) {
    let (mut main_thread, document) = document.enter();
    let main_thread = &mut main_thread;
    // SAFETY: Guaranteed by the caller.
    let text = unsafe { Utf16String::from_raw_borrowed(text) };
    let committed_into = active_input_events_target(main_thread, document, None);
    let caret_before = cursor_position(main_thread, document);

    let replaces_a_range = replacement_start != 0 || replacement_length != 0;
    if !replaces_a_range || !commit_replacement(main_thread, document, &text, replacement_start, replacement_length) {
        // The input method has committed text and finished the composition. Replace the marked text with the committed
        // text, then end the composition, so the text becomes ordinary editable content.
        // INTEROP: Like in other browsers, committed text is inserted as one last composition update: inputType
        //          insertCompositionText, with isComposing true, and then, compositionend is dispatched. No separate
        //          insertText pair is fired for the commit.
        replace_marked_text(main_thread, document, &text);
    }
    end(main_thread, document, Some(&text));

    // Committed text that ends a word ends it as a typed character does, so the word gets the user's text replacement.
    let units = text.as_units();
    if units.is_empty() || !hooks::is_fully_active(main_thread, document) {
        return;
    }
    // A commit the page canceled inserted nothing, and leaves the caret where it was.
    let caret_after = cursor_position(main_thread, document);
    if let Some(committed_into) = committed_into
        && caret_after.is_some()
        && caret_after != caret_before
    {
        committed_into.replace_word_after_typing(main_thread, units.code_unit_at(units.len() - 1).into());
    }
}

/// Ends the composition of `document`, if one goes on, which leaves the marked text in place. Runs script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_finish_composition(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    end(&mut main_thread, document, None);
}

/// Drops the composition of `document` without dispatching anything, as its navigable gets another document.
#[unsafe(no_mangle)]
pub extern "C" fn rust_editing_forget_composition(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    if let Some(editing) = editing_of(&document) {
        editing.composition.take();
    }
}
