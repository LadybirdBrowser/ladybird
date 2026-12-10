/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Undo/redo for user editing, from typing in contenteditable and text controls to execCommand() formatting. The
//! moving parts, bottom up:
//!
//! - An [`EditStep`] is one reversible primitive DOM mutation: insert node, remove node, replace character data, split
//!   text, change attribute. The editing algorithms perform their mutations through the proxy functions here, which
//!   perform the mutation and record the step. This is the moral equivalent of the SimpleEditCommand hierarchies in
//!   WebKit and Blink and of Gecko's transactions; unlike those engines our high-level editing algorithms stay shaped
//!   like the execCommand specification, so the proxy records the primitives for them.
//!
//! - An [`UndoStep`] is one user-level action: the flat, ordered list of edit steps it performed plus the selection
//!   (with direction and caret affinity) before and after it. Undo unapplies the edit steps in reverse order and
//!   restores the starting selection; redo reapplies them forward and restores the ending selection. Edit steps
//!   re-validate against the current DOM and decline when scripts have invalidated them, and an undo step replays all
//!   of its edit steps or none, so replay never garbles script-produced content.
//!
//! - The [`EditingHistory`] owns the undo and redo stacks for a document, shared by every editing host and text control
//!   in it. Document::exec_command() opens a recording around each editing command's action, and the text control
//!   edit handlers do the same around their value mutations; nothing else records, which is what keeps script-driven
//!   DOM mutation out of the history. When a recording ends, the new step either merges into the still-open previous
//!   step (typing and deletion runs coalesce into one undo unit, using Chromium's rules; see end_recording() and
//!   UndoStep::accepts_merge_of()) or is pushed, which discards the redo stack.
//!
//! Undo entry points: execCommand("undo"/"redo") fires only the historyUndo/historyRedo input event, while the keyboard
//! shortcuts and the browser UI go through perform_history_action(), which first dispatches a cancelable beforeinput
//! at the step's editing host, all matching Chromium. queryCommandEnabled("undo") reports whether a step is available,
//! and the history pushes that state to the UI so menu items can enable and disable themselves.
//!
//! The document owns its history through the EditingHistoryField of its DocumentCore, which allocates it the first
//! time it is needed and traces the nodes it holds as owned slots. The history holds every node as a NodeMember, a
//! compressed pointer that the collector rewrites where it moves the node, and never as a NodeRef, which only the stack
//! may hold. Nothing borrows the state of the history across a DOM mutation, a selection change or a call into C++,
//! which keeps it consistent while script or the collector run in between; the step that undo or redo is replaying
//! stays in the history, which traces it, while its edit steps run.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::VecDeque;

use ak::Utf16StringUnits;
use libgc_api::{Trace, Visitor};

use crate::dom::character_data;
use crate::dom::clone::{Cloning, clone_a_node};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::hooks::{self, HookException};
use crate::dom::insert::insert;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DOCUMENT_HAS_EDITING_HISTORY, NodeMember, NodeType};
use crate::dom::node_ref::{NodeRef, RawNullableNodeRef};
use crate::dom::pre_insert::{ChildrenToExclude, PreInsertValidity, ensure_pre_insert_validity_of};
use crate::dom::range::{RangeCell, RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point};
use crate::dom::remove::remove;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{BorrowedString, units_equal, units_slice};
use crate::dom::trace::WrappableMember;
use crate::editing::command_values::Command;
use crate::html::text_control::{self, SelectionMode, SelectionSource};
use crate::selection::caret_navigation::deep_equivalent_for_editing;
use crate::selection::core as selection_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

// INTEROP: Blink caps its undo stack at 1000 steps; the oldest step is dropped beyond that.
const MAXIMUM_UNDO_STACK_DEPTH: usize = 1000;

/// The kind of user action that created (or was merged into) an undo step, used to decide which subsequent actions may
/// coalesce into it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoStepCategory {
    Insertion,
    BackwardDeletion,
    ForwardDeletion,
    Other,
}

/// Which way to move through the history.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAction {
    Undo,
    Redo,
}

/// A node the history holds, which it traces.
struct HeldNode(NodeMember);

impl HeldNode {
    fn new(node: Option<NodeRef>) -> Self {
        let member = NodeMember::null();
        member.set(node.map(NodeRef::pointer));
        Self(member)
    }

    fn get(&self) -> Option<NodeRef> {
        // SAFETY: The history traces the member, which keeps the node it names alive.
        unsafe { NodeRef::from_member(&self.0) }
    }

    fn node(&self) -> NodeRef {
        self.get().expect("the history holds a node here")
    }
}

impl Clone for HeldNode {
    fn clone(&self) -> Self {
        Self::new(self.get())
    }
}

impl PartialEq for HeldNode {
    fn eq(&self, other: &Self) -> bool {
        self.0.get() == other.0.get()
    }
}

// SAFETY: Visits the node the member names, in memory the document owns.
unsafe impl Trace for HeldNode {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_member(&self.0);
    }
}

/// Snapshot of the selection around an undo step. Raw endpoints are stored instead of a live range so that later DOM
/// mutation cannot drag them around; restoration re-validates the endpoints and is skipped when they are no longer
/// meaningful. Storing anchor and focus separately preserves the selection's direction.
#[derive(Clone)]
struct SelectionSnapshot {
    anchor_node: HeldNode,
    anchor_offset: u32,
    focus_node: HeldNode,
    focus_offset: u32,
    focus_affinity: u8,

    // Text controls have their own selection instead of a document selection.
    text_control: HeldNode,
    text_control_start: u32,
    text_control_end: u32,
    text_control_direction: u8,
}

impl SelectionSnapshot {
    fn empty() -> Self {
        Self {
            anchor_node: HeldNode::new(None),
            anchor_offset: 0,
            focus_node: HeldNode::new(None),
            focus_offset: 0,
            focus_affinity: text_control::TEXT_AFFINITY_DOWNSTREAM,
            text_control: HeldNode::new(None),
            text_control_start: 0,
            text_control_end: 0,
            text_control_direction: text_control::SELECTION_DIRECTION_NONE,
        }
    }

    fn is_collapsed(&self) -> bool {
        if self.text_control.get().is_some() {
            return self.text_control_start == self.text_control_end;
        }
        self.anchor_node == self.focus_node && self.anchor_offset == self.focus_offset
    }
}

// SAFETY: Visits the nodes of the snapshot, in memory the document owns.
unsafe impl Trace for SelectionSnapshot {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.anchor_node.trace(visitor);
        self.focus_node.trace(visitor);
        self.text_control.trace(visitor);
    }
}

/// A single reversible DOM mutation performed by an editing command, modeled after the simple edit command hierarchies
/// in WebKit and Blink. The mutation itself happens as one of the proxy functions below records the step; unapply() and
/// reapply() replay it through the editing history. Scripts may have rearranged the DOM since the step first ran, so
/// both re-validate their preconditions and become no-ops when the mutation no longer makes sense. Steps keep strong
/// references to their nodes so the original objects survive on the undo stack and undo can reinsert the very same
/// nodes.
enum EditStep {
    InsertNode {
        node: HeldNode,
        parent: HeldNode,
        reference_child: HeldNode,
    },
    RemoveNode {
        node: HeldNode,
        parent: HeldNode,
        old_next_sibling: HeldNode,
    },
    ReplaceData {
        node: HeldNode,
        offset: usize,
        removed_data: ak::Utf16String,
        inserted_data: ak::Utf16String,
    },
    SplitText {
        node: HeldNode,
        offset: usize,
        new_node: HeldNode,
    },
    SetAttribute {
        element: HeldNode,
        local_name: ak::Utf16FlyString,
        old_value: Option<ak::Utf16String>,
        new_value: Option<ak::Utf16String>,
    },
}

// SAFETY: Visits the nodes of the step, in memory the document owns.
unsafe impl Trace for EditStep {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        match self {
            EditStep::InsertNode {
                node,
                parent,
                reference_child,
            } => {
                node.trace(visitor);
                parent.trace(visitor);
                reference_child.trace(visitor);
            }
            EditStep::RemoveNode {
                node,
                parent,
                old_next_sibling,
            } => {
                node.trace(visitor);
                parent.trace(visitor);
                old_next_sibling.trace(visitor);
            }
            EditStep::ReplaceData { node, .. } => node.trace(visitor),
            EditStep::SplitText { node, new_node, .. } => {
                node.trace(visitor);
                new_node.trace(visitor);
            }
            EditStep::SetAttribute { element, .. } => element.trace(visitor),
        }
    }
}

/// An edit step as replaying it holds it: its nodes on the stack, so that nothing borrows the history while the
/// mutation runs.
enum EditStepOnStack {
    InsertNode {
        node: NodeRef,
        parent: NodeRef,
        reference_child: Option<NodeRef>,
    },
    RemoveNode {
        node: NodeRef,
        parent: Option<NodeRef>,
        old_next_sibling: Option<NodeRef>,
    },
    ReplaceData {
        node: NodeRef,
        offset: usize,
        removed_data: ak::Utf16String,
        inserted_data: ak::Utf16String,
    },
    SplitText {
        node: NodeRef,
        offset: usize,
        new_node: NodeRef,
    },
    SetAttribute {
        element: NodeRef,
        local_name: ak::Utf16FlyString,
        old_value: Option<ak::Utf16String>,
        new_value: Option<ak::Utf16String>,
    },
}

impl EditStep {
    fn on_stack(&self) -> EditStepOnStack {
        match self {
            EditStep::InsertNode {
                node,
                parent,
                reference_child,
            } => EditStepOnStack::InsertNode {
                node: node.node(),
                parent: parent.node(),
                reference_child: reference_child.get(),
            },
            EditStep::RemoveNode {
                node,
                parent,
                old_next_sibling,
            } => EditStepOnStack::RemoveNode {
                node: node.node(),
                parent: parent.get(),
                old_next_sibling: old_next_sibling.get(),
            },
            EditStep::ReplaceData {
                node,
                offset,
                removed_data,
                inserted_data,
            } => EditStepOnStack::ReplaceData {
                node: node.node(),
                offset: *offset,
                removed_data: removed_data.clone(),
                inserted_data: inserted_data.clone(),
            },
            EditStep::SplitText { node, offset, new_node } => EditStepOnStack::SplitText {
                node: node.node(),
                offset: *offset,
                new_node: new_node.node(),
            },
            EditStep::SetAttribute {
                element,
                local_name,
                old_value,
                new_value,
            } => EditStepOnStack::SetAttribute {
                element: element.node(),
                local_name: local_name.clone(),
                old_value: old_value.clone(),
                new_value: new_value.clone(),
            },
        }
    }

    /// Whether this step removed a node from the document that the rest of its editing action did not put back. Used
    /// to end typing coalescence, since Blink closes an open typing unit when a node near the selection is removed.
    fn is_lasting_node_removal(&self) -> bool {
        let EditStep::RemoveNode { node, .. } = self else {
            return false;
        };
        // INTEROP: Removing an exhausted text run does not interrupt a sequence of typed backspaces in Chromium.
        let node = node.node();
        node.parent().is_none() && !node.class_id().is_a(NodeClassId::Text)
    }
}

/// Whether `node` is a DocumentFragment node.
fn is_document_fragment(node: NodeRef) -> bool {
    node.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE
}

/// The text control whose value the text node `node` backs, if any. A text node backing a text control mirrors the
/// control's value; its text must be replaced through the control so the value, its sanitization, and the control's
/// bookkeeping stay coherent. Other engines do not need this distinction since their text controls edit inner text
/// nodes directly.
fn text_control_owner_of(node: NodeRef) -> Option<NodeRef> {
    let root = node.root();
    if !root.is_shadow_root() {
        return None;
    }
    root.host().filter(text_control::is_text_control)
}

impl EditStepOnStack {
    /// Both return whether the mutation was actually performed; a step declines when scripts have since rearranged the
    /// DOM in a way that makes its replay meaningless.
    fn unapply(self, main_thread: &mut MainThread<'_>) -> bool {
        match self {
            EditStepOnStack::InsertNode { node, .. } => {
                let Some(parent) = node.parent() else {
                    return false;
                };
                if !is_editable_or_editing_host(main_thread, parent) {
                    return false;
                }
                remove(main_thread, node, false);
                true
            }
            EditStepOnStack::RemoveNode {
                node,
                parent,
                old_next_sibling,
            } => {
                let Some(parent) = parent else {
                    return false;
                };
                if !is_editable_or_editing_host(main_thread, parent) {
                    return false;
                }
                let reference_child = old_next_sibling.filter(|sibling| sibling.parent() == Some(parent));
                if ensure_pre_insert_validity_of(main_thread, node, parent, reference_child, ChildrenToExclude::Nothing)
                    != PreInsertValidity::Valid
                {
                    return false;
                }
                insert_node(main_thread, node, parent, reference_child);
                true
            }
            EditStepOnStack::ReplaceData {
                node,
                offset,
                removed_data,
                inserted_data,
            } => replay_replace_data(main_thread, node, offset, &inserted_data, &removed_data),
            EditStepOnStack::SplitText { node, new_node, .. } => {
                if !is_editable_or_editing_host(main_thread, node) {
                    return false;
                }
                let length = node.read(main_thread).data().units().len();
                let new_data = new_node.read(main_thread).data().to_utf16_string();
                character_data::replace_data(main_thread, node, length, 0, new_data.as_units(), None);
                if new_node.parent().is_some() {
                    remove(main_thread, new_node, false);
                }
                true
            }
            EditStepOnStack::SetAttribute {
                element,
                local_name,
                old_value,
                ..
            } => {
                set_or_remove_attribute(main_thread, element, &local_name, old_value);
                true
            }
        }
    }

    fn reapply(self, main_thread: &mut MainThread<'_>) -> bool {
        match self {
            EditStepOnStack::InsertNode {
                node,
                parent,
                reference_child,
            } => {
                if !is_editable_or_editing_host(main_thread, parent) {
                    return false;
                }
                if reference_child.is_some_and(|child| child.parent() != Some(parent)) {
                    return false;
                }
                if ensure_pre_insert_validity_of(main_thread, node, parent, reference_child, ChildrenToExclude::Nothing)
                    != PreInsertValidity::Valid
                {
                    return false;
                }
                insert_node(main_thread, node, parent, reference_child);
                true
            }
            EditStepOnStack::RemoveNode { node, .. } => {
                let Some(parent) = node.parent() else {
                    return false;
                };
                if !is_editable_or_editing_host(main_thread, parent) {
                    return false;
                }
                remove(main_thread, node, false);
                true
            }
            EditStepOnStack::ReplaceData {
                node,
                offset,
                removed_data,
                inserted_data,
            } => replay_replace_data(main_thread, node, offset, &removed_data, &inserted_data),
            EditStepOnStack::SplitText { node, offset, new_node } => {
                if !is_editable_or_editing_host(main_thread, node) {
                    return false;
                }
                let Some(parent) = node.parent() else {
                    return false;
                };
                let length = node.read(main_thread).data().units().len();
                if offset > length {
                    return false;
                }
                character_data::replace_data(
                    main_thread,
                    node,
                    offset,
                    length - offset,
                    Utf16StringUnits::Ascii(&[]),
                    None,
                );
                insert_node(main_thread, new_node, parent, node.next_sibling());
                true
            }
            EditStepOnStack::SetAttribute {
                element,
                local_name,
                new_value,
                ..
            } => {
                set_or_remove_attribute(main_thread, element, &local_name, new_value);
                true
            }
        }
    }
}

/// Replays a replacement of `from` by `to` at `offset` in the data of `node`.
fn replay_replace_data(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    offset: usize,
    from: &ak::Utf16String,
    to: &ak::Utf16String,
) -> bool {
    let control = text_control_owner_of(node);
    if control.is_none() && !is_editable_or_editing_host(main_thread, node) {
        return false;
    }

    // NB: Scripts may have rewritten the text since this step ran; leave it alone unless the recorded text is still
    //     where this step left it, since splicing at the recorded offsets would garble the rewritten content.
    let current_data = match control {
        Some(control) => text_control::relevant_value(main_thread, control),
        None => node.read(main_thread).data().to_utf16_string(),
    };
    let length = from.length_in_code_units();
    if offset + length > current_data.length_in_code_units() {
        return false;
    }
    if !units_equal(
        units_slice(current_data.as_units(), offset, offset + length),
        from.as_units(),
    ) {
        return false;
    }

    let Some(control) = control else {
        return character_data::replace_data(main_thread, node, offset, length, to.as_units(), None);
    };

    // NB: Replaying an edit moves the cursor because the value changed, as the edit did, so it fires no select event.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the offsets fit the value, whose offsets are 32 bits wide"
    )]
    let replaced = text_control::set_range_text(
        main_thread,
        control,
        to,
        offset as u32,
        (offset + length) as u32,
        SelectionMode::Preserve,
        SelectionSource::ValueChange,
    );
    assert!(replaced.is_ok(), "the replaced range is ordered");
    // NB: History edits also create a pending change, while its input event is dispatched once by the history.
    if control.class_id().is_a(NodeClassId::HTMLTextAreaElement) {
        hooks::text_area_record_user_edit(main_thread, control, &current_data);
    }
    true
}

/// Sets the attribute `local_name` of `element` in no namespace to `value`, or removes it where `value` is none.
fn set_or_remove_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_name: &ak::Utf16FlyString,
    value: Option<ak::Utf16String>,
) {
    match value {
        Some(value) => {
            crate::dom::attributes::set_an_attribute_value(
                main_thread,
                element,
                local_name.raw_identity(),
                value,
                0,
                0,
            );
        }
        None => {
            // SAFETY: The name lives for the call.
            let name = unsafe { BorrowedString::from_raw(local_name.raw_identity()) };
            crate::dom::attributes::remove_an_attribute_by_name(main_thread, element, name);
        }
    }
}

/// Inserts `node`, which is no DocumentFragment, into `parent` before `child`, as Node::insert_before() does.
fn insert_node(main_thread: &mut MainThread<'_>, node: NodeRef, parent: NodeRef, child: Option<NodeRef>) {
    insert(main_thread, node, &[node], parent, child, false);
}

/// One user-level editing action: the ordered list of reversible edit steps it performed, and the selections to restore
/// when moving through history. Undoing a step unapplies its edit steps in reverse order and restores the starting
/// selection; redoing reapplies them in order and restores the ending selection.
struct UndoStep {
    /// The number that tells this step apart from every other one of its history.
    id: u64,
    editing_host: HeldNode,
    category: UndoStepCategory,
    last_merged_category: UndoStepCategory,
    // INTEROP: Chromium's text controls end a typing unit one character into a new line (their internal editor removes
    //          a placeholder br there); the recording site sets this after a line break so the next merged action
    //          closes the unit.
    closes_after_next_merge: bool,
    edit_steps: Vec<EditStep>,
    starting_selection: SelectionSnapshot,
    ending_selection: SelectionSnapshot,
}

// SAFETY: Visits the nodes of the step, in memory the document owns.
unsafe impl Trace for UndoStep {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.editing_host.trace(visitor);
        for edit_step in &self.edit_steps {
            edit_step.trace(visitor);
        }
        self.starting_selection.trace(visitor);
        self.ending_selection.trace(visitor);
    }
}

impl UndoStep {
    fn editing_host(&self) -> NodeRef {
        self.editing_host.node()
    }

    // INTEROP: Chromium's typing coalescence: an insertion (typing, line breaks, paragraph breaks) joins any open unit,
    //          while a deletion only joins an open unit whose most recent action was the same kind of deletion.
    //          Switching from typing to Backspace starts a new unit, but typing right after a run of deletions extends
    //          that run's unit.
    fn accepts_merge_of(&self, category: UndoStepCategory) -> bool {
        match category {
            UndoStepCategory::Insertion => true,
            UndoStepCategory::BackwardDeletion => self.last_merged_category == UndoStepCategory::BackwardDeletion,
            UndoStepCategory::ForwardDeletion => self.last_merged_category == UndoStepCategory::ForwardDeletion,
            UndoStepCategory::Other => false,
        }
    }

    fn merge(&mut self, other: UndoStep) {
        self.edit_steps.extend(other.edit_steps);
        self.ending_selection = other.ending_selection;
        self.last_merged_category = other.category;
        self.closes_after_next_merge = other.closes_after_next_merge;

        // INTEROP: Chromium makes undoing a run of backspaces select everything that was deleted: the starting
        //          selection keeps its anchor at the caret before the first backspace and moves its focus to the caret
        //          after the most recent one.
        if other.category == UndoStepCategory::BackwardDeletion && self.ending_selection.is_collapsed() {
            if self.starting_selection.text_control.get().is_some() {
                self.starting_selection.text_control_start = self.ending_selection.text_control_start;
            } else {
                // INTEROP: If backspacing exhausted the original text node, undo anchors the restored selection in the
                //          following deletion's text run, rather than in the detached whitespace node.
                if self
                    .starting_selection
                    .anchor_node
                    .get()
                    .is_some_and(|anchor| anchor.parent().is_none())
                {
                    self.starting_selection.anchor_node = other.starting_selection.anchor_node.clone();
                    self.starting_selection.anchor_offset = other.starting_selection.anchor_offset;
                }
                self.starting_selection.focus_node = self.ending_selection.focus_node.clone();
                self.starting_selection.focus_offset = self.ending_selection.focus_offset;
            }
        }
    }

    fn finalize_starting_selection(&mut self) {
        if !self.starting_selection.is_collapsed() {
            return;
        }

        // INTEROP: Chromium expands a collapsed selection to the content a deletion is about to remove before deleting
        //          it, and undo restores that expanded selection. Reproduce the effect from the recorded steps: a
        //          backward deletion keeps its anchor at the original caret with the focus at the caret after
        //          deleting, and a forward deletion selects the first removed run of text.
        if self.category == UndoStepCategory::BackwardDeletion {
            if !self.ending_selection.is_collapsed() {
                return;
            }
            if self.starting_selection.text_control.get().is_some() {
                self.starting_selection.text_control_start = self.ending_selection.text_control_start;
            } else if self.ending_selection.focus_node.get().is_some() {
                self.starting_selection.focus_node = self.ending_selection.focus_node.clone();
                self.starting_selection.focus_offset = self.ending_selection.focus_offset;
            }
            return;
        }
        if self.category != UndoStepCategory::ForwardDeletion {
            return;
        }
        let Some(EditStep::ReplaceData {
            node,
            offset,
            removed_data,
            ..
        }) = self.edit_steps.first()
        else {
            return;
        };
        if removed_data.is_empty() {
            return;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "offsets into the data of a node are 32 bits wide"
        )]
        let (start, end) = (*offset as u32, (offset + removed_data.length_in_code_units()) as u32);
        if self.starting_selection.text_control.get().is_some() {
            self.starting_selection.text_control_start = start;
            self.starting_selection.text_control_end = end;
            return;
        }
        self.starting_selection.anchor_node = node.clone();
        self.starting_selection.anchor_offset = start;
        self.starting_selection.focus_node = node.clone();
        self.starting_selection.focus_offset = end;
    }

    // INTEROP: Chromium ends an open typing unit when a node near the selection is removed, e.g. when typing into a
    //          fresh paragraph removes its placeholder br. A node removal that was part of moving the node elsewhere
    //          does not count; only removals whose node is still detached when the step finishes do.
    fn performed_lasting_node_removal(&self) -> bool {
        self.edit_steps.iter().any(EditStep::is_lasting_node_removal)
    }
}

/// The state of a history, which only the methods of EditingHistory borrow, and never across a DOM mutation, a
/// selection change or a call into C++.
struct HistoryState {
    /// The undo step for the editing command currently executing, if any. DOM mutations made through the proxy
    /// functions are recorded onto this step.
    undo_step_being_recorded: Option<Box<UndoStep>>,
    /// The steps that undo or redo are replaying, which the history holds, and so traces, until they go on the other
    /// stack or are dropped. The last is that of the innermost undo or redo: restoring the selection of a step can run
    /// script, which can undo or redo another step before the outer one goes on its stack, as it could in C++.
    undo_steps_being_applied: Vec<UndoStep>,
    /// The id of the step that later actions may coalesce into, while it is the last step of the undo stack.
    open_step: Option<u64>,
    undo_stack: VecDeque<Box<UndoStep>>,
    redo_stack: Vec<UndoStep>,
    next_step_id: u64,
    applying_history_step: bool,
    last_notified_can_undo: bool,
    last_notified_can_redo: bool,
    proxy_mutation_depth: u32,
    /// The internal ranges of editing algorithms that moving a node while preserving ranges preserves, as it does the
    /// active range, while they are registered.
    mutation_tracked_ranges: Vec<WrappableMember>,
}

// SAFETY: Visits the nodes of the steps and the tracked ranges, in memory the document owns.
unsafe impl Trace for HistoryState {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let steps = self
            .undo_step_being_recorded
            .iter()
            .chain(self.undo_stack.iter())
            .map(|step| &**step)
            .chain(self.undo_steps_being_applied.iter())
            .chain(self.redo_stack.iter());
        for step in steps {
            step.trace(visitor);
        }
        for range in &self.mutation_tracked_ranges {
            range.trace(visitor);
        }
    }
}

impl HistoryState {
    fn prune_steps_for_disconnected_hosts(&mut self) {
        // INTEROP: Blink erases the undo steps owned by a root editable element when it is removed from the document
        //          (except in designMode documents, where the host may well be reinserted). We prune lazily whenever
        //          the stacks are consulted instead, which is observably equivalent for command state queries and for
        //          undo/redo themselves, and preserves the history when a host is briefly detached and reinserted.
        self.undo_stack.retain(|step| step.editing_host().is_connected());
        self.redo_stack.retain(|step| step.editing_host().is_connected());
    }

    fn can_undo(&mut self) -> bool {
        self.prune_steps_for_disconnected_hosts();
        !self.undo_stack.is_empty()
    }

    fn can_redo(&mut self) -> bool {
        self.prune_steps_for_disconnected_hosts();
        !self.redo_stack.is_empty()
    }
}

/// Per-document history of user editing actions, shared by all editing hosts in the document. Modeled on the undo
/// stacks in Blink and Gecko: each entry is an UndoStep that knows how to reverse and replay itself, together with the
/// selections to restore around it. Only mutations performed by editing commands enter the history; script-driven DOM
/// mutation is invisible to it.
pub(crate) struct EditingHistory {
    state: RefCell<HistoryState>,
    /// The state overrides and value overrides of the commands, which only the functions below borrow, and never
    /// across a call that can change them.
    overrides: RefCell<CommandOverrides>,
}

/// The state overrides and value overrides of the inline formatting commands of a document.
/// https://w3c.github.io/editing/docs/execCommand/#state-override
/// https://w3c.github.io/editing/docs/execCommand/#value-override
#[derive(Default)]
struct CommandOverrides {
    /// The state overrides, in the order in which they were last set.
    states: Vec<(Command, bool)>,
    values: Vec<(Command, ak::Utf16String)>,
}

/// The field of a document's core that owns its editing history, allocated the first time it is needed.
#[repr(C)]
pub struct EditingHistoryField {
    history: Cell<*mut c_void>,
}

const _: () = assert!(size_of::<EditingHistoryField>() == 8 && align_of::<EditingHistoryField>() == 8);

impl EditingHistoryField {
    pub(crate) const fn null() -> Self {
        Self {
            history: Cell::new(core::ptr::null_mut()),
        }
    }

    /// The history, if the document has one.
    fn get(&self) -> Option<&EditingHistory> {
        // SAFETY: The field points at a history that only this module allocates, and that lives as long as the
        //         document whose core holds the field.
        unsafe { self.history.get().cast::<EditingHistory>().as_ref() }
    }

    /// Frees the history, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the history after this.
    pub(crate) unsafe fn release(&self) {
        let history = self.history.replace(core::ptr::null_mut());
        if !history.is_null() {
            // SAFETY: The history was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(history.cast::<EditingHistory>()) });
        }
    }
}

// SAFETY: Visits the nodes of the history in place, in the allocation the document owns, which only the methods of
//         EditingHistory grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for EditingHistoryField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(history) = self.get() else {
            return;
        };
        // SAFETY: Tracing runs while the main thread, which alone writes the state, is stopped, and the main thread
        //         never allocates a cell while it borrows the state.
        let state =
            unsafe { history.state.try_borrow_unguarded() }.expect("the history is not borrowed during a collection");
        // SAFETY: The state lives in memory the document owns, see above.
        unsafe { visitor.visit_owned_slots(state) };
    }
}

/// The editing history of `document`, if it has one.
fn history_of(document: &NodeRef) -> Option<&EditingHistory> {
    document.document_core().editing_history().get()
}

/// The editing history of `document`, which is allocated if it has none yet.
fn ensure_history(document: &NodeRef) -> &EditingHistory {
    let core = document.document_core();
    let field = core.editing_history();
    if field.history.get().is_null() {
        let history = Box::new(EditingHistory {
            state: RefCell::new(HistoryState {
                undo_step_being_recorded: None,
                undo_steps_being_applied: Vec::new(),
                open_step: None,
                undo_stack: VecDeque::new(),
                redo_stack: Vec::new(),
                next_step_id: 0,
                applying_history_step: false,
                last_notified_can_undo: false,
                last_notified_can_redo: false,
                proxy_mutation_depth: 0,
                mutation_tracked_ranges: Vec::new(),
            }),
            overrides: RefCell::new(CommandOverrides::default()),
        });
        field.history.set(Box::into_raw(history).cast());
        core.add_flags(DOCUMENT_HAS_EDITING_HISTORY);
    }
    field.get().expect("the history was allocated")
}

/// The selection that an undo step stores for `editing_host`.
fn capture_selection(main_thread: &mut MainThread<'_>, editing_host: NodeRef) -> SelectionSnapshot {
    let mut snapshot = SelectionSnapshot::empty();

    // Text controls have their own selection instead of a document selection.
    if text_control::is_text_control(&editing_host) {
        let core = text_control::text_control_core(&editing_host);
        snapshot.text_control = HeldNode::new(Some(editing_host));
        snapshot.text_control_start = core.selection_start();
        snapshot.text_control_end = core.selection_end();
        snapshot.text_control_direction = core.selection_direction.get();
        return snapshot;
    }

    let document = editing_host.document();
    let Some(selection) = selection_core::get_selection(document) else {
        return snapshot;
    };
    let (Some(mut anchor), Some(mut focus)) = (selection.anchor_point(main_thread), selection.focus_point(main_thread))
    else {
        return snapshot;
    };
    let focus_affinity = selection.focus_affinity();
    if selection.is_collapsed_steps(main_thread) {
        // A collapsed selection can have multiple DOM representations for one rendered caret. Store the canonical
        // visible position in history without moving the live selection: replacement still acts at the exact DOM
        // boundary chosen by script, while undo restores the position Chromium exposes after the edit.
        let downstream = focus_affinity == text_control::TEXT_AFFINITY_DOWNSTREAM;
        let (node, offset) =
            deep_equivalent_for_editing(main_thread, document, (focus.0, focus.1 as usize, downstream));
        let offset = u32::try_from(offset).expect("an offset fits in an unsigned long");
        anchor = (node, offset);
        focus = (node, offset);
    }
    snapshot.anchor_node = HeldNode::new(Some(anchor.0));
    snapshot.anchor_offset = anchor.1;
    snapshot.focus_node = HeldNode::new(Some(focus.0));
    snapshot.focus_offset = focus.1;
    snapshot.focus_affinity = focus_affinity;
    snapshot
}

impl EditingHistory {
    /// Brackets one user editing action: begin_recording() creates the step and captures the starting selection, the
    /// proxy functions add edit steps to it while the action runs, and end_recording() captures the ending selection
    /// and merges or pushes the step. A step that recorded no edit steps leaves no trace.
    fn begin_recording(&self, main_thread: &mut MainThread<'_>, editing_host: NodeRef, category: UndoStepCategory) {
        {
            let mut state = self.state.borrow_mut();
            // NB: Editing commands cannot nest: execCommand() refuses to run recursively, and history application
            //     never records. A nested recording would mean an editing command invoked another one through some new
            //     path without thinking about history bookkeeping.
            assert!(state.undo_step_being_recorded.is_none());
            assert!(!state.applying_history_step);

            let id = state.next_step_id;
            state.next_step_id += 1;
            state.undo_step_being_recorded = Some(Box::new(UndoStep {
                id,
                editing_host: HeldNode::new(Some(editing_host)),
                category,
                last_merged_category: category,
                closes_after_next_merge: false,
                edit_steps: Vec::new(),
                starting_selection: SelectionSnapshot::empty(),
                ending_selection: SelectionSnapshot::empty(),
            }));
        }
        let starting_selection = capture_selection(main_thread, editing_host);
        if let Some(step) = self.state.borrow_mut().undo_step_being_recorded.as_mut() {
            step.starting_selection = starting_selection;
        }
    }

    /// Ends the recording begin_recording() started. It is idempotent, so callers may invoke it from a scope guard as
    /// well as before dispatching their input event.
    fn end_recording(&self, main_thread: &mut MainThread<'_>) {
        let editing_host = {
            let mut state = self.state.borrow_mut();
            let Some(step) = state.undo_step_being_recorded.as_ref() else {
                return;
            };

            // A command that did not modify the DOM leaves no trace in the history.
            if step.edit_steps.is_empty() {
                state.undo_step_being_recorded = None;
                return;
            }
            step.editing_host()
        };

        let ending_selection = capture_selection(main_thread, editing_host);

        {
            let mut state = self.state.borrow_mut();
            let mut step = state
                .undo_step_being_recorded
                .take()
                .expect("nothing ends the recording while its ending selection is captured");
            step.ending_selection = ending_selection;

            // NB: Decide this before merging, since merging moves the edit steps into the open step.
            let closes_coalescing = step.performed_lasting_node_removal();

            let open_step = state.open_step;
            let merges = state.undo_stack.back().is_some_and(|last| {
                open_step == Some(last.id)
                    && last.editing_host == step.editing_host
                    && last.accepts_merge_of(step.category)
            });
            if merges {
                // NB: The redo stack is necessarily empty here: it only fills up through undo, which ends coalescing,
                //     so a merge can never bypass the redo invalidation below.
                let open = state.undo_stack.back_mut().expect("a step merges into the last one");
                let deferred_close = open.closes_after_next_merge;
                open.merge(*step);
                if deferred_close {
                    state.open_step = None;
                }
            } else {
                step.finalize_starting_selection();

                // A new editing action discards everything that was undone.
                state.redo_stack.clear();

                if state.undo_stack.len() >= MAXIMUM_UNDO_STACK_DEPTH {
                    state.undo_stack.pop_front();
                }
                state.open_step = (step.category != UndoStepCategory::Other).then_some(step.id);
                state.undo_stack.push_back(step);
            }

            if closes_coalescing {
                state.open_step = None;
            }
        }

        self.notify_state_if_changed(main_thread, editing_host.document());
    }

    fn is_recording(&self) -> bool {
        self.state.borrow().undo_step_being_recorded.is_some()
    }

    /// Adds `edit_step` to the undo step being recorded, if any.
    fn record(&self, edit_step: EditStep) {
        if let Some(step) = self.state.borrow_mut().undo_step_being_recorded.as_mut() {
            step.edit_steps.push(edit_step);
        }
    }

    fn notify_dom_mutation(&self) {
        let state = self.state.borrow();
        if state.undo_step_being_recorded.is_none() || state.proxy_mutation_depth > 0 || state.applying_history_step {
            return;
        }
        ak::dbgln!(
            "Editing: DOM mutated during a recorded editing command without going through the Editing proxy; this mutation will not be undoable!"
        );
    }

    /// Called whenever the document selection changes; ends typing coalescence unless the change came from an editing
    /// command or from history application itself.
    fn selection_changed(&self, main_thread: &mut MainThread<'_>) {
        // Selection changes performed by the recorded command itself or by history application do not end coalescence;
        // everything else (caret movement, clicks, script) does.
        let deletion_being_recorded = {
            let state = self.state.borrow();
            state.undo_step_being_recorded.as_ref().and_then(|step| {
                let is_deletion = matches!(
                    step.category,
                    UndoStepCategory::BackwardDeletion | UndoStepCategory::ForwardDeletion
                );
                (state.proxy_mutation_depth == 0 && is_deletion && step.starting_selection.is_collapsed())
                    .then(|| (step.editing_host(), step.category))
            })
        };
        if let Some((editing_host, category)) = deletion_being_recorded {
            // INTEROP: Record the range selected by a delete command before it removes content. Reconstructing this
            //          from the ending caret loses the image boundary when deletion also removes an inline wrapper.
            let mut selected_content = capture_selection(main_thread, editing_host);
            if !selected_content.is_collapsed() {
                if category == UndoStepCategory::BackwardDeletion
                    && let (Some(anchor), Some(focus)) =
                        (selected_content.anchor_node.get(), selected_content.focus_node.get())
                    && position_of_boundary_point(
                        (anchor.read(main_thread), selected_content.anchor_offset),
                        (focus.read(main_thread), selected_content.focus_offset),
                    ) == RelativeBoundaryPointPosition::Before
                {
                    core::mem::swap(&mut selected_content.anchor_node, &mut selected_content.focus_node);
                    core::mem::swap(&mut selected_content.anchor_offset, &mut selected_content.focus_offset);
                }
                if let Some(step) = self.state.borrow_mut().undo_step_being_recorded.as_mut() {
                    step.starting_selection = selected_content;
                }
            }
        }
        let mut state = self.state.borrow_mut();
        if state.undo_step_being_recorded.is_some() || state.applying_history_step {
            return;
        }
        state.open_step = None;
    }

    /// The editing host of the next step to undo or redo, if any.
    fn next_step_editing_host(&self, action: HistoryAction) -> Option<NodeRef> {
        let mut state = self.state.borrow_mut();
        state.prune_steps_for_disconnected_hosts();
        match action {
            HistoryAction::Undo => state.undo_stack.back().map(|step| step.editing_host()),
            HistoryAction::Redo => state.redo_stack.last().map(|step| step.editing_host()),
        }
    }

    /// Undoes or redoes the next step, answering whether there was one to apply.
    fn apply(&self, main_thread: &mut MainThread<'_>, document: NodeRef, action: HistoryAction) -> bool {
        let edit_step_count = {
            let mut state = self.state.borrow_mut();
            if state.applying_history_step || state.undo_step_being_recorded.is_some() {
                return false;
            }
            let has_step = match action {
                HistoryAction::Undo => state.can_undo(),
                HistoryAction::Redo => state.can_redo(),
            };
            if !has_step {
                return false;
            }

            state.open_step = None;
            let step = match action {
                HistoryAction::Undo => state.undo_stack.pop_back().map(|step| *step),
                HistoryAction::Redo => state.redo_stack.pop(),
            };
            let step = step.expect("the stack has a step");
            let count = step.edit_steps.len();
            state.undo_steps_being_applied.push(step);
            state.applying_history_step = true;
            count
        };

        let performed_any_mutation = match action {
            HistoryAction::Undo => self.unapply_step_being_applied(main_thread, edit_step_count),
            HistoryAction::Redo => self.reapply_step_being_applied(main_thread, edit_step_count),
        };

        let snapshot = {
            let mut state = self.state.borrow_mut();
            state.applying_history_step = false;
            let step = state
                .undo_steps_being_applied
                .last()
                .expect("the history holds the step it applies");
            match action {
                HistoryAction::Undo => step.starting_selection.clone(),
                HistoryAction::Redo => step.ending_selection.clone(),
            }
        };
        restore_selection(main_thread, document, &snapshot);

        let editing_host = {
            let mut state = self.state.borrow_mut();
            // NB: An undo or redo that a listener ran as the selection was restored took its own step off the stack of
            //     steps being applied again before it returned, so the last step is this one.
            let Some(step) = state.undo_steps_being_applied.pop() else {
                return true;
            };
            let editing_host = step.editing_host();

            // NB: A step that could not perform anything was invalidated by script mutation after it was recorded;
            //     replaying it in the other direction would garble content, so drop it.
            if performed_any_mutation {
                match action {
                    HistoryAction::Undo => state.redo_stack.push(step),
                    HistoryAction::Redo => state.undo_stack.push_back(Box::new(step)),
                }
            }
            editing_host
        };

        self.notify_state_if_changed(main_thread, document);
        hooks::dispatch_history_input_event(main_thread, editing_host, action, false);
        true
    }

    /// The edit step at `index` of the step being applied, to replay.
    fn edit_step_being_applied(&self, index: usize) -> EditStepOnStack {
        let state = self.state.borrow();
        let step = state
            .undo_steps_being_applied
            .last()
            .expect("the history holds the step it applies");
        step.edit_steps[index].on_stack()
    }

    // A step replays all of its edit steps or none of them. Script mutations since the step was recorded can invalidate
    // individual edit steps, and replaying only the surviving subset would garble whatever content the script
    // produced. When an edit step refuses to replay, the edit steps already replayed are rolled back (they are
    // reversible, and their preconditions were just reestablished), and the step reports that it performed nothing so
    // the caller drops it.
    fn unapply_step_being_applied(&self, main_thread: &mut MainThread<'_>, count: usize) -> bool {
        for index in (0..count).rev() {
            if self.edit_step_being_applied(index).unapply(main_thread) {
                continue;
            }
            for redo_index in index + 1..count {
                self.edit_step_being_applied(redo_index).reapply(main_thread);
            }
            return false;
        }
        count != 0
    }

    fn reapply_step_being_applied(&self, main_thread: &mut MainThread<'_>, count: usize) -> bool {
        for index in 0..count {
            if self.edit_step_being_applied(index).reapply(main_thread) {
                continue;
            }
            for undo_index in (0..index).rev() {
                self.edit_step_being_applied(undo_index).unapply(main_thread);
            }
            return false;
        }
        count != 0
    }

    /// Tells the UI whether undo and redo are available, e.g. for enabling menu items.
    fn notify_state_if_changed(&self, main_thread: &mut MainThread<'_>, document: NodeRef) {
        let (can_undo, can_redo) = {
            let mut state = self.state.borrow_mut();
            let can_undo = state.can_undo();
            let can_redo = state.can_redo();
            if can_undo == state.last_notified_can_undo && can_redo == state.last_notified_can_redo {
                return;
            }
            state.last_notified_can_undo = can_undo;
            state.last_notified_can_redo = can_redo;
            (can_undo, can_redo)
        };
        hooks::editing_history_state_changed(main_thread, document, can_undo, can_redo);
    }

    /// Forgets the undo and redo steps of an editing host, e.g. when a script sets the value of a text control.
    fn forget_steps_for(&self, main_thread: &mut MainThread<'_>, editing_host: NodeRef) {
        {
            let mut state = self.state.borrow_mut();
            let held_host = HeldNode::new(Some(editing_host));
            let open_step = state.open_step;
            if state
                .undo_stack
                .iter()
                .any(|step| Some(step.id) == open_step && step.editing_host == held_host)
            {
                state.open_step = None;
            }
            state.undo_stack.retain(|step| step.editing_host != held_host);
            state.redo_stack.retain(|step| step.editing_host != held_host);
        }
        self.notify_state_if_changed(main_thread, editing_host.document());
    }
}

/// Restores the selection `snapshot` holds, where it is still meaningful.
fn restore_selection(main_thread: &mut MainThread<'_>, document: NodeRef, snapshot: &SelectionSnapshot) {
    // Text controls have their own selection instead of a document selection.
    if let Some(control) = snapshot.text_control.get() {
        if !control.is_connected() || control.document() != document {
            return;
        }
        text_control::set_the_selection_range(
            main_thread,
            control,
            Some(snapshot.text_control_start),
            Some(snapshot.text_control_end),
            snapshot.text_control_direction,
            SelectionSource::Dom,
        );
        return;
    }

    // NB: Scripts may have removed or moved the captured endpoints since the step was recorded; leave the selection
    //     alone if they are no longer valid, like Blink does.
    let (Some(anchor), Some(focus)) = (snapshot.anchor_node.get(), snapshot.focus_node.get()) else {
        return;
    };
    if !anchor.is_connected() || !focus.is_connected() {
        return;
    }
    if anchor.document() != document || focus.document() != document {
        return;
    }
    if snapshot.anchor_offset as usize > anchor.read(main_thread).length()
        || snapshot.focus_offset as usize > focus.read(main_thread).length()
    {
        return;
    }
    let Some(selection) = selection_core::get_selection(document) else {
        return;
    };
    // NB: The boundary points are valid, so this throws nothing.
    let _ = selection.set_base_and_extent(
        main_thread,
        (anchor, snapshot.anchor_offset),
        (focus, snapshot.focus_offset),
    );
    selection.set_focus_affinity(snapshot.focus_affinity);
}

/// Marks the mutations of the proxy functions, so that the DOM mutation notifications and selection changes they cause
/// are known to come from a recorded editing command.
struct ProxyMutationScope<'a> {
    history: Option<&'a EditingHistory>,
}

impl<'a> ProxyMutationScope<'a> {
    fn new(document: &'a NodeRef) -> Self {
        let history = history_of(document);
        if let Some(history) = history {
            history.state.borrow_mut().proxy_mutation_depth += 1;
        }
        Self { history }
    }
}

impl Drop for ProxyMutationScope<'_> {
    fn drop(&mut self) {
        if let Some(history) = self.history {
            history.state.borrow_mut().proxy_mutation_depth -= 1;
        }
    }
}

/// The history of `document` if it records an editing command right now.
fn recording_history(document: &NodeRef) -> Option<&EditingHistory> {
    history_of(document).filter(|history| history.is_recording())
}

// The proxy for the DOM mutations performed by editing command implementations. Each function performs the same
// mutation as the corresponding DOM API, but does so through a reversible edit step which is recorded on the document's
// editing history whenever a user editing command is being executed (Document::exec_command() opens that recording
// around each command action). Editing code must mutate the DOM through these functions and never through the raw DOM
// APIs, or the mutation silently escapes undo; the history diagnoses such bypasses at runtime. Script-driven DOM
// mutation never passes through here and therefore never enters the history. Moving an already-parented node records
// its removal first, so undo restores it to where it came from, and inserting a DocumentFragment records its children
// individually, like the DOM insertion algorithm.

/// Inserts `node` into `parent` before `child`, as Node::insert_before() does.
pub(crate) fn insert_node_before(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    child: Option<NodeRef>,
) {
    // Inserting a DocumentFragment inserts its children instead, like the DOM insertion algorithm.
    if is_document_fragment(node) {
        with_rooted_nodes(main_thread, |main_thread, children| {
            let mut fragment_child = node.first_child();
            while let Some(current) = fragment_child {
                children.push(current);
                fragment_child = current.next_sibling();
            }
            for index in 0..children.len() {
                insert_node_before(main_thread, children.get(index), parent, child);
            }
        });
        return;
    }

    let document = parent.document();
    let history = recording_history(&document);
    let _proxy_scope = ProxyMutationScope::new(&document);

    // NB: Moving a node records its removal first, so that undo can put it back where it came from. Children of a
    //     DocumentFragment are staging nodes, however: undo only removes them from the edited document, and redo
    //     inserts them again. Recording their temporary fragment parent would make the undo step depend on a
    //     non-editable, detached node.
    if let Some(old_parent) = node.parent()
        && !is_document_fragment(old_parent)
    {
        let old_next_sibling = node.next_sibling();
        remove(main_thread, node, false);
        if let Some(history) = history {
            history.record(EditStep::RemoveNode {
                node: HeldNode::new(Some(node)),
                parent: HeldNode::new(Some(old_parent)),
                old_next_sibling: HeldNode::new(old_next_sibling),
            });
        }
    }

    insert_node(main_thread, node, parent, child);
    if let Some(history) = history {
        history.record(EditStep::InsertNode {
            node: HeldNode::new(Some(node)),
            parent: HeldNode::new(Some(parent)),
            reference_child: HeldNode::new(child),
        });
    }
}

/// Removes `node` from its parent, if it has one, as Node::remove() does.
pub(crate) fn remove_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let document = node.document();
    let history = recording_history(&document);
    let _proxy_scope = ProxyMutationScope::new(&document);
    let parent = node.parent();
    let old_next_sibling = node.next_sibling();
    if parent.is_some() {
        remove(main_thread, node, false);
    }
    if let Some(history) = history {
        history.record(EditStep::RemoveNode {
            node: HeldNode::new(Some(node)),
            parent: HeldNode::new(parent),
            old_next_sibling: HeldNode::new(old_next_sibling),
        });
    }
}

/// Replaces `count` code units at `offset` of the data of the CharacterData node `node` with `data`, as replaceData()
/// does. Answers false where it throws an "IndexSizeError" DOMException.
pub(crate) fn replace_data(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    offset: usize,
    count: usize,
    data: Utf16StringUnits<'_>,
) -> bool {
    // Clamp count the same way replacing data does, so the recorded removed substring matches what the mutation
    // actually removes.
    let length = node.read(main_thread).data().units().len();
    if offset > length {
        return false;
    }
    let count = count.min(length - offset);

    let document = node.document();
    let history = recording_history(&document);
    let removed_data = history
        .is_some()
        .then(|| character_data::substring_of_data(node.read(main_thread).data(), offset, count));

    let _proxy_scope = ProxyMutationScope::new(&document);
    if !character_data::replace_data(main_thread, node, offset, count, data, None) {
        return false;
    }
    if let (Some(history), Some(removed_data)) = (history, removed_data)
        && !units_equal(removed_data.as_units(), data)
    {
        history.record(EditStep::ReplaceData {
            node: HeldNode::new(Some(node)),
            offset,
            removed_data,
            inserted_data: string_of_units(data),
        });
    }
    true
}

/// Inserts `data` at `offset` into the data of the CharacterData node `node`, which must be at most its length, see
/// replace_data().
pub(crate) fn insert_data(main_thread: &mut MainThread<'_>, node: NodeRef, offset: usize, data: &[u16]) {
    assert!(replace_data(
        main_thread,
        node,
        offset,
        0,
        Utf16StringUnits::Utf16(data)
    ));
}

/// Deletes `count` code units at `offset` from the data of the CharacterData node `node`, which must be at most its
/// length, see replace_data().
pub(crate) fn delete_data(main_thread: &mut MainThread<'_>, node: NodeRef, offset: usize, count: usize) {
    assert!(replace_data(
        main_thread,
        node,
        offset,
        count,
        Utf16StringUnits::Ascii(&[])
    ));
}

/// A string with the code units `units`.
pub(crate) fn string_of_units(units: Utf16StringUnits<'_>) -> ak::Utf16String {
    match units {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => ak::Utf16String::from_latin1(bytes),
        Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(units),
    }
}

/// Splits the Text node `node` at `offset`, as splitText() does, and answers the new node, or none where it throws an
/// "IndexSizeError" DOMException.
pub(crate) fn split_text(main_thread: &mut MainThread<'_>, node: NodeRef, offset: usize) -> Option<NodeRef> {
    if offset > node.read(main_thread).data().units().len() {
        return None;
    }
    let document = node.document();
    let history = recording_history(&document);
    let _proxy_scope = ProxyMutationScope::new(&document);
    let new_node = character_data::split_text_after_checking_offset(main_thread, node, offset)?;
    if let Some(history) = history {
        history.record(EditStep::SplitText {
            node: HeldNode::new(Some(node)),
            offset,
            new_node: HeldNode::new(Some(new_node)),
        });
    }
    Some(new_node)
}

/// Sets the attribute `local_name` of `element` in no namespace to `value`.
pub(crate) fn set_attribute_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_name: &ak::Utf16FlyString,
    value: ak::Utf16String,
) {
    let document = element.document();
    let history = recording_history(&document);
    let _proxy_scope = ProxyMutationScope::new(&document);
    let old_value = if history.is_some() {
        attribute_value(main_thread, element, local_name)
    } else {
        None
    };
    set_or_remove_attribute(main_thread, element, local_name, Some(value.clone()));
    if let Some(history) = history {
        history.record(EditStep::SetAttribute {
            element: HeldNode::new(Some(element)),
            local_name: local_name.clone(),
            old_value,
            new_value: Some(value),
        });
    }
}

/// Removes the attribute `name` of `element`, if it has one.
pub(crate) fn remove_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, name: &ak::Utf16FlyString) {
    let Some(old_value) = attribute_value(main_thread, element, name) else {
        return;
    };
    let document = element.document();
    let history = recording_history(&document);
    let _proxy_scope = ProxyMutationScope::new(&document);
    set_or_remove_attribute(main_thread, element, name, None);
    if let Some(history) = history {
        history.record(EditStep::SetAttribute {
            element: HeldNode::new(Some(element)),
            local_name: name.clone(),
            old_value: Some(old_value),
            new_value: None,
        });
    }
}

/// The value of the attribute of `element` whose qualified name is `name`, if it has one.
fn attribute_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &ak::Utf16FlyString,
) -> Option<ak::Utf16String> {
    // SAFETY: The name lives for the call.
    let qualified_name = unsafe { BorrowedString::from_raw(name.raw_identity()) };
    let index = crate::dom::attributes::get_an_attribute_by_name(main_thread, element, qualified_name)?;
    Some(crate::dom::attributes::attribute_value_at(element, index))
}

/// Removes the attribute `name` of `element`, a clone that is not in the tree yet, as staging content: the eventual
/// insertion of the completed clone records its state whole.
pub(crate) fn remove_staging_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, name: &ak::Utf16FlyString) {
    let document = element.document();
    let _proxy_scope = ProxyMutationScope::new(&document);
    set_or_remove_attribute(main_thread, element, name, None);
}

/// A shallow clone of `node`, as detached staging content. Its construction is no unrecorded edit: the eventual
/// insertion of the completed clone still goes through the proxy, and is therefore fully reversible.
pub(crate) fn clone_node(main_thread: &mut MainThread<'_>, node: NodeRef) -> NodeRef {
    let document = node.document();
    let _proxy_scope = ProxyMutationScope::new(&document);
    with_rooted_nodes(main_thread, |main_thread, copies| {
        // NB: Cloning a single node runs no constructors of custom elements, so it cannot throw.
        let mut exception = HookException::new();
        let mut cloning = Cloning::new(&mut exception, document);
        let copy = clone_a_node(main_thread, &mut cloning, node, false, None, false, copies);
        copy.ok().expect("cloning a single node does not throw")
    })
}

/// AD-HOC: Equivalent of inserting `node` into `range` that performs its mutations through reversible edit steps.
///         Answers false where it throws.
///         https://dom.spec.whatwg.org/#concept-range-insert
pub(crate) fn insert_node_into_range(main_thread: &mut MainThread<'_>, range: &RangeCell, node: NodeRef) -> bool {
    let ((start_node, start_offset), _) = crate::dom::range::range_boundary_points(main_thread, range);
    let start_container = NodeRef::from(start_node);
    let is_text = start_container.class_id().is_a(NodeClassId::Text);

    // 1. If range's start node is a ProcessingInstruction or Comment node, is a Text node whose parent is null, or is
    //    node, then throw a "HierarchyRequestError" DOMException.
    if matches!(
        start_container.node_type(),
        NodeType::PROCESSING_INSTRUCTION_NODE | NodeType::COMMENT_NODE
    ) || (is_text && start_container.parent().is_none())
        || start_container == node
    {
        return false;
    }

    // 2. Let referenceNode be null.
    // 3. If range's start node is a Text node, set referenceNode to that Text node.
    // 4. Otherwise, set referenceNode to the child of start node whose index is start offset, and null if there is no
    //    such child.
    let mut reference_node = if is_text {
        Some(start_container)
    } else {
        core::iter::successors(start_container.first_child(), |child| child.next_sibling()).nth(start_offset as usize)
    };

    // 5. Let parent be range's start node if referenceNode is null, and referenceNode's parent otherwise.
    let Some(parent) = (match reference_node {
        None => Some(start_container),
        Some(reference_node) => reference_node.parent(),
    }) else {
        return false;
    };

    // 6. Ensure pre-insert validity given node, parent, referenceNode, and « ».
    if ensure_pre_insert_validity_of(main_thread, node, parent, reference_node, ChildrenToExclude::Nothing)
        != PreInsertValidity::Valid
    {
        return false;
    }

    // 7. If range's start node is a Text node, set referenceNode to the result of splitting it with offset range's
    //    start offset.
    if is_text {
        let Some(new_node) = split_text(main_thread, start_container, start_offset as usize) else {
            return false;
        };
        reference_node = Some(new_node);
    }

    // 8. If node is referenceNode, set referenceNode to its next sibling.
    if reference_node == Some(node) {
        reference_node = node.next_sibling();
    }

    // 9. If node's parent is non-null, then remove node.
    if node.parent().is_some() {
        remove_node(main_thread, node);
    }

    // 10. Let newOffset be parent's length if referenceNode is null, and referenceNode's index otherwise.
    let mut new_offset = match reference_node {
        None => parent.read(main_thread).length(),
        Some(reference_node) => reference_node.read(main_thread).index(),
    };

    // 11. Increase newOffset by node's length if node is a DocumentFragment node, and one otherwise.
    new_offset += if is_document_fragment(node) {
        node.read(main_thread).length()
    } else {
        1
    };

    // 12. Pre-insert node into parent before referenceNode.
    if ensure_pre_insert_validity_of(main_thread, node, parent, reference_node, ChildrenToExclude::Nothing)
        != PreInsertValidity::Valid
    {
        return false;
    }
    insert_node_before(main_thread, node, parent, reference_node);

    // 13. If range is collapsed, then set range's end to (parent, newOffset).
    let ((start_node, start_offset), (end_node, end_offset)) =
        crate::dom::range::range_boundary_points(main_thread, range);
    if start_node == end_node && start_offset == end_offset {
        #[expect(clippy::cast_possible_truncation, reason = "offsets into a node are 32 bits wide")]
        let exception = crate::dom::range::set_the_start_or_end(
            main_thread,
            range.core(),
            parent.read(main_thread),
            new_offset as u32,
            StartOrEnd::End,
        );
        if exception != crate::dom::range::RangeException::None {
            return false;
        }
        hooks::range_boundary_points_set(main_thread, NonNull::from(range));
    }
    true
}

/// The number of ranges registered with the history of `document` as mutation-tracked ranges.
pub(crate) fn mutation_tracked_range_count(document: NodeRef) -> usize {
    history_of(&document).map_or(0, |history| history.state.borrow().mutation_tracked_ranges.len())
}

/// The mutation-tracked range at `index` of the history of `document`, which must be less than their number.
///
/// NB: The pointer is valid until the next allocation, which may move the range; a collection rewrites the registry,
///     so callers look a range up again after anything that allocates.
pub(crate) fn mutation_tracked_range(document: NodeRef, index: usize) -> NonNull<RangeCell> {
    let history = history_of(&document).expect("a document with tracked ranges has a history");
    let state = history.state.borrow();
    state.mutation_tracked_ranges[index]
        .get()
        .expect("a tracked range is not null")
        .cast()
}

/// The state override of `document` for `command`, if it is set.
/// https://w3c.github.io/editing/docs/execCommand/#state-override
pub(crate) fn state_override(document: NodeRef, command: Command) -> Option<bool> {
    let history = history_of(&document)?;
    let overrides = history.overrides.borrow();
    overrides
        .states
        .iter()
        .find_map(|&(candidate, state)| (candidate == command).then_some(state))
}

/// The state overrides of `document`, in the order in which they were set.
pub(crate) fn state_overrides(document: NodeRef) -> Vec<(Command, bool)> {
    history_of(&document).map_or_else(Vec::new, |history| history.overrides.borrow().states.clone())
}

/// Sets the state override of `document` for `command` to `state`, or unsets it where `state` is none.
/// https://w3c.github.io/editing/docs/execCommand/#state-override
pub(crate) fn set_state_override(document: NodeRef, command: Command, state: Option<bool>) {
    if state.is_none() && history_of(&document).is_none() {
        return;
    }
    let mut overrides = ensure_history(&document).overrides.borrow_mut();
    overrides.states.retain(|&(candidate, _)| candidate != command);
    if let Some(state) = state {
        overrides.states.push((command, state));
    }
    note_command_overrides(document, &overrides);
}

/// Notes in the core of `document` whether it has any of `overrides`.
fn note_command_overrides(document: NodeRef, overrides: &CommandOverrides) {
    document
        .document_core()
        .set_has_command_overrides(!overrides.states.is_empty() || !overrides.values.is_empty());
}

/// The value override of `document` for `command`, if it is set.
/// https://w3c.github.io/editing/docs/execCommand/#value-override
pub(crate) fn value_override(document: NodeRef, command: Command) -> Option<ak::Utf16String> {
    let history = history_of(&document)?;
    let overrides = history.overrides.borrow();
    overrides
        .values
        .iter()
        .find_map(|(candidate, value)| (*candidate == command).then(|| value.clone()))
}

/// Sets the value override of `document` for `command` to `value`, or unsets it where `value` is none.
/// https://w3c.github.io/editing/docs/execCommand/#value-override
pub(crate) fn set_value_override(document: NodeRef, command: Command, value: Option<&ak::Utf16String>) {
    if value.is_none() && history_of(&document).is_none() {
        return;
    }
    let mut overrides = ensure_history(&document).overrides.borrow_mut();

    // The value override for the backColor command must be the same as the value override for the hiliteColor command,
    // such that setting one sets the other to the same thing and unsetting one unsets the other.
    let linked = match command {
        Command::BackColor => Some(Command::HiliteColor),
        Command::HiliteColor => Some(Command::BackColor),
        _ => None,
    };
    for command in core::iter::once(command).chain(linked) {
        overrides.values.retain(|(candidate, _)| *candidate != command);
        if let Some(value) = value {
            overrides.values.push((command, value.clone()));
        }
    }
    note_command_overrides(document, &overrides);
}

/// Unsets the state override and the value override of `document` for every command.
/// https://w3c.github.io/editing/docs/execCommand/#state-override
pub(crate) fn reset_overrides(document: NodeRef) {
    if let Some(history) = history_of(&document) {
        let mut overrides = history.overrides.borrow_mut();
        overrides.states.clear();
        overrides.values.clear();
        note_command_overrides(document, &overrides);
    }
}

/// Tells the history of `document`, if it has one, that the DOM changed, which must go through the proxy functions
/// while an editing command is being recorded.
pub(crate) fn notify_dom_mutation(document: NodeRef) {
    if let Some(history) = history_of(&document) {
        history.notify_dom_mutation();
    }
}

/// Tells the history of `document`, if it has one, that its selection changed.
pub(crate) fn selection_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if let Some(history) = history_of(&document) {
        history.selection_changed(main_thread);
    }
}

/// Runs `steps` with the main thread token and the node `node` is.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
unsafe fn with_node<R>(node: &NodeCell, steps: impl FnOnce(&mut MainThread<'_>, NodeRef) -> R) -> R {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    steps(&mut main_thread, node)
}

/// Starts recording a user editing action at `editing_host` onto the editing history of `document`, the document whose
/// execCommand() runs, which the editing host need not be in.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_begin_recording(
    document: &NodeCell,
    editing_host: &NodeCell,
    category: UndoStepCategory,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            // SAFETY: The editing host is live.
            let editing_host = NodeRef::from_cell(editing_host, main_thread);
            ensure_history(&document).begin_recording(main_thread, editing_host, category);
        });
    }
}

/// Ends the recording of the user editing action of `document`, if one is being recorded.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_end_recording(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            if let Some(history) = history_of(&document) {
                history.end_recording(main_thread);
            }
        });
    }
}

/// Brackets mutations that C++ editing code makes itself as mutations of the proxy, see ProxyMutationScope.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread. Every call with `enter` set must be
/// followed by one without, while the document has a history.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_proxy_mutation_scope(document: &NodeCell, enter: bool) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |_, document| {
            if let Some(history) = history_of(&document) {
                let mut state = history.state.borrow_mut();
                if enter {
                    state.proxy_mutation_depth += 1;
                } else {
                    state.proxy_mutation_depth -= 1;
                }
            }
        });
    }
}

/// Tells the editing history of `document` that its selection changed, see EditingHistory::selection_changed().
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_selection_changed(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, selection_changed) }
}

/// Tells the editing history of `document` that the DOM changed, see EditingHistory::notify_dom_mutation().
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_notify_dom_mutation(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, |_, document| notify_dom_mutation(document)) }
}

/// Whether the editing history of `document` has a step to undo, or to redo.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_has_step(document: &NodeCell, action: HistoryAction) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |_, document| {
            history_of(&document).is_some_and(|history| {
                let mut state = history.state.borrow_mut();
                match action {
                    HistoryAction::Undo => state.can_undo(),
                    HistoryAction::Redo => state.can_redo(),
                }
            })
        })
    }
}

/// Undoes or redoes the most recent step of the editing history of `document`, as the undo and the redo commands do,
/// and answers whether there was one.
pub(crate) fn apply_history_action(main_thread: &mut MainThread<'_>, document: NodeRef, action: HistoryAction) -> bool {
    history_of(&document).is_some_and(|history| history.apply(main_thread, document, action))
}

/// The user-initiated (keyboard shortcut) entry point for undo and redo. Unlike execCommand(), this dispatches a
/// cancelable beforeinput event first; canceling it leaves both the DOM and the history untouched.
// INTEROP: Chromium's keyboard undo/redo dispatches a cancelable beforeinput event with inputType "historyUndo" or
//          "historyRedo" at the step's editing host before touching anything; a canceled event means no mutation
//          happens and no history entry is consumed. With nothing to undo or redo, no events fire at all.
//          execCommand("undo") takes the command path instead, which never fires beforeinput.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_perform_history_action(document: &NodeCell, action: HistoryAction) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            let Some(history) = history_of(&document) else {
                return;
            };
            let Some(editing_host) = history.next_step_editing_host(action) else {
                return;
            };
            if !hooks::dispatch_history_input_event(main_thread, editing_host, action, true) {
                return;
            }
            history.apply(main_thread, document, action);
        });
    }
}

/// Forgets the undo and redo steps of `editing_host`, e.g. when a script sets the value of a text control.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_history_forget_steps_for(editing_host: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(editing_host, |main_thread, editing_host| {
            if let Some(history) = history_of(&editing_host.document()) {
                history.forget_steps_for(main_thread, editing_host);
            }
        });
    }
}

/// Replaces the code units from `start` to `end` of the relevant value of `text_control` with the string whose raw word
/// is `replacement`, as a user edit, and records the edit on the editing history of its document, so the user can undo
/// it. Where `closes_after_next_merge` is set, the next action that merges into the undo step closes it.
///
/// # Safety
///
/// The node must be a live input or textarea element with a text node, `replacement` the raw word of a live string,
/// and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_replace_text_control_range(
    text_control: &NodeCell,
    replacement: usize,
    start: u32,
    end: u32,
    category: UndoStepCategory,
    closes_after_next_merge: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let replacement = unsafe { ak::Utf16String::from_raw_borrowed(replacement) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(text_control, |main_thread, text_control| {
            let document = text_control.document();
            let history = ensure_history(&document);
            history.begin_recording(main_thread, text_control, category);
            let old_value = text_control::relevant_value(main_thread, text_control);
            let old_length = old_value.length_in_code_units();
            let clamped_start = (start as usize).min(old_length);
            let clamped_end = (end as usize).min(old_length);
            let removed_data = ak::Utf16String::from_units_concatenation([units_slice(
                old_value.as_units(),
                clamped_start,
                clamped_end,
            )]);
            {
                let _proxy_scope = ProxyMutationScope::new(&document);
                let replaced = text_control::set_range_text(
                    main_thread,
                    text_control,
                    &replacement,
                    start,
                    end,
                    SelectionMode::End,
                    SelectionSource::ValueChange,
                );
                assert!(replaced.is_ok(), "the selection is ordered");
            }
            let text_node = text_control::text_node(&text_control).expect("the text control has a text node");
            if !units_equal(removed_data.as_units(), replacement.as_units()) {
                history.record(EditStep::ReplaceData {
                    node: HeldNode::new(Some(text_node)),
                    offset: clamped_start,
                    removed_data,
                    inserted_data: replacement.clone(),
                });
            }
            if closes_after_next_merge && let Some(step) = history.state.borrow_mut().undo_step_being_recorded.as_mut()
            {
                step.closes_after_next_merge = true;
            }
            history.end_recording(main_thread);
        });
    }
}

/// Inserts `node` into `parent` before `child`, see insert_node_before().
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_insert_node_before(
    node: &NodeCell,
    parent: &NodeCell,
    child: RawNullableNodeRef,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            // SAFETY: The parent is live.
            let parent = NodeRef::from_cell(parent, main_thread);
            insert_node_before(main_thread, node, parent, child.into());
        });
    }
}

/// Appends `node` to `parent`, after ensuring the pre-insert validity, see insert_node_before().
///
/// # Safety
///
/// The nodes must be live, the insertion valid, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_append_node(node: &NodeCell, parent: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            // SAFETY: The parent is live.
            let parent = NodeRef::from_cell(parent, main_thread);
            assert!(
                ensure_pre_insert_validity_of(main_thread, node, parent, None, ChildrenToExclude::Nothing)
                    == PreInsertValidity::Valid
            );
            insert_node_before(main_thread, node, parent, None);
        });
    }
}

/// Registers `range` as a mutation-tracked range of `document`, whose node moves preserving ranges preserve it as they
/// do the active range, or unregisters it.
///
/// # Safety
///
/// The document and the range must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_set_range_is_mutation_tracked(
    document: &NodeCell,
    range: &RangeCell,
    is_tracked: bool,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |_, document| {
            let cell = NonNull::from(range).cast::<c_void>();
            let history = ensure_history(&document);
            let mut state = history.state.borrow_mut();
            let ranges = &mut state.mutation_tracked_ranges;
            let position = ranges.iter().position(|tracked| tracked.get() == Some(cell));
            match (is_tracked, position) {
                (true, None) => {
                    let member = WrappableMember::null();
                    member.set(cell);
                    ranges.push(member);
                }
                (false, Some(position)) => {
                    ranges.swap_remove(position);
                }
                _ => {}
            }
        });
    }
}

/// Removes `node` from its parent, see remove_node().
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_remove_node(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, remove_node) }
}

/// Replaces `count` code units at `offset` of the data of the CharacterData node with the string whose raw word is
/// `data`, see replace_data(). The offset must be at most the length of the node.
///
/// # Safety
///
/// The node must be a live CharacterData node, `data` the raw word of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_replace_data(node: &NodeCell, offset: usize, count: usize, data: usize) {
    // SAFETY: Guaranteed by the caller.
    let data = unsafe { BorrowedString::from_raw(data) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            assert!(replace_data(main_thread, node, offset, count, data.units()));
        });
    }
}

/// Splits the Text node at `offset`, which must be at most its length, see split_text().
///
/// # Safety
///
/// The node must be a live Text node, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_split_text(node: &NodeCell, offset: usize) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            let new_node = split_text(main_thread, node, offset).expect("the offset is at most the length");
            NonNull::from(new_node.cell())
        })
    }
}

/// Sets the attribute of the element whose local name is the interned string `local_name` to the string whose raw word
/// is `value`, see set_attribute_value().
///
/// # Safety
///
/// The element must be live, `local_name` and `value` the raw words of live strings, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_set_attribute_value(element: &NodeCell, local_name: usize, value: usize) {
    // SAFETY: Guaranteed by the caller.
    let (local_name, value) = unsafe {
        (
            ak::Utf16FlyString::from_raw_borrowed(local_name),
            ak::Utf16String::from_raw_borrowed(value),
        )
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(element, |main_thread, element| {
            set_attribute_value(main_thread, element, &local_name, value);
        });
    }
}

/// Removes the attribute of the element whose qualified name is the interned string `name`, see remove_attribute().
///
/// # Safety
///
/// The element must be live, `name` the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_remove_attribute(element: &NodeCell, name: usize) {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(name) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(element, |main_thread, element| {
            remove_attribute(main_thread, element, &name);
        });
    }
}

/// A shallow clone of the node, see clone_node().
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_clone_node(node: &NodeCell) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            NonNull::from(clone_node(main_thread, node).cell())
        })
    }
}

/// Inserts `node` into `range`, see insert_node_into_range(). The insertion must not throw.
///
/// # Safety
///
/// The range and the node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_insert_node_into_range(range: &RangeCell, node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(node, |main_thread, node| {
            assert!(insert_node_into_range(main_thread, range, node));
        });
    }
}
