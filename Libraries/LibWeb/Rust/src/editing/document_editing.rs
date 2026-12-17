/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The editing state a document owns: its editing history, see history.rs, its spellchecker and spelling markers, see
//! spelling.rs, and its writing suggestions, see writing_suggestions.rs.
//!
//! The document's core holds a DocumentEditingField, which allocates the state the first time any part of it is needed,
//! and traces the nodes it holds as owned slots. The spellchecker and the writing suggestions ask the UI process for
//! answers that arrive later: each request has an id, and C++ hands the answer back with that id, which finds the
//! request here, or nothing if the document dropped it since.
//!
//! What only C++ knows comes in with each call: whether the page can check spelling or suggest text, whether the window
//! has transient activation and whether an input method composition is in progress, as EDITING_SERVICE_* flags. The
//! tasks the spellchecker and the writing suggestions want queued go back out as EDITING_TASK_* flags, which C++ queues
//! as global tasks on the user interaction task source, and which run through rust_editing_run_task().

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::{Trace, Visitor, WeakImpl};

use crate::dom::node::NodeCell;
use crate::dom::node_core::DOCUMENT_STYLE_EDITING_FOLLOWS_CARET;
use crate::dom::node_ref::NodeRef;
use crate::editing::history::EditingHistory;
use crate::editing::spelling::{self, Spelling};
use crate::editing::writing_suggestions::{self, WritingSuggestions};
use crate::html::focus::focused_area;
use crate::html::text_control;
use crate::selection::core as selection_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

// What C++ knows of the services the editing state uses, a bit each in a services byte.

/// The page can check spelling.
pub const EDITING_SERVICE_SPELL_CHECKING: u8 = 1 << 0;
/// The page can suggest how the text at the caret continues.
pub const EDITING_SERVICE_WRITING_SUGGESTIONS: u8 = 1 << 1;
/// The document's window has transient activation.
pub const EDITING_SERVICE_TRANSIENT_ACTIVATION: u8 = 1 << 2;
/// An input method composition is in progress in the document.
pub const EDITING_SERVICE_INPUT_METHOD_COMPOSING: u8 = 1 << 3;

// The global tasks the editing state wants queued, a bit each in a tasks byte, in the order C++ queues them.

/// Run the spellchecker's check of the paragraph around the caret.
pub const EDITING_TASK_SPELL_TYPING_CHECK: u8 = 1 << 0;
/// Check whether the caret left the word the user was typing.
pub const EDITING_TASK_SPELL_EXEMPT_WORD_CHECK: u8 = 1 << 1;
/// Ask for a writing suggestion for the text at the caret.
pub const EDITING_TASK_WRITING_SUGGESTION_REQUEST: u8 = 1 << 2;
/// Check whether the caret left the writing suggestion that shows.
pub const EDITING_TASK_WRITING_SUGGESTION_SELECTION_CHECK: u8 = 1 << 3;

/// The editing state of a document.
pub(crate) struct DocumentEditing {
    pub(crate) focused_control_selection_set_by_script: Cell<bool>,
    pub(crate) history: EditingHistory,
    pub(crate) spelling: Spelling,
    pub(crate) suggestions: WritingSuggestions,
}

/// The field of a document's core that owns its editing state, allocated the first time it is needed.
#[repr(C)]
pub struct DocumentEditingField {
    editing: Cell<*mut c_void>,
}

const _: () = assert!(size_of::<DocumentEditingField>() == 8 && align_of::<DocumentEditingField>() == 8);

impl DocumentEditingField {
    pub(crate) const fn null() -> Self {
        Self {
            editing: Cell::new(core::ptr::null_mut()),
        }
    }

    /// The editing state, if the document has one.
    pub(crate) fn get(&self) -> Option<&DocumentEditing> {
        // SAFETY: The field points at a state that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.editing.get().cast::<DocumentEditing>().as_ref() }
    }

    /// The editing state, which is allocated if the document has none yet.
    pub(crate) fn ensure(&self) -> &DocumentEditing {
        if self.editing.get().is_null() {
            let editing = Box::new(DocumentEditing {
                focused_control_selection_set_by_script: Cell::new(false),
                history: EditingHistory::new(),
                spelling: Spelling::new(),
                suggestions: WritingSuggestions::new(),
            });
            self.editing.set(Box::into_raw(editing).cast());
        }
        self.get().expect("the editing state was allocated")
    }

    /// Frees the editing state, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the editing state after this.
    pub(crate) unsafe fn release(&self) {
        let editing = self.editing.replace(core::ptr::null_mut());
        if !editing.is_null() {
            // SAFETY: The state was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(editing.cast::<DocumentEditing>()) });
        }
    }
}

// SAFETY: Visits the nodes of the editing state in place, in the allocation the document owns, which only the methods
//         of its parts grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for DocumentEditingField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(editing) = self.get() else {
            return;
        };
        // SAFETY: See above.
        unsafe {
            editing.history.trace_owned_slots(visitor);
            editing.spelling.trace_owned_slots(visitor);
            editing.suggestions.trace_owned_slots(visitor);
        }
    }
}

/// The editing state of `document`, if it has one.
pub(crate) fn editing_of(document: &NodeRef) -> Option<&DocumentEditing> {
    document.document_core().editing().get()
}

/// The editing state of `document`, which is allocated if it has none yet.
pub(crate) fn ensure_editing(document: &NodeRef) -> &DocumentEditing {
    document.document_core().editing().ensure()
}

/// The host of the outermost user-agent shadow tree that `node` is in, or `node` itself where it is in none.
pub(super) fn host_outside_user_agent_shadow_trees(node: NodeRef) -> NodeRef {
    let mut current = node;
    while current.root().is_user_agent_internal_shadow_root() {
        current = current.root().host().expect("a shadow root has a host");
    }
    current
}

/// Notes in `scheduled` that a task is queued, and answers `task` where none was.
pub(super) fn schedule_task(scheduled: &mut bool, task: u8) -> u8 {
    if core::mem::replace(scheduled, true) { 0 } else { task }
}

/// Notes whether the spellchecker or the writing suggestions of `document` follow the caret.
pub(crate) fn update_follows_caret(document: NodeRef) {
    let follows = editing_of(&document)
        .is_some_and(|editing| editing.spelling.follows_caret() || editing.suggestions.follows_caret());
    document
        .document_core()
        .set_rust_style_flag(DOCUMENT_STYLE_EDITING_FOLLOWS_CARET, follows);
}

/// A node that the editing state holds weakly, which dies as soon as nothing else keeps it alive.
pub(crate) struct WeakNode(WeakImpl);

impl WeakNode {
    pub(crate) fn new(node: NodeRef) -> Self {
        // SAFETY: A node reference names the start of a live cell.
        Self(unsafe { WeakImpl::for_cell(NonNull::from(node.cell()).cast()) })
    }

    /// The node, if it is still alive.
    pub(crate) fn get(&self) -> Option<NodeRef> {
        // SAFETY: The weak reference names a live node, or none once it died.
        self.0
            .cell()
            .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast::<NodeCell>()) })
    }
}

/// Where the user's caret is in text.
#[derive(Clone, Copy)]
pub(crate) struct CaretTextPosition {
    pub(crate) text: NodeRef,
    pub(crate) offset: usize,
    pub(crate) is_collapsed: bool,
}

/// Where the user's caret is in text: The focused text control's selection end, or else the selection's focus.
pub(crate) fn caret_text_position(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<CaretTextPosition> {
    let focused = focused_area(document);
    if let Some(control) = focused
        && text_control::is_text_control(&control)
    {
        let text = text_control::text_node(&control)?;
        let core = text_control::text_control_core(&control);
        let offset = (core.selection_end() as usize).min(text.read(main_thread).length());
        return Some(CaretTextPosition {
            text,
            offset,
            is_collapsed: core.selection_start() == core.selection_end(),
        });
    }
    let selection = selection_core::get_selection(document)?;
    let (focus_node, focus_offset) = selection.focus_point(main_thread)?;
    if !crate::editing::algorithms::is_text(focus_node) {
        return None;
    }
    Some(CaretTextPosition {
        text: focus_node,
        offset: focus_offset as usize,
        is_collapsed: selection.is_collapsed_steps(main_thread),
    })
}

/// Runs the global task `task`, one of EDITING_TASK_*, that the editing state of `document` wanted queued, given what
/// `services` says of the services it uses, and answers the tasks it wants queued next.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_run_task(document: &NodeCell, task: u8, services: u8) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let main_thread = &mut main_thread;
    let tasks = match task {
        EDITING_TASK_SPELL_TYPING_CHECK => spelling::run_typing_check(main_thread, document),
        EDITING_TASK_SPELL_EXEMPT_WORD_CHECK => spelling::run_exempt_word_check(main_thread, document),
        EDITING_TASK_WRITING_SUGGESTION_REQUEST => {
            writing_suggestions::run_request(main_thread, document, services);
            0
        }
        EDITING_TASK_WRITING_SUGGESTION_SELECTION_CHECK => {
            writing_suggestions::run_selection_check(main_thread, document);
            0
        }
        _ => 0,
    };
    update_follows_caret(document);
    tasks
}

/// Tells the editing state of `document` that a user edit changed the text of the editable that contains `node`, given
/// what `services` says of the services it uses, and answers the tasks it wants queued.
pub(crate) fn did_user_edit(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef, services: u8) -> u8 {
    let tasks = spelling::did_user_edit(main_thread, document, node, services)
        | writing_suggestions::did_user_edit(main_thread, document, services);
    update_follows_caret(document);
    tasks
}

/// Tells the editing state of the document of `node`, an input or textarea element, that a user edit changed the text of
/// `node`, given what `services` says of the services it uses, and answers the tasks it wants queued.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_user_edit(node: &NodeCell, services: u8) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, node) = unsafe { main_thread_and_node(node) };
    did_user_edit(&mut main_thread, node.document(), node, services)
}

/// Tells the editing state of `document` that focus moved to `node`, or away, given what `services` says of the
/// services it uses, and answers the tasks it wants queued.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_focus(document: &NodeCell, node: Option<&NodeCell>, services: u8) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: The nodes are live.
    let node = node.map(|node| unsafe { NodeRef::from_cell(node, &main_thread) });
    let main_thread = &mut main_thread;
    if services & EDITING_SERVICE_SPELL_CHECKING != 0 {
        spelling::did_focus(main_thread, document, node, services);
    }
    writing_suggestions::did_focus(main_thread, document);
    update_follows_caret(document);
    0
}

/// Tells the editing state of `document` that its selection changed, which C++ does where it follows the caret, and
/// answers the tasks it wants queued.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_change_selection(document: &NodeCell) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    spelling::did_change_selection(document) | writing_suggestions::did_change_selection(document)
}

/// Tells the editing state of `document` that an input method composition ended, given what `services` says of the
/// services it uses, and answers the tasks it wants queued.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_did_end_input_method_composition(document: &NodeCell, services: u8) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    let tasks = spelling::did_end_input_method_composition(document, services)
        | writing_suggestions::did_end_input_method_composition(document, services);
    update_follows_caret(document);
    tasks
}
