/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The table of C++ callbacks through which the DOM algorithms in Rust run a node's virtual hooks, such as its insertion
//! and removing steps, and the steps of the systems whose state C++ keeps: the selections and highlights of live
//! ranges, the filters of traversers and collections, the effects of slot assignments, mutation records, custom element
//! reactions, the style engine's records and layout tree updates.
//!
//! C++ registers the table once, before any node exists. Every wrapper takes the main thread token mutably, so no read
//! handle lives across a call into C++. The documentation of each wrapper says whether its callback can run script,
//! allocate or change the tree; code that calls one that can holds its nodes as `NodeRef`s and reads every link it
//! needs again after it returns.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use super::collection::CollectionCell;
use super::collection::CollectionFilter;
use super::collection::CollectionScope;
use super::element_steps::FfiPresentationalHint;
use super::event::EventRef;
use super::event::RawEventRef;
use super::event_target::EventTargetRef;
use super::event_target::RawEventTargetRef;
use super::mutation_observers::InterestedObserver;
use super::mutation_observers::MutationRecordFacts;
use super::node::NodeCell;
use super::node_core::DOCUMENT_HAS_EDITING_HISTORY;
use super::node_ref::NodeRef;
use super::node_ref::NullableNodeRef;
use super::node_ref::RawNodeRef;
use super::node_ref::RawNullableNodeRef;
use super::qualified_name::QualifiedNameImpl;
use super::range::RangeCell;
use super::rooted_nodes::RootedNodes;
use super::steps::children_changed_steps_do_nothing;
use super::steps::element_has_list_owner;
use super::strings::BorrowedString;
use crate::css::declaration_block::{DeclarationBlock, SharedDeclarationBlock};
use crate::css::display::FfiDisplay;
use crate::css::property_metadata::property_id;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use crate::editing::history::HistoryAction;
use crate::html::close_watcher::CloseWatcherManagerField;
use crate::html::image::ImageCore;
use crate::html::key_input::{
    BeforeInputEventDescription, ClipboardAction, EventHandlerRef, EventHandlerStep, EventResult, InputData,
    InputEventSequence, InputEventSequenceOutcome, InputEventsTargetEdit, InputEventsTargetKind,
    InputEventsTargetMovement, InputType, KeyEventDescription, KeyEventOutcome, KeyInputState, KeyScroll,
    KeyboardActivationStep, SelectedContentsCopy, TargetRange,
};
use crate::html::media_data::MediaBufferedAhead;
use crate::html::text_control::SelectionSource;
use crate::stage::MainThread;

/// Whether a node a removing step runs for is the root of the subtree that is removed, laid out as C++'s
/// DOM::Node::IsSubtreeRoot, which is this type.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsSubtreeRoot {
    No,
    Yes,
}

/// What inserts nodes, which decides the steps of inserting that the C++ side leaves out. Each kind has callbacks of its
/// own, see InsertionHooks, which the Rust side picks through an Inserter when it is compiled.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertionKind {
    /// The DOM's algorithms, which run every step.
    Dom,
    /// The HTML or XML parser, which inserts one node it has just created into a tree the style engine does not track.
    /// Script can hold such a tree, so observers, live ranges, collection caches and the post-connection steps are
    /// served, but the editing history, deferred style change events, the style engine's records, custom element
    /// reactions, layout tree marks and list numbering have nothing to do until the tree is tracked. The tree mutation
    /// record is queued only for an observer of tree mutations, DevTools or an assistive technology.
    Parser,
}

/// The kind of insertion code is compiled for, which picks the callbacks it calls.
pub(crate) trait Inserter {
    const KIND: InsertionKind;
}

/// See InsertionKind::Dom.
pub(crate) enum DomInserter {}

impl Inserter for DomInserter {
    const KIND: InsertionKind = InsertionKind::Dom;
}

/// See InsertionKind::Parser.
pub(crate) enum ParserInserter {}

impl Inserter for ParserInserter {
    const KIND: InsertionKind = InsertionKind::Parser;
}

/// What the C++ side of removing a node found before the node left its parent's children, which the steps after need.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RemovalFacts {
    pub was_connected: bool,
    pub was_tracked_by_style_engine: bool,
    /// Whether the subtree holds the focused or hovered node, whose state its old ancestors lose.
    pub holds_a_propagating_state_source: bool,
}

/// What the C++ side of removing all children of a parent keeps across the removals, whose steps that concern only the
/// parent run once for all of them.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ChildrenRemoval {
    /// Whether some child holds the focused or hovered node, whose state its old ancestors lose.
    pub a_child_holds_a_propagating_state_source: bool,
    /// Whether a removed child has scheduled the renumbering of its list owner's list, which every child shares.
    pub list_owner_renumber_scheduled: bool,
    /// How many children, from the next one to leave on, have had their removal reported to layout and the style
    /// engine already, which a child's turn can do for it and the children after it.
    pub children_already_reported: usize,
}

/// What the C++ side of moving a node keeps across the move, opaque to Rust: DOM::MoveScope, which lives in the C++ frame
/// below the Rust code that moves the node, and so roots the nodes it holds for as long as the move takes.
#[repr(C)]
pub struct MoveScope {
    _private: [u8; 0],
    // NB: The marker makes the scope neither Send, Sync nor Unpin, as C++ owns it.
    _marker: core::marker::PhantomData<(*mut u8, core::marker::PhantomPinned)>,
}

/// An exception that a step of a DOM algorithm that C++ runs threw, for the caller of the algorithm to rethrow: a
/// WebIDL::Exception, which C++ makes in the storage and takes out again, see DOM::store_hook_exception() and
/// DOM::take_hook_exception(). The caller of the algorithm owns the slot, in its frame, where the stack scan finds
/// what the exception holds.
///
/// NB: The slot never moves while it holds an exception, as only a reference to it is ever handed on.
#[repr(C)]
pub struct HookException {
    /// The storage of the WebIDL::Exception, which Rust never reads. DOM/Node.cpp asserts that one fits.
    pub storage: [u64; HOOK_EXCEPTION_STORAGE_WORDS],
    /// Whether the storage holds an exception.
    pub holds_exception: bool,
}

/// The size of the storage of a HookException, in words.
pub const HOOK_EXCEPTION_STORAGE_WORDS: usize = 4;

impl HookException {
    /// A slot that holds no exception.
    #[inline(always)]
    pub const fn new() -> Self {
        Self {
            storage: [0; HOOK_EXCEPTION_STORAGE_WORDS],
            holds_exception: false,
        }
    }

    /// Whether a step threw, and the slot holds what it threw.
    #[inline(always)]
    pub fn holds_exception(&self) -> bool {
        self.holds_exception
    }
}

impl Default for HookException {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for HookException {
    #[inline(always)]
    fn drop(&mut self) {
        if self.holds_exception {
            drop_hook_exception(self);
        }
    }
}

#[cold]
#[inline(never)]
fn drop_hook_exception(exception: &mut HookException) {
    // SAFETY: Only the main thread makes the slots that hold exceptions, and the table is registered before any node
    //         exists, see RegisteredHooks.
    let hooks = unsafe { *HOOKS.0.get() }.expect("the DOM hooks are registered before any node exists");
    // SAFETY: The slot holds an exception, which nothing else uses.
    unsafe { (hooks.drop_hook_exception)(exception) }
}

/// The fallback registry of a clone, an HTML::CustomElementRegistry that Rust hands back to C++ and never reads, or
/// null.
/// https://dom.spec.whatwg.org/#concept-node-clone
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct FallbackRegistry(pub *mut c_void);

impl FallbackRegistry {
    #[inline(always)]
    pub const fn null() -> Self {
        Self(core::ptr::null_mut())
    }

    #[inline(always)]
    pub fn is_null(self) -> bool {
        self.0.is_null()
    }
}

/// The callbacks of cloning a node.
#[repr(C)]
pub struct CloneHooks {
    /// See [`clone_single_node`].
    pub clone_single_node: unsafe extern "C" fn(
        exception: &mut HookException,
        document: RawNodeRef,
        node: RawNodeRef,
        fallback_registry: FallbackRegistry,
        subtree: bool,
        copy: &mut NullableNodeRef,
    ) -> bool,
    /// See [`run_element_cloning_steps`].
    pub run_element_cloning_steps:
        unsafe extern "C" fn(exception: &mut HookException, node: RawNodeRef, copy: RawNodeRef, subtree: bool) -> bool,
    /// See [`attach_shadow_root_copy`].
    pub attach_shadow_root_copy: unsafe extern "C" fn(
        exception: &mut HookException,
        node: RawNodeRef,
        copy: RawNodeRef,
        shadow_root_copy: &mut NullableNodeRef,
    ) -> bool,
}

/// The callbacks of moving a node.
#[repr(C)]
pub struct MoveHooks {
    /// See [`begin_move`].
    pub begin_move: unsafe extern "C" fn(
        scope: &mut MoveScope,
        node: RawNodeRef,
        old_parent: RawNodeRef,
        old_parent_root: RawNodeRef,
        new_parent: RawNodeRef,
    ),
    /// See [`after_move_link`].
    pub after_link: unsafe extern "C" fn(
        scope: &mut MoveScope,
        node: RawNodeRef,
        old_parent: RawNodeRef,
        old_parent_root: RawNodeRef,
        new_parent: RawNodeRef,
    ),
    /// See [`run_moving_steps`].
    pub run_moving_steps: unsafe extern "C" fn(
        node: RawNodeRef,
        is_subtree_root: IsSubtreeRoot,
        old_parent: RawNodeRef,
        new_parent: RawNodeRef,
    ),
    /// See [`end_move`].
    pub end_move: unsafe extern "C" fn(
        scope: &mut MoveScope,
        node: RawNodeRef,
        old_parent: RawNodeRef,
        new_parent: RawNodeRef,
        old_previous_sibling: RawNullableNodeRef,
    ),
}

/// The callbacks of slots, which fire only where a slot assignment changes.
#[repr(C)]
pub struct SlotHooks {
    /// See [`assigned_slot_changed`].
    pub assigned_slot_changed:
        unsafe extern "C" fn(slottable: RawNodeRef, old_slot: RawNullableNodeRef, new_slot: RawNullableNodeRef),
    /// See [`slot_changed`].
    pub slot_changed: unsafe extern "C" fn(slot: RawNodeRef, steps: u8),
    /// See [`shadow_root_needs_slot_assignment`].
    pub shadow_root_needs_slot_assignment: unsafe extern "C" fn(shadow_root: RawNodeRef),
}

// What the slot_changed hook runs, a bit each in its steps byte.

/// Append the slot to its relevant agent's signal slots, and queue a mutation observer microtask.
/// https://dom.spec.whatwg.org/#signal-a-slot-change
pub const SLOT_CHANGE_SIGNAL: u8 = 1 << 0;
/// Publish the slot's assigned nodes to the style engine.
pub const SLOT_CHANGE_RECORD_ASSIGNED_NODES: u8 = 1 << 1;
/// Invalidate the layout tree and the style that the slot's assignment changes.
pub const SLOT_CHANGE_INVALIDATE: u8 = 1 << 2;

/// The callbacks of one kind of insertion, see InsertionKind.
#[repr(C)]
pub struct InsertionHooks {
    /// See [`run_insertion_steps`].
    pub run_insertion_steps: unsafe extern "C" fn(node: RawNodeRef),
    /// See [`end_insertion`].
    pub end_insertion: unsafe extern "C" fn(parent: RawNodeRef, node: RawNodeRef, nodes: ak::Span<'_, NodeRef>),
}

/// The callbacks, as DOM/Node.cpp registers them. Each takes the nodes it acts on as DOM::Node pointers, null only
/// where a RawNullableNodeRef may be.
#[repr(C)]
pub struct DomHooks {
    /// The callbacks of InsertionKind::Dom.
    pub insertion: InsertionHooks,
    /// The callbacks of InsertionKind::Parser.
    pub parser_insertion: InsertionHooks,
    /// See [`begin_insertion`].
    pub begin_insertion: unsafe extern "C" fn(parent: RawNodeRef, node: RawNullableNodeRef),
    /// See [`with_subtree_insertion_scope`].
    pub with_subtree_insertion_scope: unsafe extern "C" fn(
        parent: RawNodeRef,
        context: *mut c_void,
        steps: unsafe extern "C" fn(
            context: *mut c_void,
            scope: NonNull<c_void>,
            content_blocker_has_cosmetic_rules: bool,
        ),
    ),
    /// See [`inserted_into_connected_children`].
    pub inserted_into_connected_children: unsafe extern "C" fn(
        scope: NonNull<c_void>,
        content_blocker_has_cosmetic_rules: bool,
        parent: RawNodeRef,
        node: RawNodeRef,
        any_node_has_post_connection_steps: &mut bool,
    ),
    /// See [`run_post_connection_steps`].
    pub run_post_connection_steps: unsafe extern "C" fn(nodes: ak::Span<'_, NodeRef>),
    /// See [`schedule_list_item_renumbering`].
    pub schedule_list_item_renumbering: unsafe extern "C" fn(nodes: ak::Span<'_, NodeRef>),
    /// See [`schedule_list_item_renumbering_for_list_owner`].
    pub schedule_list_item_renumbering_for_list_owner: unsafe extern "C" fn(element: RawNodeRef),
    /// See [`begin_removing_all_children`].
    pub begin_removing_all_children: unsafe extern "C" fn(parent: RawNodeRef) -> ChildrenRemoval,
    /// See [`end_removing_all_children`].
    pub end_removing_all_children: unsafe extern "C" fn(parent: RawNodeRef),
    /// See [`prepare_removal`].
    pub prepare_removal: unsafe extern "C" fn(
        node: RawNodeRef,
        parent: RawNodeRef,
        children_removal: Option<&mut ChildrenRemoval>,
    ) -> RemovalFacts,
    /// See [`after_removal_unlink`].
    pub after_removal_unlink: unsafe extern "C" fn(
        node: RawNodeRef,
        parent: RawNodeRef,
        old_assigned_slot: RawNullableNodeRef,
        facts: RemovalFacts,
    ),
    /// See [`finish_removal`].
    pub finish_removal:
        unsafe extern "C" fn(node: RawNodeRef, parent: RawNodeRef, old_previous_sibling: RawNullableNodeRef),
    /// See [`run_removing_steps`].
    pub run_removing_steps: unsafe extern "C" fn(
        node: RawNodeRef,
        is_subtree_root: IsSubtreeRoot,
        parent: RawNodeRef,
        parent_root: RawNodeRef,
        was_tracked_by_style_engine: bool,
        is_parent_connected: bool,
    ),
    /// See [`adopt_from_other_document`].
    pub adopt_from_other_document:
        unsafe extern "C" fn(node: RawNodeRef, old_document: RawNodeRef, document: RawNodeRef),
    /// The callbacks of moving a node.
    pub moving: MoveHooks,
    /// The callbacks of cloning a node.
    pub cloning: CloneHooks,
    /// The callbacks of slots.
    pub slots: SlotHooks,
    /// See [`live_range_boundary_points_set`].
    pub live_range_boundary_points_set: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`range_boundary_points_set`].
    pub range_boundary_points_set: unsafe extern "C" fn(range: NonNull<RangeCell>),
    /// See [`range_collapsed`].
    pub range_collapsed: unsafe extern "C" fn(range: NonNull<RangeCell>),
    /// See [`create_range`].
    pub create_range: unsafe extern "C" fn(
        start_node: RawNodeRef,
        start_offset: u32,
        end_node: RawNodeRef,
        end_offset: u32,
    ) -> NonNull<RangeCell>,
    /// See [`collection_filter_matches`].
    pub collection_filter_matches: unsafe extern "C" fn(collection: &CollectionCell, node: RawNodeRef) -> bool,
    /// See [`collection_named_item`].
    pub collection_named_item: unsafe extern "C" fn(collection: &CollectionCell, key: usize) -> RawNullableNodeRef,
    /// See [`ensure_rare_data`].
    pub ensure_rare_data: unsafe extern "C" fn(node: RawNodeRef),
    /// See [`create_collection`].
    pub create_collection: unsafe extern "C" fn(
        root: RawNodeRef,
        scope: CollectionScope,
        filter: CollectionFilter,
    ) -> NonNull<CollectionCell>,
    /// See [`mutation_side_effects`].
    pub mutation_side_effects: unsafe extern "C" fn(
        target: RawNodeRef,
        facts: &MutationRecordFacts,
        added_nodes: ak::Span<'_, NodeRef>,
        removed_nodes: ak::Span<'_, NodeRef>,
        previous_sibling: RawNullableNodeRef,
        next_sibling: RawNullableNodeRef,
    ),
    /// See [`enqueue_mutation_records`].
    pub enqueue_mutation_records: unsafe extern "C" fn(
        target: RawNodeRef,
        facts: &MutationRecordFacts,
        added_nodes: ak::Span<'_, NodeRef>,
        removed_nodes: ak::Span<'_, NodeRef>,
        previous_sibling: RawNullableNodeRef,
        next_sibling: RawNullableNodeRef,
        interested_observers: ak::Span<'_, InterestedObserver>,
    ),
    /// See [`transient_registered_observer_added`].
    pub transient_registered_observer_added: unsafe extern "C" fn(observer: *const c_void, node: RawNodeRef),
    /// Runs the steps of handling attribute changes that C++ owns, which `steps` names (see ATTRIBUTE_CHANGE_*),
    /// for the attribute named `name` of the element, whose old and new values are the strings whose raw words are
    /// `old_value` and `new_value`. Can run script.
    pub attribute_changed: unsafe extern "C" fn(
        element: RawNodeRef,
        name: NonNull<QualifiedNameImpl>,
        old_value: usize,
        new_value: usize,
        steps: u8,
    ),
    /// Writes the declarations of the element's inline style to its style attribute. Runs no script.
    pub synchronize_style_attribute: unsafe extern "C" fn(element: RawNodeRef),
    /// Makes the element's NamedNodeMap, where it has none. Allocates, but runs no script.
    pub ensure_attribute_map: unsafe extern "C" fn(element: RawNodeRef),
    /// Gets the Trusted Types-compliant attribute value for the attribute named `name` of the element, given the string
    /// whose raw word is `value`, into `verified_value`, as a reference that passes to the caller. Answers false where
    /// it threw, whose exception `exception` then holds. Can run script.
    pub trusted_types_compliant_attribute_value: unsafe extern "C" fn(
        exception: &mut HookException,
        element: RawNodeRef,
        name: NonNull<QualifiedNameImpl>,
        value: usize,
        verified_value: &mut usize,
    ) -> bool,
    /// Runs what replacing `count` code units from `offset` of the data of a CharacterData node with data
    /// `data_length` code units long does beyond the data and the live ranges, which `steps` names (see
    /// CHARACTER_DATA_*). `old_data` is the raw word of the data before. Can run script.
    pub character_data_replaced: unsafe extern "C" fn(node: RawNodeRef, old_data: usize, steps: u8),
    /// See [`selection_range_changed`].
    pub selection_range_changed: unsafe extern "C" fn(
        document: RawNodeRef,
        old_range: Option<NonNull<RangeCell>>,
        new_range: Option<NonNull<RangeCell>>,
    ),
    /// See [`selection_moved_by_user`].
    pub selection_moved_by_user: unsafe extern "C" fn(document: RawNodeRef, reset_cursor_blink_cycle: bool),
    /// See [`window_inner_height`].
    pub window_inner_height: unsafe extern "C" fn(document: RawNodeRef) -> i32,
    /// See [`style_engine_staged_first_input`].
    pub style_engine_staged_first_input: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`custom_element_definition_disables_shadow`].
    pub custom_element_definition_disables_shadow: unsafe extern "C" fn(element: RawNodeRef) -> bool,
    /// See [`construct_shadow_root`].
    pub construct_shadow_root: unsafe extern "C" fn(shadow_root: RawNodeRef),
    /// Destroys the exception that the slot holds, which nothing rethrew. Runs no script.
    pub drop_hook_exception: unsafe extern "C" fn(exception: &mut HookException),
    /// See [`PresentationalHintHooks`].
    pub presentational_hints: PresentationalHintHooks,
    /// See [`box_kind`].
    pub box_kind: unsafe extern "C" fn(element: RawNodeRef) -> u8,
    /// See [`ElementStepHooks`].
    pub element_steps: ElementStepHooks,
    /// See [`EditingHooks`].
    pub editing: EditingHooks,
    /// See [`KeyInputHooks`].
    pub key_input: KeyInputHooks,
}

/// The callbacks through which the handling of keys, see html/key_input.rs, reaches the event handler of a navigable,
/// the events and the input events targets that C++ keeps, as Page/EventHandler.cpp registers them.
#[repr(C)]
pub struct KeyInputHooks {
    /// See [`key_input_state`].
    pub state: unsafe extern "C" fn(handler: EventHandlerRef, state: &mut KeyInputState),
    /// See [`fire_key_event`].
    pub fire_key_event: unsafe extern "C" fn(
        target: RawNodeRef,
        event: &KeyEventDescription,
        state_handler: EventHandlerRef,
        state: &mut KeyInputState,
    ) -> KeyEventOutcome,
    /// See [`fire_text_input_event`].
    pub fire_text_input_event: unsafe extern "C" fn(
        target: RawNodeRef,
        data: &InputData,
        state_handler: EventHandlerRef,
        state: &mut KeyInputState,
    ) -> bool,
    /// See [`fire_beforeinput_event`].
    pub fire_beforeinput_event: unsafe extern "C" fn(
        target: RawNodeRef,
        event: &BeforeInputEventDescription,
        state_handler: EventHandlerRef,
        state: &mut KeyInputState,
    ) -> bool,
    /// See [`fire_input_event_sequence`].
    pub fire_input_event_sequence: unsafe extern "C" fn(
        target: RawNodeRef,
        sequence: &mut InputEventSequence,
        state_handler: EventHandlerRef,
        state: &mut KeyInputState,
    ) -> InputEventSequenceOutcome,
    /// See [`input_events_target_edit`].
    pub input_events_target_edit: unsafe extern "C" fn(
        target: RawNodeRef,
        kind: InputEventsTargetKind,
        edit: InputEventsTargetEdit,
        input_type: InputType,
        data: &InputData,
        typed_code_point: u32,
        range: &mut TargetRange,
    ) -> bool,
    /// See [`input_events_target_move`].
    pub input_events_target_move: unsafe extern "C" fn(
        target: RawNodeRef,
        kind: InputEventsTargetKind,
        movement: InputEventsTargetMovement,
        collapse: bool,
    ),
    /// See [`event_handler_step`].
    pub event_handler_step: unsafe extern "C" fn(
        handler: EventHandlerRef,
        step: EventHandlerStep,
        document: RawNullableNodeRef,
        modifiers: u32,
    ) -> EventResult,
    /// See [`content_navigable_event_handler`].
    pub content_navigable_event_handler:
        unsafe extern "C" fn(container: RawNodeRef, handler: &mut EventHandlerRef) -> bool,
    /// See [`hosted_focused_navigable_event_handler`].
    pub hosted_focused_navigable_event_handler: unsafe extern "C" fn(handler: EventHandlerRef) -> EventHandlerRef,
    /// See [`keyboard_activation_target`].
    pub keyboard_activation_target: unsafe extern "C" fn(
        handler: EventHandlerRef,
        step: KeyboardActivationStep,
        element: RawNullableNodeRef,
    ) -> RawNullableNodeRef,
    /// See [`fire_a_trusted_synthetic_click_event`].
    pub fire_a_trusted_synthetic_click_event: unsafe extern "C" fn(element: RawNodeRef, modifiers: u32),
    /// See [`show_the_picker_if_applicable`].
    pub show_the_picker_if_applicable: unsafe extern "C" fn(input: RawNodeRef),
    /// See [`scroll_for_key`].
    pub scroll_for_key:
        unsafe extern "C" fn(handler: EventHandlerRef, document: RawNodeRef, key: u32, scroll: KeyScroll),
    /// See [`script_may_access_clipboard`].
    pub script_may_access_clipboard: unsafe extern "C" fn(document: RawNodeRef) -> bool,
    /// See [`fire_clipboard_event`].
    pub fire_clipboard_event: unsafe extern "C" fn(
        target: RawNodeRef,
        document: RawNodeRef,
        action: ClipboardAction,
        may_access_clipboard: bool,
        state_handler: EventHandlerRef,
        state: &mut KeyInputState,
    ) -> bool,
    /// See [`copy_selected_contents`].
    pub copy_selected_contents: unsafe extern "C" fn(
        handler: EventHandlerRef,
        document: RawNodeRef,
        leave_selected_contents: bool,
    ) -> SelectedContentsCopy,
}

/// The callbacks through which the editing history, see editing/history.rs, reaches the selection of the document, the
/// events and the user interface that C++ keeps.
#[repr(C)]
pub struct EditingHooks {
    /// See [`dispatch_history_input_event`].
    pub dispatch_history_input_event:
        unsafe extern "C" fn(editing_host: RawNodeRef, action: HistoryAction, before_input: bool) -> bool,
    /// See [`editing_history_state_changed`].
    pub editing_history_state_changed: unsafe extern "C" fn(document: RawNodeRef, can_undo: bool, can_redo: bool),
    /// See [`create_element_named`].
    pub create_element_named:
        unsafe extern "C" fn(document: RawNodeRef, local_name: usize, creation: ElementCreation) -> RawNodeRef,
    /// See [`set_inline_style_property`].
    pub set_inline_style_property: unsafe extern "C" fn(element: RawNodeRef, property: u16, value: usize),
    /// See [`parse_a_css_color`].
    pub parse_a_css_color:
        unsafe extern "C" fn(value: usize, context: RawNullableNodeRef, rgba: &mut u32, flags: &mut u8) -> bool,
    /// See [`author_style_sheet_sets_white_space`].
    pub author_style_sheet_sets_white_space: unsafe extern "C" fn(element: RawNodeRef) -> bool,
    /// See [`create_contextual_fragment`].
    pub create_contextual_fragment: unsafe extern "C" fn(range: NonNull<RangeCell>, html: usize) -> RawNullableNodeRef,
    /// See [`inline_style_without_redundant_declarations`].
    pub inline_style_without_redundant_declarations:
        unsafe extern "C" fn(element: RawNodeRef, serialized_style: &mut usize) -> InlineStyleRedundancyKind,
    /// See [`materialized_legacy_font_color`].
    pub materialized_legacy_font_color: unsafe extern "C" fn(font: RawNodeRef, color: &mut usize) -> bool,
    /// See [`script_edits_for_the_user`].
    pub script_edits_for_the_user: unsafe extern "C" fn(document: RawNodeRef) -> bool,
    /// See [`did_make_user_edit`].
    pub did_make_user_edit: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`perform_clipboard_action`].
    pub perform_clipboard_action: unsafe extern "C" fn(document: RawNodeRef, cut: bool) -> bool,
    /// See [`text_content_of_html_fragment`].
    pub text_content_of_html_fragment: unsafe extern "C" fn(document: RawNodeRef, html: usize) -> usize,
    /// See [`text_control_did_user_edit`].
    pub text_control_did_user_edit:
        unsafe extern "C" fn(control: RawNodeRef, input_type: usize, data: usize, data_changed: bool),
    /// See [`finish_editing_command`].
    pub finish_editing_command: unsafe extern "C" fn(
        document: RawNodeRef,
        editing_host: RawNullableNodeRef,
        tasks: u8,
        input_type: usize,
        data: usize,
    ),
    /// See [`request_spell_check`].
    pub request_spell_check: unsafe extern "C" fn(document: RawNodeRef, request_id: u64, text: usize),
    /// See [`is_accepted_spelling_word`].
    pub is_accepted_spelling_word: unsafe extern "C" fn(document: RawNodeRef, word: usize) -> bool,
    /// See [`spelling_markers_changed`].
    pub spelling_markers_changed: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`request_writing_suggestion`].
    pub request_writing_suggestion:
        unsafe extern "C" fn(document: RawNodeRef, request_id: u64, text: usize, caret_offset: u32),
    /// See [`writing_suggestion_changed`].
    pub writing_suggestion_changed: unsafe extern "C" fn(
        document: RawNodeRef,
        old_text: RawNullableNodeRef,
        new_text: RawNullableNodeRef,
        offset: usize,
        remainder: usize,
    ),
    /// See [`can_draw_writing_suggestion_at`].
    pub can_draw_writing_suggestion_at: unsafe extern "C" fn(text: RawNodeRef) -> bool,
}

/// The callbacks through which the steps that Rust runs for classes of elements, see element_steps.rs, and the members
/// of their interfaces that Rust has, reach the systems that C++ keeps.
#[repr(C)]
pub struct ElementStepHooks {
    /// See [`document_title_changed`].
    pub document_title_changed: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`image_map_areas_need_publication`].
    pub image_map_areas_need_publication: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`disabled_state_may_have_changed`].
    pub disabled_state_may_have_changed: unsafe extern "C" fn(element: RawNodeRef),
    /// See [`form_owner_changed`].
    pub form_owner_changed: unsafe extern "C" fn(element: RawNodeRef, old_form: RawNullableNodeRef),
    /// See [`enqueue_form_associated_callback_reaction`].
    pub enqueue_form_associated_callback_reaction: unsafe extern "C" fn(element: RawNodeRef, form: RawNullableNodeRef),
    /// See [`set_has_form_or_fieldset_element`].
    pub set_has_form_or_fieldset_element: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`click_labeled_control`].
    pub click_labeled_control: unsafe extern "C" fn(label: RawNodeRef, event: RawEventRef, control: RawNodeRef) -> bool,
    /// See [`create_dom_token_list`].
    pub create_dom_token_list:
        unsafe extern "C" fn(element: RawNodeRef, attribute: TokenListAttribute) -> NonNull<c_void>,
    /// See [`dom_token_list_attribute_changed`].
    pub dom_token_list_attribute_changed: unsafe extern "C" fn(list: NonNull<c_void>),
    /// See [`enqueue_form_disabled_callback_reaction`].
    pub enqueue_form_disabled_callback_reaction: unsafe extern "C" fn(element: RawNodeRef, is_disabled: bool),
    /// See [`enqueue_form_reset_callback_reaction`].
    pub enqueue_form_reset_callback_reaction: unsafe extern "C" fn(element: RawNodeRef),
    /// See [`run_reset_algorithm`].
    pub run_reset_algorithm: unsafe extern "C" fn(element: RawNodeRef),
    /// See [`create_html_element`].
    pub create_html_element: unsafe extern "C" fn(document: RawNodeRef, name: CreatedElementName) -> RawNodeRef,
    /// See [`create_user_agent_shadow_root`].
    pub create_user_agent_shadow_root:
        unsafe extern "C" fn(host: RawNodeRef, manual_slot_assignment: bool) -> RawNodeRef,
    /// See [`svg_title_element_set_text`].
    pub svg_title_element_set_text: unsafe extern "C" fn(element: RawNodeRef, value: usize),
    /// See [`obtain_theme_color`].
    pub obtain_theme_color: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`obtain_supported_color_schemes`].
    pub obtain_supported_color_schemes: unsafe extern "C" fn(document: RawNodeRef),
    /// See [`set_referrer_policy_from_meta_content`].
    pub set_referrer_policy_from_meta_content: unsafe extern "C" fn(document: RawNodeRef, content: usize),
    /// See [`run_shared_declarative_refresh_steps`].
    pub run_shared_declarative_refresh_steps: unsafe extern "C" fn(meta_element: RawNodeRef, input: usize),
    /// See [`set_pragma_set_default_language`].
    pub set_pragma_set_default_language: unsafe extern "C" fn(document: RawNodeRef, candidate: usize),
    /// See [`enforce_meta_content_security_policy`].
    pub enforce_meta_content_security_policy: unsafe extern "C" fn(document: RawNodeRef, input: usize),
    /// See [`first_base_elements_changed`].
    pub first_base_elements_changed: unsafe extern "C" fn(
        document: RawNodeRef,
        first_base_element_with_href: RawNullableNodeRef,
        first_base_element_with_target: RawNullableNodeRef,
        href_of_first_base_element_with_href_changed: bool,
    ),
    /// See [`encoding_parse_and_serialize_url`].
    pub encoding_parse_and_serialize_url:
        unsafe extern "C" fn(node: RawNodeRef, url: usize, serialized: &mut usize) -> bool,
    /// See [`parse_and_serialize_url_with_fallback_base_url`].
    pub parse_and_serialize_url_with_fallback_base_url:
        unsafe extern "C" fn(document: RawNodeRef, url: usize, serialized: &mut usize) -> bool,
    /// See [`navigable_container`].
    pub navigable_container: unsafe extern "C" fn(node: RawNodeRef) -> RawNullableNodeRef,
    /// See [`appropriate_template_contents_owner_document`].
    pub appropriate_template_contents_owner_document: unsafe extern "C" fn(document: RawNodeRef) -> RawNodeRef,
    /// See [`manual_slot_assignment`].
    pub manual_slot_assignment: unsafe extern "C" fn(slottable: RawNodeRef) -> RawNullableNodeRef,
    /// See [`set_manual_slot_assignment`].
    pub set_manual_slot_assignment: unsafe extern "C" fn(slottable: RawNodeRef, slot: RawNullableNodeRef),
    /// See [`invalidate_cached_accessibility_data`].
    pub invalidate_cached_accessibility_data: unsafe extern "C" fn(node: RawNodeRef),
    /// See [`set_link_color`].
    pub set_link_color: unsafe extern "C" fn(document: RawNodeRef, kind: LinkColor, has_color: bool, color: u32),
    /// See [`event_handler_content_attribute_changed`].
    pub event_handler_content_attribute_changed:
        unsafe extern "C" fn(element: RawNodeRef, name: NonNull<QualifiedNameImpl>, value: usize, has_value: bool),
    /// See [`encoding_parse_url`].
    pub encoding_parse_url: unsafe extern "C" fn(
        node: RawNodeRef,
        url: usize,
        context: *mut c_void,
        on_url: unsafe extern "C" fn(context: *mut c_void, url: *const c_void),
    ),
    /// See [`serialize_origin_of_url`].
    pub serialize_origin_of_url: unsafe extern "C" fn(url: *const c_void) -> usize,
    /// See [`hyperlink_state_changed`].
    pub hyperlink_state_changed: unsafe extern "C" fn(element: RawNodeRef, href_attribute_changed: bool),
    /// See [`hyperlink_activation_facts`].
    pub hyperlink_activation_facts:
        unsafe extern "C" fn(element: RawNodeRef, event: RawEventRef) -> HyperlinkActivationFacts,
    /// See [`follow_the_hyperlink`].
    pub follow_the_hyperlink: unsafe extern "C" fn(element: RawNodeRef, hyperlink_suffix: usize, user_involvement: u8),
    /// See [`download_the_hyperlink`].
    pub download_the_hyperlink:
        unsafe extern "C" fn(element: RawNodeRef, hyperlink_suffix: usize, user_involvement: u8),
    /// See [`area_shape_changed`].
    pub area_shape_changed: unsafe extern "C" fn(area: RawNodeRef),
    /// See [`create_slider_shadow_tree`].
    pub create_slider_shadow_tree: unsafe extern "C" fn(host: RawNodeRef) -> RawNodeRef,
    /// See [`set_slider_fill_width`].
    pub set_slider_fill_width: unsafe extern "C" fn(fill: RawNodeRef, has_width: bool, percentage: f64),
    /// See [`meter_value_state_changed`].
    pub meter_value_state_changed: unsafe extern "C" fn(meter: RawNodeRef),
    /// See [`invalidate_style_after_validity_change`].
    pub invalidate_style_after_validity_change: unsafe extern "C" fn(element: RawNodeRef),
    /// See [`is_fully_active`].
    pub is_fully_active: unsafe extern "C" fn(document: RawNodeRef) -> bool,
    /// See [`is_search_cancel_button`].
    pub is_search_cancel_button: unsafe extern "C" fn(button: RawNodeRef) -> bool,
    /// See [`constraint_flags`].
    pub constraint_flags: unsafe extern "C" fn(element: RawNodeRef, wanted: u16) -> u16,
    /// See [`input_step`].
    pub input_step: unsafe extern "C" fn(input: RawNodeRef, step: InputStep, flag: bool) -> bool,
    /// See [`input_type_changed`].
    pub input_type_changed: unsafe extern "C" fn(input: RawNodeRef, new_state: u8),
    /// See [`format_date_time_parts`].
    pub format_date_time_parts: unsafe extern "C" fn(
        pattern: u8,
        epoch_milliseconds: *const f64,
        sample_count: usize,
        context: *mut c_void,
        on_part: unsafe extern "C" fn(context: *mut c_void, sample: usize, kind: DateTimePartKind, value: usize),
    ),
    /// See [`text_area_step`].
    pub text_area_step: unsafe extern "C" fn(text_area: RawNodeRef, step: TextAreaStep),
    /// See [`text_control_step`].
    pub text_control_step:
        unsafe extern "C" fn(text_control: RawNodeRef, step: TextControlStep, flag: bool, source: SelectionSource),
    /// See [`input_string`].
    pub input_string: unsafe extern "C" fn(input: RawNodeRef, string: InputString, value: usize) -> usize,
    /// See [`before_stepping_by_user_interaction`].
    pub before_stepping_by_user_interaction: unsafe extern "C" fn(input: RawNodeRef, value: usize) -> bool,
    /// See [`form_step`].
    pub form_step:
        unsafe extern "C" fn(target: RawNodeRef, step: FormStep, other: RawNullableNodeRef, flag: bool) -> bool,
    /// See [`form_string`].
    pub form_string: unsafe extern "C" fn(target: RawNodeRef, string: FormString) -> usize,
    /// See [`fire_formdata_event`].
    pub fire_formdata_event: unsafe extern "C" fn(form: RawNodeRef, form_data: NonNull<c_void>),
    /// See [`selected_files`].
    pub selected_files: unsafe extern "C" fn(
        input: RawNodeRef,
        context: *mut c_void,
        on_file: unsafe extern "C" fn(context: *mut c_void, file: NonNull<c_void>),
    ),
    /// See [`face_submission_value`].
    pub face_submission_value:
        unsafe extern "C" fn(element: RawNodeRef, entry_list: NonNull<c_void>) -> FaceSubmissionValue,
    /// See [`choose_a_navigable_for_form`].
    pub choose_a_navigable_for_form: unsafe extern "C" fn(
        form: RawNodeRef,
        form_document: RawNodeRef,
        form_target: usize,
        url: *const c_void,
    ) -> ChosenNavigable,
    /// See [`plan_form_navigation`].
    pub plan_form_navigation:
        unsafe extern "C" fn(form: RawNodeRef, navigation: &FormNavigation, submitter: RawNodeRef) -> u64,
    /// See [`create_form_controls_collection`].
    pub create_form_controls_collection: unsafe extern "C" fn(form: RawNodeRef) -> NonNull<c_void>,
    /// See [`form_controls_collection_length`].
    pub form_controls_collection_length: unsafe extern "C" fn(collection: NonNull<c_void>) -> u32,
    /// See [`form_controls_collection_item`].
    pub form_controls_collection_item:
        unsafe extern "C" fn(collection: NonNull<c_void>, index: u32) -> RawNullableNodeRef,
    /// See [`fire_command_event`].
    pub fire_command_event: unsafe extern "C" fn(target: RawNodeRef, source: RawNodeRef, raw_command: usize) -> bool,
    /// See [`popover_step`].
    pub popover_step:
        unsafe extern "C" fn(element: RawNodeRef, step: PopoverStep, node: RawNullableNodeRef) -> RawNullableNodeRef,
    /// See [`fire_beforetoggle_event`].
    pub fire_beforetoggle_event: unsafe extern "C" fn(
        element: RawNodeRef,
        cancelable: bool,
        old_state_is_open: bool,
        source: RawNullableNodeRef,
    ) -> bool,
    /// See [`close_watcher_manager`].
    pub close_watcher_manager: unsafe extern "C" fn(window: RawEventTargetRef) -> NonNull<CloseWatcherManagerField>,
    /// See [`window_step`].
    pub window_step: unsafe extern "C" fn(window: RawEventTargetRef, step: WindowStep) -> bool,
    /// See [`fire_cancel_event`].
    pub fire_cancel_event: unsafe extern "C" fn(dialog: RawNodeRef, cancelable: bool) -> bool,
    /// See [`update_layout_for_caret_navigation`].
    pub update_layout_for_caret_navigation: unsafe extern "C" fn(node: RawNodeRef),
    /// See [`node_for_style_node`].
    pub node_for_style_node: unsafe extern "C" fn(document: RawNodeRef, style_node: u32) -> RawNullableNodeRef,
    /// See [`resolved_value`].
    pub resolved_value: unsafe extern "C" fn(element: RawNodeRef, property: u16) -> *const c_void,
    /// See [`inline_style_declarations`].
    pub inline_style_declarations: unsafe extern "C" fn(element: RawNodeRef) -> *const c_void,
    /// See [`fire_an_untrusted_synthetic_click_event`].
    pub fire_an_untrusted_synthetic_click_event: unsafe extern "C" fn(element: RawNodeRef),
    /// See [`focus_step`].
    pub focus_step: unsafe extern "C" fn(node: RawNodeRef, step: FocusStep, result: &mut RawNullableNodeRef) -> bool,
    /// See [`focus_action`].
    pub focus_action: unsafe extern "C" fn(node: RawNodeRef, action: FocusAction, other: RawNullableNodeRef, value: u8),
    /// See [`record_focus_within_state`].
    pub record_focus_within_state: unsafe extern "C" fn(elements: *const RawNodeRef, count: usize, matches: bool),
    /// See [`fullscreen_step`].
    pub fullscreen_step: unsafe extern "C" fn(node: RawNodeRef, step: FullscreenStep, flag: bool) -> bool,
    /// See [`fullscreen_node`].
    pub fullscreen_node: unsafe extern "C" fn(node: RawNodeRef, which: FullscreenNode) -> RawNullableNodeRef,
    /// See [`dialog_step`].
    pub dialog_step: unsafe extern "C" fn(dialog: RawNodeRef, step: DialogStep, flag: bool),
    /// See [`top_layer_step`].
    pub top_layer_step: unsafe extern "C" fn(node: RawNodeRef, step: TopLayerStep) -> bool,
    /// See [`details_step`].
    pub details_step: unsafe extern "C" fn(details: RawNodeRef, step: DetailsStep, flag: bool) -> RawNullableNodeRef,
    /// See [`marquee_step`].
    pub marquee_step: unsafe extern "C" fn(marquee: RawNodeRef, step: MarqueeStep, value: f64, generation: u64) -> f64,
    /// See [`queue_toggle_event_task`].
    pub queue_toggle_event_task: unsafe extern "C" fn(
        element: RawNodeRef,
        tracker: ToggleTaskTracker,
        old_state_is_open: bool,
        new_state_is_open: bool,
        source: RawNullableNodeRef,
    ) -> u64,
    /// See [`remove_task`].
    pub remove_task: unsafe extern "C" fn(task_id: u64),
    /// See [`option_step`].
    pub option_step: unsafe extern "C" fn(option: RawNodeRef, step: OptionStep),
    /// See [`select_step`].
    pub select_step:
        unsafe extern "C" fn(select: RawNodeRef, step: SelectStep, other: RawNullableNodeRef, flag: bool) -> bool,
    /// See [`request_select_dropdown`].
    pub request_select_dropdown:
        unsafe extern "C" fn(select: RawNodeRef, items: ak::Span<'_, SelectPickerItem>) -> bool,
    /// See [`select_type_ahead`].
    pub select_type_ahead: unsafe extern "C" fn(
        select: RawNodeRef,
        code_point: u32,
        count: usize,
        current: i64,
        label_at: TypeAheadLabelAt,
        context: *const c_void,
    ) -> i64,
    /// See [`data_list_step`].
    pub data_list_step: unsafe extern "C" fn(data_list: RawNodeRef, step: DataListStep, root: RawNodeRef),
    /// See [`source_step`].
    pub source_step: unsafe extern "C" fn(element: RawNodeRef, step: SourceStep, source: RawNodeRef) -> bool,
    /// See [`media_step`].
    pub media_step: unsafe extern "C" fn(element: RawNodeRef, step: MediaStep, argument: f64) -> bool,
    /// See [`media_position`].
    pub media_position: unsafe extern "C" fn(element: RawNodeRef, position: MediaPosition) -> f64,
    /// See [`queue_media_element_task`].
    pub queue_media_element_task: unsafe extern "C" fn(element: RawNodeRef, task: MediaTask, argument: u64),
    /// See [`media_buffered_ahead`].
    pub media_buffered_ahead: unsafe extern "C" fn(element: RawNodeRef) -> MediaBufferedAhead,
    /// See [`set_media_error`].
    pub set_media_error: unsafe extern "C" fn(element: RawNodeRef, code: u8, message: usize),
    /// See [`script_step`].
    pub script_step:
        unsafe extern "C" fn(element: RawNodeRef, step: ScriptStep, node: RawNullableNodeRef, string: usize) -> bool,
    /// See [`image_step`].
    pub image_step:
        unsafe extern "C" fn(node: RawNodeRef, step: ImageStep, string: usize, other: RawNullableNodeRef) -> f64,
    /// See [`image_request_step`].
    pub image_request_step: unsafe extern "C" fn(
        img: RawNodeRef,
        step: ImageRequestStep,
        cell: *mut c_void,
        string: usize,
        number: f64,
        document: RawNullableNodeRef,
    ) -> usize,
    /// See [`queue_image_continuation`].
    pub queue_image_continuation: unsafe extern "C" fn(
        img: RawNodeRef,
        core: &ImageCore,
        continuation: ImageContinuation,
        state: &ImageContinuationState,
    ) -> u64,
    /// See [`link_step`].
    pub link_step: unsafe extern "C" fn(link: RawNodeRef, step: LinkStep, argument: usize) -> bool,
    /// See [`rendered_text_box`].
    pub rendered_text_box:
        unsafe extern "C" fn(read: *const c_void, node: RawNodeRef, rendered_box: &mut RenderedTextBox),
    /// See [`aria_step`].
    pub aria_step: unsafe extern "C" fn(element: RawNodeRef, step: AriaStep) -> u8,
    /// See [`offset_parent_step`].
    pub offset_parent_step:
        unsafe extern "C" fn(read: *const c_void, element: RawNodeRef, step: OffsetParentStep) -> bool,
    /// See [`prepare_geometry_read`].
    pub prepare_geometry_read:
        unsafe extern "C" fn(element: RawNodeRef, read: GeometryRead, facts: &mut GeometryReadFacts),
    /// See [`scroll_step`].
    pub scroll_step: unsafe extern "C" fn(
        element: RawNodeRef,
        step: ScrollStep,
        arguments: &ScrollStepArguments,
        promise: *mut c_void,
    ) -> bool,
    /// See [`html_serialization_step`].
    pub html_serialization_step:
        unsafe extern "C" fn(node: RawNodeRef, step: HtmlSerializationStep, string: &mut usize) -> bool,
    /// See [`accessible_name_step`].
    pub accessible_name_step: unsafe extern "C" fn(
        context: *const c_void,
        node: RawNodeRef,
        step: AccessibleNameStep,
        string: &mut usize,
    ) -> bool,
    /// See [`accessible_name_elements`].
    pub accessible_name_elements: unsafe extern "C" fn(
        element: RawNodeRef,
        elements: AccessibleNameElements,
        list: *mut c_void,
        append: unsafe extern "C" fn(list: *mut c_void, node: RawNodeRef),
    ),
    /// See [`directionality_step`].
    pub directionality_step: unsafe extern "C" fn(node: RawNodeRef, step: DirectionalityStep) -> u8,
    /// See [`cached_text_segmenter`].
    pub cached_text_segmenter:
        unsafe extern "C" fn(text: RawNodeRef, granularity: TextSegmenterGranularity) -> NonNull<c_void>,
}

/// The callbacks through which the presentational hints of elements reach C++: the steps of the C++ classes that have
/// them, see element_steps.rs, and the list of hints that C++ collects.
#[repr(C)]
pub struct PresentationalHintHooks {
    /// Whether an attribute of the element whose qualified name is the string whose raw word is `name` is a
    /// presentational hint for it, as its C++ class says. Runs no script.
    pub is_presentational_hint: unsafe extern "C" fn(element: RawNodeRef, name: usize) -> bool,
    /// Appends the presentational hints that the C++ class of the element maps its attributes to, to `list`. Runs no
    /// script.
    pub apply_presentational_hints: unsafe extern "C" fn(element: RawNodeRef, list: *mut c_void),
    /// Appends `hints`, whose references to their values pass to C++, to `list`. Runs no script.
    pub append_presentational_hints:
        unsafe extern "C" fn(list: *mut c_void, hints: ak::Span<'_, FfiPresentationalHint>),
}

// What the character_data_replaced hook runs, a bit each in its steps byte.

/// Run the children changed steps for the node's parent.
pub const CHARACTER_DATA_RUN_CHILDREN_CHANGED_STEPS: u8 = 1 << 1;
/// The data is not what it was, so its style, its layout and its version move.
pub const CHARACTER_DATA_DATA_CHANGED: u8 = 1 << 2;
/// The spelling markers of the document changed with the data, see editing/spelling.rs.
pub const CHARACTER_DATA_SPELLING_MARKERS_CHANGED: u8 = 1 << 3;
/// The writing suggestion of the document showed in the node, so queue the check whether the caret is still at it, see
/// editing/writing_suggestions.rs.
pub const CHARACTER_DATA_WRITING_SUGGESTION_SELECTION_CHECK: u8 = 1 << 4;

// The steps of handling attribute changes that the attribute_changed hook runs, a bit each in its steps byte, and what
// the values it is given are.

/// The old value is null.
pub const ATTRIBUTE_CHANGE_OLD_VALUE_IS_NULL: u8 = 1 << 0;
/// The new value is null.
pub const ATTRIBUTE_CHANGE_NEW_VALUE_IS_NULL: u8 = 1 << 1;
/// Enqueue a custom element callback reaction with callback name "attributeChangedCallback".
pub const ATTRIBUTE_CHANGE_ENQUEUE_CUSTOM_ELEMENT_REACTION: u8 = 1 << 3;
/// Run the attribute change steps, but for what attributes.rs does after the hook returns.
pub const ATTRIBUTE_CHANGE_RUN_ATTRIBUTE_CHANGE_STEPS: u8 = 1 << 4;
/// Tell the style engine of the change, as the attribute change steps do, where no attribute change steps act on it.
pub const ATTRIBUTE_CHANGE_TELL_STYLE_ENGINE: u8 = 1 << 5;
/// The old and the new value are the same, or both null.
pub const ATTRIBUTE_CHANGE_VALUE_IS_UNCHANGED: u8 = 1 << 6;
/// The bits that name steps to run, rather than what the values are.
pub(super) const ATTRIBUTE_CHANGE_STEPS: u8 = ATTRIBUTE_CHANGE_ENQUEUE_CUSTOM_ELEMENT_REACTION
    | ATTRIBUTE_CHANGE_RUN_ATTRIBUTE_CHANGE_STEPS
    | ATTRIBUTE_CHANGE_TELL_STYLE_ENGINE;

/// The registered table, which C++ sets once, before any node exists, and never changes after that.
#[repr(transparent)]
struct RegisteredHooks(UnsafeCell<Option<&'static DomHooks>>);

// SAFETY: The table is set once, before any node exists, and only the main thread, which made every node since, reads
//         it.
unsafe impl Sync for RegisteredHooks {}

static HOOKS: RegisteredHooks = RegisteredHooks(UnsafeCell::new(None));

#[inline(always)]
fn insertion_hooks<I: Inserter>(main_thread: &mut MainThread<'_>) -> &'static InsertionHooks {
    let hooks = hooks(main_thread);
    match I::KIND {
        InsertionKind::Dom => &hooks.insertion,
        InsertionKind::Parser => &hooks.parser_insertion,
    }
}

/// Tells the editing history of `document`, if it has one, of a mutation, and answers whether its style engine may have
/// deferred a style change event to consume before one.
#[inline(always)]
fn notify_editing_history_and_check_deferred_style_change_event(document: NodeRef) -> bool {
    // NB: Mutations during a recorded editing command must go through the Editing proxy functions.
    if document.document_core().flags() & DOCUMENT_HAS_EDITING_HISTORY != 0 {
        crate::editing::history::notify_dom_mutation(document);
    }
    document.document_core().may_have_deferred_style_change_event()
}

#[inline]
fn hooks(_main_thread: &mut MainThread<'_>) -> &'static DomHooks {
    // SAFETY: Nothing writes the table after the first node exists, see RegisteredHooks.
    unsafe { *HOOKS.0.get() }.expect("the DOM hooks are registered before any node exists")
}

/// Registers the DOM's callbacks.
///
/// # Safety
///
/// No node may exist yet, and the call must be made on the main thread, before any other thread starts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_register_hooks(hooks: &'static DomHooks) {
    super::element_steps::verify_class_steps();
    // SAFETY: Guaranteed by the caller.
    unsafe {
        super::node_class::add_cxx_class_steps();
        *HOOKS.0.get() = Some(hooks);
    }
}

/// What the DOM's algorithms do as they insert `node` into `parent`, before step 4.2, after step 4.1 has emptied a
/// DocumentFragment: tell the editing history of the document of `parent` of the mutation, and consume the deferred
/// style change events of the documents of `parent` and `node`. The parser's insertions leave this out, see
/// InsertionKind::Parser.
///
/// `node` is null for nodes that are inserted as the children of a DocumentFragment no one can observe, which is not
/// made.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn begin_insertion(main_thread: &mut MainThread<'_>, parent: NodeRef, node: Option<NodeRef>) {
    // OPTIMIZATION: The document flags tell when there is neither an editing history to tell nor a deferred style
    //               change event to consume.
    let parent_document = parent.document();
    let node_document = node
        .map(|node| node.document())
        .filter(|&document| document != parent_document);
    if !notify_editing_history_and_check_deferred_style_change_event(parent_document)
        && !node_document.is_some_and(|document| document.document_core().may_have_deferred_style_change_event())
    {
        return;
    }
    // SAFETY: The callback is called on the main thread with live nodes, which the caller roots.
    unsafe { (hooks(main_thread).begin_insertion)(parent, node.into()) }
}

/// Step 12 of inserting nodes, for `nodes`, the nodes of staticNodeList whose class has post-connection steps: runs
/// the post-connection steps with each node that is connected as its turn comes. The callback roots the nodes before it
/// runs any step.
/// https://dom.spec.whatwg.org/#concept-node-insert
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn run_post_connection_steps(main_thread: &mut MainThread<'_>, nodes: &[NodeRef]) {
    // SAFETY: The callback is called on the main thread with live nodes, which it roots before anything can collect
    //         them.
    unsafe { (hooks(main_thread).run_post_connection_steps)(ak::Span::new(nodes)) }
}

/// Schedules the list item renumbering that inserting `nodes`, one of which is an li element, causes, for the DOM's
/// algorithms. The parser's insertions leave the list numbering alone, see InsertionKind::Parser.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn schedule_list_item_renumbering(main_thread: &mut MainThread<'_>, nodes: &[NodeRef]) {
    // SAFETY: The callback is called on the main thread with live nodes, which the caller roots.
    unsafe { (hooks(main_thread).schedule_list_item_renumbering)(ak::Span::new(nodes)) }
}

/// Schedules the renumbering of the list of the list owner of `element`, the nearest ol, ul or menu element among its
/// ancestors, if it has one.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn schedule_list_item_renumbering_for_list_owner(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).schedule_list_item_renumbering_for_list_owner)(element) }
}

/// Makes `document` publish the areas of the image maps of its images again before its next layout.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn image_map_areas_need_publication(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.image_map_areas_need_publication)(document) }
}

/// Tells the page of the title of `document`, which may have changed, where the document is the active document of a
/// traversable navigable.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn document_title_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.document_title_changed)(document) }
}

/// Has the painted output of `element`, a form-associated element, follow its disabled state, which may have changed.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn disabled_state_may_have_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live form-associated element.
    unsafe { (hooks(main_thread).element_steps.disabled_state_may_have_changed)(element) };
}

/// Tells the systems whose state C++ keeps that the form owner of `element`, a form-associated element, went from
/// `old_form` to another: the past names map of `old_form`, the version of the form controls of the document, and the
/// radio button group of an input element.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn form_owner_changed(main_thread: &mut MainThread<'_>, element: NodeRef, old_form: Option<NodeRef>) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.form_owner_changed)(element, old_form.into()) };
}

/// Enqueues a custom element callback reaction with `element`, a form-associated custom element, callback name
/// "formAssociatedCallback", and « `form` ».
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn enqueue_form_associated_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    form: Option<NodeRef>,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe {
        (hooks(main_thread)
            .element_steps
            .enqueue_form_associated_callback_reaction)(element, form.into());
    }
}

/// Tells `document` that a form or fieldset element was connected to it.
///
/// Allocates nothing. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn set_has_form_or_fieldset_element(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.set_has_form_or_fieldset_element)(document) };
}

/// Fires a click event at `control`, the labeled control of `label`, a label element whose activation behavior runs for
/// `event`, a MouseEvent, as other browsers do: a copy of `event` that keeps its properties, with its offsets relative
/// to `control`. Answers false, and fires nothing, for a click that ended a drag selection, which leaves the selected
/// text of the label as it is.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn click_labeled_control(
    main_thread: &mut MainThread<'_>,
    label: NodeRef,
    event: EventRef,
    control: NodeRef,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live label, event and control.
    unsafe { (hooks(main_thread).element_steps.click_labeled_control)(label, event, control) }
}

/// Has the style engine restyle `element`, whose validity may have changed, and the elements whose style depends on it.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn invalidate_style_after_validity_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.invalidate_style_after_validity_change)(element) };
}

/// Whether `document` is fully active.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn is_fully_active(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.is_fully_active)(document) }
}

/// Whether `button`, a button element, is the cancel button of a search field, which is the
/// ::-webkit-search-cancel-button of its shadow host.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn is_search_cancel_button(main_thread: &mut MainThread<'_>, button: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.is_search_cancel_button)(button) }
}

/// Which of the VALIDITY_* bits of html/constraint_validation.rs in `wanted` `element`, an input element, is suffering
/// from, among being missing in the Radio Button and File Upload states, a type mismatch, a pattern mismatch and bad
/// input, which C++ works out.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#definitions
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn constraint_flags(main_thread: &mut MainThread<'_>, element: NodeRef, wanted: u16) -> u16 {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.constraint_flags)(element, wanted) }
}

/// A step that C++ takes for an input element, whose user interface, selected files and radio button group C++ keeps,
/// see [`input_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputStep {
    /// Updates what shows the checkedness of the target, which just changed to the flag: its style, its accessibility
    /// data and its painting.
    CheckednessChanged,
    /// CheckednessChanged for a target that the fragment parser just made and has not inserted yet, which is not
    /// connected and has no style and no box, so that only its accessibility data can show its checkedness.
    CheckednessOfNewElementChanged,
    /// Updates what shows the indeterminateness of the target, which just changed to the flag: its style, its
    /// accessibility data and its painting.
    IndeterminatenessChanged,
    /// Empties the list of selected files of the target, where it has one.
    EmptySelectedFiles,
    /// Empties the list of selected files of the target, as setting its value to the empty string in the filename mode
    /// does, and updates its shadow tree.
    ClearSelectedFiles,
    /// Has the target, whose value a script just set, show it: its text node, its selection and its shadow tree. The
    /// flag says whether the value changed.
    ShowValueSetByScript,
    /// Has the target, whose value the reset or clear algorithm just set, show it, as for ShowValueSetByScript. The
    /// flag says whether the value changed.
    ShowResetValue,
    /// Fires the input event that a change of the value of the target that the user made fires. The event is dispatched
    /// synchronously, so this step runs script, which can change the value and the checkedness of the target again.
    /// The flag says that the user typed the value as text, so the event has the insertText input type and the value as
    /// its data.
    UserInteractionDidChangeValue,
    /// Forgets the undo history of the target, a text control whose value a script sets.
    ForgetUndoHistory,
    /// Shows or hides the decorations of the text input of the target, which follow its relevant value.
    UpdateTextInputDecorations,
    /// Makes the text node of the editor of the target, a text input, where it has an editor but no text node yet, so
    /// that the node can hold the raw text that is about to be written.
    EnsureTextNode,
    /// Whether the value of the target parses as a URL.
    ValueParsesAsAURL,
    /// Updates the shadow tree of the target for its value.
    UpdateShadowTree,
    /// Fires an event named change at the target, with the bubbles attribute initialized to true. Runs script.
    FireChangeEvent,
    /// Whether parsing the relevant value of the target as a CSS color value succeeds.
    RelevantValueParsesAsACSSColor,
    /// Fires an event named input at the target, with the bubbles and composed attributes initialized to true. Runs
    /// script.
    FireInputEvent,
    /// Shows the picker of the target, if applicable.
    /// https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
    ShowThePickerIfApplicable,
    /// Fetches the image of the target, an input element, for its src attribute, where it is in the Image Button state.
    /// The flag says that its type attribute just changed back to that state, for which the image is fetched only where
    /// the src attribute changed since the last time.
    /// https://html.spec.whatwg.org/multipage/input.html#attr-input-src
    HandleSrcAttribute,
    /// Has the target show its placeholder attribute, which changed.
    PlaceholderAttributeChanged,
    /// Gives the text node of the target the maximum length its maxlength attribute says, where that applies.
    HandleMaxlengthAttribute,
    /// Has layout take the default preferred size of the target again, which an attribute changed.
    DefaultPreferredSizeAttributeChanged,
    /// Has the target show the suggestions of its suggestions source element, which changed.
    SuggestionsSourceElementChanged,
    /// Notes that the picker of the target, which the user closed, is no longer open.
    ClosePicker,
}

/// What a part of a date and time that the formatter of the user's locale writes holds, as C++ hands it to Rust: a
/// component of the date and time, or a literal between them.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimePartKind {
    Literal,
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    DayPeriod,
}

/// The components of a date and time that [`format_date_time_parts`] formats: the year, numeric.
pub const DATE_TIME_PATTERN_YEAR: u8 = 1 << 0;
/// The month, two-digit.
pub const DATE_TIME_PATTERN_MONTH: u8 = 1 << 1;
/// The day, two-digit.
pub const DATE_TIME_PATTERN_DAY: u8 = 1 << 2;
/// The hour, two-digit.
pub const DATE_TIME_PATTERN_HOUR: u8 = 1 << 3;
/// The minute, two-digit.
pub const DATE_TIME_PATTERN_MINUTE: u8 = 1 << 4;
/// The second, two-digit.
pub const DATE_TIME_PATTERN_SECOND: u8 = 1 << 5;

/// The parts that the date and time formatter of the default locale writes for each moment of `samples`, in
/// milliseconds since the epoch, in UTC, with the components that `pattern` names, of the DATE_TIME_PATTERN flags,
/// leaving out the parts of other kinds than [`DateTimePartKind`] has. Each part comes with the index of its moment in
/// `samples`. One formatter formats all of them.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn format_date_time_parts(
    main_thread: &mut MainThread<'_>,
    pattern: u8,
    samples: &[f64],
) -> Vec<(usize, DateTimePartKind, ak::Utf16String)> {
    unsafe extern "C" fn on_part(context: *mut c_void, sample: usize, kind: DateTimePartKind, value: usize) {
        // SAFETY: The context is the list below, and C++ hands over the string.
        unsafe {
            (*context.cast::<Vec<(usize, DateTimePartKind, ak::Utf16String)>>()).push((
                sample,
                kind,
                ak::Utf16String::from_raw_owned(value),
            ));
        }
    }
    let mut parts = Vec::new();
    // SAFETY: The callback is called on the main thread, reads the samples only during the call, and calls on_part
    //         before it returns.
    unsafe {
        (hooks(main_thread).element_steps.format_date_time_parts)(
            pattern,
            samples.as_ptr(),
            samples.len(),
            (&raw mut parts).cast(),
            on_part,
        );
    }
    parts
}

/// Runs `step` for `input`, with `flag` as `step` says.
///
/// Allocates and changes the shadow tree of `input`. Runs no script, but for UserInteractionDidChangeValue,
/// FireChangeEvent and FireInputEvent, which run script, so a caller must read the state of `input` again after them.
#[inline]
pub(crate) fn input_step(main_thread: &mut MainThread<'_>, input: NodeRef, step: InputStep, flag: bool) -> bool {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.input_step)(input, step, flag) }
}

/// Sets the type attribute state of `input` to `new_state`, a state other than the one it is in, and updates its
/// rendering and behavior to that state: its style, its box, its image, its shadow tree, its radio button group and
/// what its form owner shows as its default button, as step 4 of the input type change steps does.
/// https://html.spec.whatwg.org/multipage/input.html#input-type-change
///
/// Allocates and changes the shadow tree of `input`. Runs no script.
#[inline]
pub(crate) fn input_type_changed(main_thread: &mut MainThread<'_>, input: NodeRef, new_state: u8) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.input_type_changed)(input, new_state) }
}

/// A step that C++ takes for a textarea element, whose user interface C++ keeps, see [`text_area_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAreaStep {
    /// Has the target, whose API value changed, show it: its text node, its placeholder and its style.
    ShowValue,
    /// Has the target, whose value the reset algorithm just set, show it, as for ShowValue.
    ShowResetValue,
    /// Has the target, whose value the clear algorithm just set, show it in its text node and its placeholder.
    ShowClearedValue,
    /// Fires a change event at the target, which bubbles.
    FireChangeEvent,
    /// Fires the input event of the clear algorithm at the target.
    FireClearInputEvent,
    /// Forgets the undo history of the target, a text control whose value a script sets.
    ForgetUndoHistory,
}

/// Runs `step` for `text_area`.
///
/// Allocates and changes the shadow tree of `text_area`. Runs script for FireChangeEvent and FireClearInputEvent, and no
/// script for the other steps.
#[inline]
pub(crate) fn text_area_step(main_thread: &mut MainThread<'_>, text_area: NodeRef, step: TextAreaStep) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.text_area_step)(text_area, step) }
}

/// A step that C++ takes for a text control, an input or textarea element, whose cursor, rendering and events C++
/// keeps, see [`text_control_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextControlStep {
    /// Scrolls the cursor of the target into view, which ends a reveal of it that an edit left pending.
    ScrollCursorIntoView,
    /// Responds to a change of the selection of the target that the source made: queues an element task to fire a
    /// select event at the target where the flag says so, ends typing coalescence in the editing history, schedules a
    /// selectionchange event, and repaints the target.
    SelectionWasChanged,
    /// Restyles the target, whose directionality may have changed with its relevant value.
    InvalidateStyleAfterDirectionalityChange,
    /// Focuses the target without scrolling it into view.
    FocusWithoutScrolling,
    /// Tells the page that the user interacted with the target, which offers the credentials of a request with
    /// conditional mediation for a target with the "webauthn" autofill token.
    UserInteractedWithWebAuthenticationField,
    /// Selects all the text of the target, as the user does.
    SelectAll,
}

/// Runs `step` for `text_control`, with `flag` and `source` as `step` says.
///
/// Can run script for FocusWithoutScrolling, and allocates. The other steps run no script, and leave the tree as it is.
#[inline]
pub(crate) fn text_control_step(
    main_thread: &mut MainThread<'_>,
    text_control: NodeRef,
    step: TextControlStep,
    flag: bool,
    source: SelectionSource,
) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.text_control_step)(text_control, step, flag, source) }
}

/// A string that C++ works out for an input element, see [`input_string`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputString {
    /// The result of running update a color well control color for the target, given the value.
    /// https://html.spec.whatwg.org/multipage/input.html#update-a-color-well-control-color
    UpdateColorWellControlColor,
    /// The value of the target in the filename mode: "C:\fakepath\" followed by the name of the first selected file,
    /// or the empty string where it has none.
    /// https://html.spec.whatwg.org/multipage/input.html#dom-input-value-filename
    Filename,
}

/// The string `string` of `input`, given `value`.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn input_string(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    string: InputString,
    value: ak::Utf16String,
) -> ak::Utf16String {
    // SAFETY: The callback is called on the main thread with a live element and one reference to the string, and
    //         passes one reference to the string it returns to the caller.
    unsafe {
        ak::Utf16String::from_raw_owned((hooks(main_thread).element_steps.input_string)(
            input,
            string,
            value.into_raw(),
        ))
    }
}

/// Fires a cancelable beforeinput event at `input`, an input element whose value the user steps to `value`, and answers
/// whether the stepping goes ahead: whether the event was not canceled, and left the node document of `input` fully
/// active and `input` in its type attribute state and mutable.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn before_stepping_by_user_interaction(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: ak::Utf16String,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live element and one reference to the string.
    unsafe { (hooks(main_thread).element_steps.before_stepping_by_user_interaction)(input, value.into_raw()) }
}

/// A step that C++ takes for a form element or one of its controls, whose events, constraints and rendering C++ keeps,
/// see [`form_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormStep {
    /// Fires an event named submit at the target, a form, using SubmitEvent, with the submitter attribute initialized
    /// to the other node, the bubbles attribute initialized to true, and the cancelable attribute initialized to true,
    /// and answers whether the event was not canceled.
    FireSubmitEvent,
    /// Fires an event named reset at the target, a form, with the bubbles and cancelable attributes initialized to
    /// true, and answers whether the event was not canceled.
    FireResetEvent,
    /// Fires an event named invalid at the target, with the cancelable attribute initialized to true, and answers
    /// whether the event was not canceled.
    FireInvalidEvent,
    /// Reports the problems with the constraints of the target to the user, and answers whether it did.
    ShowValidationMessage,
    /// Sets the user validity of the target, a submittable element, to the flag, where it has one.
    SetUserValidity,
    /// Answers whether the active sandboxing flag set of the target, a document, has its sandboxed forms browsing
    /// context flag set.
    IsSandboxedForms,
    /// Answers whether the target, a default button, has activation behavior.
    HasActivationBehavior,
    /// Restyles the target, whose :default state was the flag, as it may have changed.
    InvalidateStyleAfterDefaultStateChange,
    /// Answers the checkedness of the target, an input element.
    Checkedness,
    /// Answers whether the directionality of the target, an element, is 'ltr'.
    HasLtrDirectionality,
    /// Answers whether the target, a document, has completely loaded.
    IsCompletelyLoaded,
}

/// Runs `step` for `target`, with `other` and `flag` as `step` says.
///
/// Can run script, allocate and change the tree, where `step` fires an event or clicks.
#[inline]
pub(crate) fn form_step(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    step: FormStep,
    other: Option<NodeRef>,
    flag: bool,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.form_step)(target, step, other.into(), flag) }
}

/// A string that C++ works out for a form element or one of its controls, see [`form_string`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormString {
    /// The name of the character encoding of the target, a document.
    /// https://dom.spec.whatwg.org/#concept-document-encoding
    DocumentEncoding,
    /// The URL of the target, a document, serialized.
    /// https://dom.spec.whatwg.org/#concept-document-url
    DocumentUrl,
    /// The optional value of the target, a submit button whose class keeps its value in C++.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
    OptionalValue,
    /// The value of the target, a form control whose class keeps its value in C++.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
    Value,
}

/// The string `string` of `target`, or none where it is null.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn form_string(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    string: FormString,
) -> Option<ak::Utf16String> {
    // SAFETY: The callback is called on the main thread with a live node, and passes one reference to the string it
    //         returns to the caller.
    let raw = unsafe { (hooks(main_thread).element_steps.form_string)(target, string) };
    // SAFETY: See above.
    (raw != 0).then(|| unsafe { ak::Utf16String::from_raw_owned(raw) })
}

/// Fires an event named formdata at `form` using FormDataEvent, with the formData attribute initialized to the FormData
/// object whose cell starts at `form_data` and the bubbles attribute initialized to true.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-the-form-data-set
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn fire_formdata_event(main_thread: &mut MainThread<'_>, form: NodeRef, form_data: NonNull<c_void>) {
    // SAFETY: The callback is called on the main thread with a live form and a live FormData object.
    unsafe { (hooks(main_thread).element_steps.fire_formdata_event)(form, form_data) }
}

/// The cells of the Files in the list of selected files of `input`, an input element in the File Upload state, in
/// order, which the input element keeps alive.
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-type-file-selected
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn selected_files(main_thread: &mut MainThread<'_>, input: NodeRef) -> Vec<NonNull<c_void>> {
    unsafe extern "C" fn on_file(context: *mut c_void, file: NonNull<c_void>) {
        // SAFETY: The context is the list below.
        unsafe { (*context.cast::<Vec<NonNull<c_void>>>()).push(file) };
    }
    let mut files = Vec::new();
    // SAFETY: The callback is called on the main thread with a live input element, and calls on_file before it
    //         returns.
    unsafe { (hooks(main_thread).element_steps.selected_files)(input, (&raw mut files).cast(), on_file) };
    files
}

/// What the submission value of a form-associated custom element is.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceSubmissionValueKind {
    /// Null.
    Null,
    /// A list of entries, which C++ appended to the entry list.
    Entries,
    /// A File, whose cell C++ lends.
    File,
    /// A string, a raw AK::Utf16String that C++ hands over.
    String,
}

/// The submission value of a form-associated custom element, as C++ returns it.
#[repr(C)]
pub struct FaceSubmissionValue {
    pub kind: FaceSubmissionValueKind,
    pub file: *mut c_void,
    pub string: usize,
}

/// The submission value of `element`, a form-associated custom element, which C++ keeps. Where it is a list of entries,
/// C++ appends each of them to the entry list `entry_list` and answers Entries.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-submission-value
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn face_submission_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    entry_list: NonNull<c_void>,
) -> FaceSubmissionValue {
    // SAFETY: The callback is called on the main thread with a live element and a live entry list.
    unsafe { (hooks(main_thread).element_steps.face_submission_value)(element, entry_list) }
}

/// The navigable that C++ chose for a form submission.
#[repr(C)]
pub struct ChosenNavigable {
    /// The cell of the HTML::Navigable, or null.
    pub navigable: *mut c_void,
    /// Whether the form document equals the active document of the navigable.
    pub active_document_is_form_document: bool,
}

/// Gets the target of `form` given `form_target`, and its noopener given `url` and the target, and answers the
/// targetNavigable that applying the rules for choosing a navigable given the target, the navigable of `form_document`
/// and the noopener return, if any, with whether `form_document` equals its active document.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn choose_a_navigable_for_form(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    form_document: NodeRef,
    form_target: Option<&ak::Utf16String>,
    url: &liburl_rust::Url,
) -> Option<(NonNull<c_void>, bool)> {
    let url = liburl_rust::RustUrl::from_url(url);
    // SAFETY: The callback is called on the main thread with live nodes, and a string and a URL that live for the
    //         call.
    let chosen = unsafe {
        (hooks(main_thread).element_steps.choose_a_navigable_for_form)(
            form,
            form_document,
            form_target.map_or(0, ak::Utf16String::raw_identity),
            (&raw const url).cast(),
        )
    };
    Some((NonNull::new(chosen.navigable)?, chosen.active_document_is_form_document))
}

/// The request content-types of a POST resource, as HTML::POSTResource::RequestContentType numbers them.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#post-resource-request-content-type
pub const REQUEST_CONTENT_TYPE_URLENCODED: u8 = 0;
pub const REQUEST_CONTENT_TYPE_MULTIPART_FORM_DATA: u8 = 1;
pub const REQUEST_CONTENT_TYPE_TEXT_PLAIN: u8 = 2;

/// The POST resource of a form navigation.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#post-resource
#[repr(C)]
pub struct FormPostResource {
    /// The request body, a byte sequence that lives for the call.
    pub request_body: *const u8,
    pub request_body_length: usize,
    /// The request content-type, as HTML::POSTResource::RequestContentType numbers it.
    pub request_content_type: u8,
    /// The multipart/form-data boundary string, a raw AK::Utf16String, or 0 for any other content-type.
    pub boundary: usize,
}

/// What plan_form_navigation navigates with.
#[repr(C)]
pub struct FormNavigation {
    /// The cell of the HTML::Navigable.
    pub target_navigable: NonNull<c_void>,
    /// The cell of the liburl_rust::RustUrl.
    pub url: *const c_void,
    /// The POST resource, or null.
    pub post_resource: *const FormPostResource,
    /// The entry list, which C++ takes.
    pub entry_list: NonNull<c_void>,
    /// Whether historyHandling is "replace", rather than "auto".
    pub replace: bool,
    /// Whether referrerPolicy is "no-referrer", rather than the empty string.
    pub no_referrer: bool,
    /// The userInvolvement, as HTML::UserNavigationInvolvement numbers it.
    pub user_involvement: u8,
}

/// Queues an element task on the DOM manipulation task source given `form` that sets its planned navigation to null
/// and navigates as `navigation` says, using the node document of `form`, and answers the id of the task. Navigations
/// to the target navigable from javascript: URLs that are queued are canceled first, where the URL is not one.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#plan-to-navigate
///
/// Allocates and queues a task. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn plan_form_navigation(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    navigation: &FormNavigation,
    submitter: NodeRef,
) -> u64 {
    // SAFETY: The callback is called on the main thread with a live form and a navigation whose parts live for the
    //         call, and takes the entry list.
    unsafe { (hooks(main_thread).element_steps.plan_form_navigation)(form, navigation, submitter) }
}

/// A new HTMLFormControlsCollection that C++ allocates for the elements IDL attribute of `form`, as the start of its
/// cell.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
///
/// Allocates from the heap. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn create_form_controls_collection(main_thread: &mut MainThread<'_>, form: NodeRef) -> NonNull<c_void> {
    // SAFETY: The callback is called on the main thread with a live form.
    unsafe { (hooks(main_thread).element_steps.create_form_controls_collection)(form) }
}

/// The number of nodes represented by the HTMLFormControlsCollection whose cell starts at `collection`, which C++ keeps
/// in its own order until the tree or the form controls change.
/// https://dom.spec.whatwg.org/#dom-htmlcollection-length
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn form_controls_collection_length(main_thread: &mut MainThread<'_>, collection: NonNull<c_void>) -> u32 {
    // SAFETY: The callback is called on the main thread with a live collection.
    unsafe { (hooks(main_thread).element_steps.form_controls_collection_length)(collection) }
}

/// The node at `index` in the HTMLFormControlsCollection whose cell starts at `collection`, if any.
/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn form_controls_collection_item(
    main_thread: &mut MainThread<'_>,
    collection: NonNull<c_void>,
    index: u32,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live collection.
    unsafe { (hooks(main_thread).element_steps.form_controls_collection_item)(collection, index) }.into()
}

/// Fires an event named command at `target`, using CommandEvent, with its command attribute initialized to `command`,
/// its source attribute initialized to `source`, a button element, and its cancelable attribute initialized to true,
/// and answers whether it was not canceled.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element:activation-behaviour
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn fire_command_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    source: NodeRef,
    command: &ak::Utf16String,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live target and source, and takes the reference to the
    //         command it is given.
    unsafe { (hooks(main_thread).element_steps.fire_command_event)(target, source, command.clone().into_raw()) }
}

/// A step that C++ takes for the popover algorithms in Rust, see [`popover_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverStep {
    /// Sets the implicit anchor element of the element to the node, or to null.
    SetImplicitAnchorElement,
    /// Tells the style engine that the popover visibility state of the element is now showing.
    VisibilityStateChangedToShowing,
    /// Tells the style engine that the popover visibility state of the element is now hidden.
    VisibilityStateChangedToHidden,
}

/// Runs `step` for `element`, with `node`, and answers what the step answers, or none.
///
/// Can run script, allocate and change the tree where the step runs the focusing steps. The other steps run no script
/// and leave the tree as it is.
#[inline]
pub(crate) fn popover_step(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    step: PopoverStep,
    node: Option<NodeRef>,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.popover_step)(element, step, node.into()) }.into()
}

/// Fires an event named beforetoggle at `element`, using ToggleEvent, with the cancelable attribute initialized to
/// `cancelable`, the oldState attribute initialized to "open" where `old_state_is_open` says so and to "closed"
/// otherwise, the newState attribute initialized to the other of the two, and the source attribute initialized to
/// `source`, and answers the result of firing it.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn fire_beforetoggle_event(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    cancelable: bool,
    old_state_is_open: bool,
    source: Option<NodeRef>,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe {
        (hooks(main_thread).element_steps.fire_beforetoggle_event)(
            element,
            cancelable,
            old_state_is_open,
            source.into(),
        )
    }
}

/// The close watcher manager field of `window`, a Window, see html/close_watcher.rs.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn close_watcher_manager(
    main_thread: &mut MainThread<'_>,
    window: EventTargetRef,
) -> NonNull<CloseWatcherManagerField> {
    // SAFETY: The callback is called on the main thread with a live window.
    unsafe { (hooks(main_thread).element_steps.close_watcher_manager)(window) }
}

/// A step that C++ takes for a Window, see [`window_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowStep {
    /// Answers whether the associated Document of the window is fully active.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
    AssociatedDocumentIsFullyActive,
    /// Answers whether the window has a navigable that has been destroyed, as that of a removed iframe is.
    NavigableHasBeenDestroyed,
    /// Answers whether the window has history-action activation.
    /// https://html.spec.whatwg.org/multipage/interaction.html#history-action-activation
    HasHistoryActionActivation,
    /// Consumes history-action user activation given the window.
    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-history-action-user-activation
    ConsumeHistoryActionUserActivation,
}

/// Runs `step` for `window`, a Window, and answers what the step answers, or false.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn window_step(main_thread: &mut MainThread<'_>, window: EventTargetRef, step: WindowStep) -> bool {
    // SAFETY: The callback is called on the main thread with a live window.
    unsafe { (hooks(main_thread).element_steps.window_step)(window, step) }
}

/// Fires an event named cancel at `dialog`, a dialog element, with the cancelable attribute initialized to
/// `cancelable`, and answers the result of firing it.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn fire_cancel_event(main_thread: &mut MainThread<'_>, dialog: NodeRef, cancelable: bool) -> bool {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.fire_cancel_event)(dialog, cancelable) }
}

/// Updates the layout of the document of `node`, where `node` is connected, as caret navigation reads it, and catches up
/// with the animations whose style a throttled update skipped that `node` and its subtree show.
///
/// Allocates and updates the layout. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn update_layout_for_caret_navigation(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.update_layout_for_caret_navigation)(node) }
}

/// The node of `document` that the style engine identifies as `style_node`, if any: the node a row of the document's
/// layout stands for.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn node_for_style_node(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    style_node: u32,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.node_for_style_node)(document, style_node) }.into()
}

/// The resolved value of the property numbered `property` of `element`, which C++ resolves as getComputedStyle() would,
/// or none where it has none.
///
/// Allocates, and can update the style and layout of the document. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn resolved_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    property: u16,
) -> Option<RetainedStyleValueData> {
    // SAFETY: The callback is called on the main thread with a live element.
    let value = unsafe { (hooks(main_thread).element_steps.resolved_value)(element, property) };
    // SAFETY: A value that is not null is a style value whose reference passes to this call.
    (!value.is_null()).then(|| RetainedStyleValueData::from_arc(unsafe { StyleValueArc::from_raw(value.cast()) }))
}

/// The declarations of the style attribute of `element`, or none where it has none.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn inline_style_declarations(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> Option<SharedDeclarationBlock> {
    // SAFETY: The callback is called on the main thread with a live element.
    let block = unsafe { (hooks(main_thread).element_steps.inline_style_declarations)(element) };
    // SAFETY: A block that is not null is the live block of the element, which nothing changes during this call.
    (!block.is_null()).then(|| unsafe { &*block.cast::<DeclarationBlock>() }.data())
}

/// What the editing algorithms ask of the resolved value of the 'display' of an element, or none where it has none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResolvedDisplay {
    pub has_value: bool,
    pub is_none: bool,
    pub is_inline_outside: bool,
    pub is_flow_inside: bool,
    pub is_flow_root_inside: bool,
    pub is_table_inside: bool,
    pub is_block_outside: bool,
    pub is_flex_inside: bool,
    pub is_grid_inside: bool,
}

/// The resolved value of the 'display' of `element`, as the editing algorithms read it.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn resolved_display(main_thread: &mut MainThread<'_>, element: NodeRef) -> ResolvedDisplay {
    let Some(value) = resolved_value(main_thread, element, property_id::DISPLAY) else {
        return ResolvedDisplay::default();
    };
    let StyleValueData::Display { raw } = *value.data() else {
        return ResolvedDisplay::default();
    };
    let display = FfiDisplay::from_raw(raw);
    ResolvedDisplay {
        has_value: true,
        is_none: display.is_none(),
        is_inline_outside: display.is_inline_outside(),
        is_flow_inside: display.is_flow_inside(),
        is_flow_root_inside: display.is_flow_root_inside(),
        is_table_inside: display.is_table_inside(),
        is_block_outside: display.is_block_outside(),
        is_flex_inside: display.is_flex_inside(),
        is_grid_inside: display.is_grid_inside(),
    }
}

/// The keyword that is the resolved value of the property numbered `property` of `element`, as the editing algorithms
/// read it, or none where that value is no keyword.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn resolved_keyword(main_thread: &mut MainThread<'_>, element: NodeRef, property: u16) -> Option<u16> {
    match *resolved_value(main_thread, element, property)?.data() {
        StyleValueData::Keyword { keyword } => Some(keyword),
        _ => None,
    }
}

/// Fires a synthetic pointer event named click at `element`, with the not trusted flag set.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-synthetic-pointer-event
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn fire_an_untrusted_synthetic_click_event(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.fire_an_untrusted_synthetic_click_event)(element) }
}

/// A step that C++ takes for the focus algorithms in Rust, see [`focus_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusStep {
    /// Answers whether the node, an element, is focusable, as DOM::Node::is_focusable() works it out from its kind,
    /// its attributes and its rendering.
    IsFocusable,
    /// Answers whether the node, an element, is a focusable area as a scrollable region: whether it's rendered and
    /// its box is one the user can scroll.
    /// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    IsFocusableScrollContainer,
    /// Answers whether the viewport of the node, a document, is a focusable area: whether the document has a browsing
    /// context and is not inert.
    HasFocusableViewport,
    /// Answers whether the allow focus steps given the node, a document, return true.
    /// https://html.spec.whatwg.org/multipage/interaction.html#allow-focus-steps
    AllowFocus,
    /// Answers whether the node, a navigable container, meets the rendering requirements of a focusable area and has a
    /// content navigable, and gives the focusable area that stands for that navigable: its active document, or null,
    /// where the navigable is in this process, and the container otherwise.
    ContentNavigableFocusableArea,
    /// Gives the currently focused area of the top-level traversable of the node, a document, or the area that would
    /// be focused with system focus, or null.
    CurrentlyFocusedAreaOfFocusRoot,
    /// Takes steps 7 to 10 of the dialog focusing steps, which the popover focusing steps share, given the node as
    /// control: empties the autofocus candidates of its top-level traversable's active document, where that has the
    /// same origin, and sets its autofocus processed flag.
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-focusing-steps
    ClearAutofocusCandidatesOfTopDocument,
    /// Gives the focused area of the node, a document, or null where its viewport is focused.
    FocusedArea,
    /// Answers whether the node, a navigable container, has a content navigable, and gives that navigable's active
    /// document, or null, where the navigable is in this process, and the container where another process hosts it.
    ContentNavigableActiveDocument,
    /// Answers whether the node, a document, has a browsing context and a node navigable, whose top-level traversable
    /// the focus algorithms compare against, and gives the currently focused area of that top-level traversable.
    CurrentlyFocusedAreaOfTopLevelTraversable,
    /// Answers whether the node navigable of the node, a document, has a parent, and gives that navigable's container
    /// where it is in this process.
    ParentNavigableContainer,
    /// Answers whether the node, a document, has a node navigable without a parent.
    IsTopLevelDocument,
    /// Answers whether the page of the node has system focus.
    PageHasSystemFocus,
    /// Answers whether the node navigable of the node, a document, has system focus.
    NavigableHasSystemFocus,
    /// Answers whether the node, a document, is the active document of the focused navigable of its page.
    IsActiveDocumentOfFocusedNavigable,
    /// Makes the navigable of the node, a focused area, the focused navigable of its page: the content navigable of a
    /// navigable container another process hosts, and the node navigable of the node otherwise.
    SetFocusedNavigable,
    /// Answers whether the focused area of the node, a document, is a navigable container that was focused itself
    /// rather than through focus in its contents.
    FocusedContainerHasExplicitFocus,
    /// Answers whether the node, an element, indicates focus.
    ShouldIndicateFocus,
    /// Answers whether a listener for blur or focusout events can run as they are dispatched at the node, an element:
    /// whether there is one on its flat tree inclusive ancestors, its node document, or its relevant global object.
    AHandlerMayReadStyleDuringBlur,
    /// Answers whether the node navigable of the node, a document, has a local root other than its top-level
    /// traversable, and gives the currently focused area that the focused navigable of the page shows below that
    /// local root.
    FocusedAreaBelowLocalRoot,
    /// Gives the sequential focus navigation starting point of the node, a document, or null where it has none.
    /// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point
    SequentialFocusNavigationStartingPoint,
}

/// A step that C++ takes for the focus algorithms in Rust that changes state or fires events, see [`focus_action`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusAction {
    /// Fires a focus event named focus at the node, an element, or where the value is 1, at the relevant global object
    /// of the node, a document, with the other node as the related target.
    /// https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
    FireFocusEvent,
    /// Fires a focus event named blur, as FireFocusEvent fires one named focus.
    FireBlurEvent,
    /// AD-HOC: Fires a focus event named focusin that bubbles, as FireFocusEvent fires one named focus.
    ///         See: https://github.com/whatwg/html/issues/3514
    FireFocusinEvent,
    /// AD-HOC: Fires a focus event named focusout that bubbles, as FireFocusEvent fires one named focus.
    ///         See: https://github.com/whatwg/html/issues/3514
    FireFocusoutEvent,
    /// Designates the other node as the focused area of the node, a document, or its viewport where the other node is
    /// null. The focus pseudo-classes are invalidated where the value is 1.
    SetFocusedArea,
    /// Records that the focused area of the node, a document, a navigable container, was focused itself.
    SetFocusedContainerHasExplicitFocus,
    /// Sets the focus changed during ongoing navigation flag of the navigation API of the relevant global object of
    /// the node to the value, 0 or 1.
    SetFocusChangedDuringOngoingNavigation,
    /// Has the focused element of the node, a document, indicate focus where the value is 1 and not where it is 0, as
    /// focus()'s focusVisible option asks.
    RequestFocusVisibilityForFocusedElement,
    /// Records, in the node document of the node, a new focus target, the FocusTrigger of the focus in the low four
    /// bits of the value, and the RequestedFocusVisibility for the node in the high four bits.
    RecordFocusTrigger,
    /// Scrolls the node, an element, into view: centered where needed if the value is 1, and to the nearest edge
    /// otherwise.
    ScrollIntoView,
    /// Asks the process that hosts the content navigable of the node, a navigable container, to run the focusing
    /// steps for it. The value is the FocusTrigger of the focus.
    RequestFocusingStepsForRemoteNavigable,
    /// Has the style engine hear that the node, an element, matches :focus where the value has bit 0 set, and not
    /// otherwise, along with the elements whose :focus its focus holds on, and :focus-visible where bit 1 is set too.
    PublishFocusState,
    /// Has the style engine hear that :focus and :focus-visible moved from the node, an element, to the other node.
    InvalidateFocusPseudoClasses,
    /// Unsets the sequential focus navigation starting point of the node, a document.
    UnsetSequentialFocusNavigationStartingPoint,
}

/// Runs `step` for `node`, and answers what the step answers and the node it gives, or none.
///
/// Allocates and updates the style where the step is IsFocusable. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn focus_step(main_thread: &mut MainThread<'_>, node: NodeRef, step: FocusStep) -> (bool, Option<NodeRef>) {
    let mut result = NullableNodeRef::from(None);
    // SAFETY: The callback is called on the main thread with a live node.
    let answer = unsafe { (hooks(main_thread).element_steps.focus_step)(node, step, &mut result) };
    (answer, result.into())
}

/// Takes `action` for `node`, given `other` and `value`, as the action describes them.
///
/// Can run script, allocate and change the tree where the action fires an event, commits changes or scrolls.
#[inline]
pub(crate) fn focus_action(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    action: FocusAction,
    other: Option<NodeRef>,
    value: u8,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.focus_action)(node, action, other.into(), value) };
}

/// Has the style engine hear that each of `elements` matches :focus-within where `matches` is true, and not otherwise.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn record_focus_within_state(main_thread: &mut MainThread<'_>, elements: &[NodeRef], matches: bool) {
    if elements.is_empty() {
        return;
    }
    // SAFETY: The callback is called on the main thread with live elements, which it only reads.
    unsafe { (hooks(main_thread).element_steps.record_focus_within_state)(elements.as_ptr(), elements.len(), matches) };
}

/// A step that C++ takes for the fullscreen algorithms in Rust, see [`fullscreen_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullscreenStep {
    /// Has the style engine respond to the fullscreen flag of the element, which changed to the flag, and, where it
    /// was set and the element is the Picture-in-Picture element, exits Picture-in-Picture.
    /// https://w3c.github.io/picture-in-picture/#fullscreen
    FullscreenFlagChanged,
    /// Unsets the iframe fullscreen flag of the element, if it is an iframe element.
    /// https://fullscreen.spec.whatwg.org/#iframe-fullscreen-flag
    UnsetIframeFullscreenFlag,
    /// Answers whether the element is an iframe element whose iframe fullscreen flag is set.
    IframeFullscreenFlagIsSet,
    /// Has the event loop run a rendering update for the document, whose list of pending fullscreen events grew.
    RequestRenderingUpdate,
    /// Fires an event named fullscreenchange, or webkitfullscreenchange where the flag is true, with its bubbles and
    /// composed attributes set to true, at the node.
    FireChangeEvent,
    /// Fires an event named fullscreenerror, or webkitfullscreenerror where the flag is true, with its bubbles and
    /// composed attributes set to true, at the node.
    FireErrorEvent,
    /// Runs the steps of exiting fullscreen that run in parallel, for the document, without a promise, resizing where
    /// the flag is true.
    /// https://fullscreen.spec.whatwg.org/#exit-fullscreen
    RunRemainingExitStepsInParallel,
}

/// Runs `step` for `node`, with `flag`, and answers what the step answers, or false.
///
/// Can run script, allocate and change the tree where the step fires an event. The other steps run no script, and
/// leave the tree as it is.
#[inline]
pub(crate) fn fullscreen_step(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    step: FullscreenStep,
    flag: bool,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.fullscreen_step)(node, step, flag) }
}

/// A node that C++ finds for the fullscreen algorithms in Rust, see [`fullscreen_node`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullscreenNode {
    /// The container of the node navigable of the document, or null.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
    ContainerOfNodeNavigable,
    /// The active document of the top-level traversable of the node navigable of the document, where this process
    /// holds it, or null.
    TopLevelDocument,
}

/// The node that `which` names for `node`, or none.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn fullscreen_node(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    which: FullscreenNode,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.fullscreen_node)(node, which) }.into()
}

/// A step that C++ takes for a details element, whose internal shadow tree C++ builds and styles, see [`details_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailsStep {
    /// Gives the element its internal shadow tree, which it does not have yet, and answers the first child of that
    /// tree, the slot that takes the summary, whose next sibling is the slot that takes the other children.
    /// https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements
    CreateShadowTree,
    /// Gives the slot of the internal shadow tree that takes the summary the default summary, which it does not have
    /// yet, and gives the tree the style element that styles the default summary.
    /// https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements
    CreateDefaultSummary,
    /// Has the element prepared for style computation, which gives it its default summary if it still needs one then,
    /// as it has no summary element child and no default summary.
    DefaultSummaryMayBeNeeded,
    /// Has the slot of the internal shadow tree that takes the other children show them where the flag is true, the
    /// element being open, and hide them otherwise.
    UpdateShadowTreeStyle,
    /// Has the style engine restyle the element, whose open state changed to the flag, and the elements whose style
    /// depends on it.
    OpenStateChanged,
}

/// Runs `step` for `details`, a details element, with `flag`, and answers what the step answers, or none.
///
/// Allocates. Runs no script.
#[inline]
pub(crate) fn details_step(
    main_thread: &mut MainThread<'_>,
    details: NodeRef,
    step: DetailsStep,
    flag: bool,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.details_step)(details, step, flag) }.into()
}

/// A step that C++ takes for a marquee element, whose internal shadow tree C++ builds, measures and moves, see
/// [`marquee_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarqueeStep {
    /// Gives the element its internal shadow tree, which it does not have yet: a container that fills its content box,
    /// holding the mover, which holds a slot for its children.
    CreateShadowTree,
    /// Answers the width of the container, in CSS pixels, after updating the layout.
    ContainerWidth,
    /// Answers the height of the container, in CSS pixels, after updating the layout.
    ContainerHeight,
    /// Answers the width of the mover, in CSS pixels, after updating the layout.
    MoverWidth,
    /// Answers the height of the mover, in CSS pixels, after updating the layout.
    MoverHeight,
    /// Moves the mover horizontally to the value, in CSS pixels from the start of the container.
    MoveHorizontally,
    /// Moves the mover vertically to the value, in CSS pixels from the top of the container.
    MoveVertically,
    /// Puts the mover back where its contents lay it out.
    ResetPosition,
    /// Has the next rendering update of the document of the element run the next frame of its animation, with the
    /// generation.
    ScheduleFrame,
    /// Drops the frame of the animation of the element that the next rendering update of its document would run.
    CancelFrame,
}

/// Runs `step` for `marquee`, a marquee element, with `value` and `generation`, and answers what the step answers, or
/// zero.
///
/// Allocates. Runs no script.
#[inline]
pub(crate) fn marquee_step(
    main_thread: &mut MainThread<'_>,
    marquee: NodeRef,
    step: MarqueeStep,
    value: f64,
    generation: u64,
) -> f64 {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.marquee_step)(marquee, step, value, generation) }
}

/// A step that C++ takes for the top layer algorithms in Rust, see [`top_layer_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopLayerStep {
    /// Has the style engine respond to the rendered in the top layer flag of the element, which changed: it records
    /// the facts the layout tree build reads of the element, restyles what depends on the top layer boundary, and
    /// moves the being activated state of the flat tree ancestors of the element up to the next top layer boundary.
    RenderedInTopLayerChanged,
    /// Notes that the element joined or left the top layer, for the layout tree update to plan its box again.
    MembershipChanged,
    /// Tells the style engine that the top layer of the document changed.
    TopLayerChanged,
    /// Answers whether the element is rendered.
    /// https://html.spec.whatwg.org/multipage/rendering.html#being-rendered
    IsRendered,
}

/// Runs `step` for `node`, an element or, for TopLayerStep::TopLayerChanged, a document, and answers what the step
/// answers, or false.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn top_layer_step(main_thread: &mut MainThread<'_>, node: NodeRef, step: TopLayerStep) -> bool {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.top_layer_step)(node, step) }
}

/// A step that C++ takes for an element that a source element affects, see [`source_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceStep {
    /// Counts a relevant mutation for the element, an img element.
    /// https://html.spec.whatwg.org/multipage/images.html#relevant-mutations
    CountRelevantMutationForImage,
    /// Republishes the presentational hints of the element, an img element, where the source element is the source of
    /// its dimension attributes.
    RepublishImageDimensionsFromSource,
}

/// A step that C++ takes for a media element, whose media resource, playback and tracks it keeps, see [`media_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaStep {
    /// Whether the element has a playback manager.
    HasPlaybackManager,
    /// Whether the playback manager of the element, which it must have, has reached the end of the media resource.
    PlaybackManagerHasEnded,
    /// https://html.spec.whatwg.org/multipage/media.html#allowed-to-play
    IsAllowedToPlay,
    /// Whether the node document of the element lets it autoplay: its active sandboxing flag set does not have the
    /// sandboxed automatic features browsing context flag set, and it is allowed to use the "autoplay" feature.
    NodeDocumentAllowsAutoplay,
    /// Marks the media session state of the page of the element as needing an update.
    MarkMediaSessionDirty,
    /// Asks for a rendering update where the element runs video frame callbacks.
    RequestRenderingUpdateForVideoFrameCallbacks,
    /// Pauses the playback manager of the element, where it has one.
    PausePlaybackManager,
    /// Starts the playback manager of the element playing, where it has one.
    PlayPlaybackManager,
    /// Updates whether the element counts as playing audio.
    UpdateAudioPlayState,
    /// Takes or releases the screen wake lock of the element as it now needs.
    UpdateScreenWakeLock,
    /// Updates what the element represents: its poster or its video frame.
    UpdateRepresentation,
    /// Suspends or resumes the download of the media resource of the element as it now should.
    UpdateDownloadSuspension,
    /// Updates whether the element keeps itself alive.
    UpdatePendingActivity,
    /// Tells the playback manager of the element, where it has one, its effective media volume.
    UpdateVolume,
    /// Tells the playback manager of the element, where it has one, that the playback rate is the argument.
    SetPlaybackManagerRate,
    /// Seeks the playback manager of the element, where it has one, to the argument, and answers whether it has one.
    SeekPlaybackManager,
    /// As SeekPlaybackManager, with the approximate-for-speed flag set.
    SeekPlaybackManagerApproximatelyForSpeed,
    /// Invalidates the style of the element after its paused attribute changed to the argument.
    InvalidateStyleAfterPausedChange,
    /// Invalidates the style of the element after its seeking attribute changed to the argument.
    InvalidateStyleAfterSeekingChange,
    /// Invalidates the style of the element after its muted attribute changed to the argument.
    InvalidateStyleAfterMutedChange,
    /// Invalidates the style of the element after its readyState changed, where the argument says whether the element
    /// was buffering before.
    InvalidateStyleAfterReadyStateChange,
    /// Keeps fetching the media resource of the element once it has its first frame.
    StopSuspendingTheDownloadAfterFirstFrame,
    /// Whether the element has an assigned media provider object.
    /// https://html.spec.whatwg.org/multipage/media.html#assigned-media-provider-object
    HasAssignedMediaProviderObject,
    /// Runs the steps of the resource selection algorithm of the element for its object mode.
    LoadAssignedMediaProviderObject,
    /// Runs the steps of the resource selection algorithm of the element for its attribute mode.
    LoadSrcAttribute,
    /// Whether the node document of the element is fully active.
    NodeDocumentIsFullyActive,
    /// Runs the steps of the resource selection algorithm of the element from encoding-parsing the src attribute of
    /// its candidate through the resource fetch algorithm, and answers false where they fail before the fetch.
    FetchSourceCandidate,
    /// Fires an event named error at the candidate of the resource selection algorithm of the element. Runs script.
    FireErrorAtSourceCandidate,
    /// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
    TimeMarchesOn,
    /// The time marches on steps, for a time that was not reached through the usual monotonic increase of the
    /// current playback position during normal playback.
    TimeMarchesOnForOtherReason,
    /// Unsets the text track cue active flag of the cues of the text tracks of the element.
    /// https://html.spec.whatwg.org/multipage/media.html#text-track-cue-active-flag
    UnsetActiveFlagOfCues,
    /// Runs the steps for when the current playback position of the element may have changed.
    UponCurrentPlaybackPositionPossiblyChanged,
    /// Updates the ended attribute of the element when the event loop next reaches step 1.
    UponHasEndedPlaybackPossiblyChanged,
    /// Sets the delaying-the-load-event flag of the element to the argument.
    /// https://html.spec.whatwg.org/multipage/media.html#delaying-the-load-event-flag
    SetDelayingTheLoadEvent,
    /// Sets the official playback position of the element to the argument.
    /// https://html.spec.whatwg.org/multipage/media.html#official-playback-position
    SetOfficialPlaybackPosition,
    /// Tells the page of the element that its duration changed.
    DurationChanged,
    /// Repaints the element.
    SetNeedsRepaint,
    /// Aborts the running resource selection algorithm of the element, and removes the tasks of its media element
    /// event task source from their task queues, as the media element load algorithm does.
    AbortTheResourceSelectionAndPendingTasks,
    /// Stops the fetching process of the element.
    CancelTheFetchingProcess,
    /// Detaches the MediaSource that is attached to the element, if any.
    /// https://w3c.github.io/media-source/#mediasource-detach
    DetachAttachedMediaSource,
    /// https://html.spec.whatwg.org/multipage/media.html#forget-the-media-element's-media-resource-specific-tracks
    ForgetMediaResourceSpecificTracks,
    /// Takes the pending play promises of the element and rejects them with an "AbortError" DOMException, as the
    /// media element load algorithm does.
    RejectPendingPlayPromisesForAbortedLoad,
    /// Takes the pending play promises of the element, fires an event named pause at it, and rejects the promises with
    /// an "AbortError" DOMException. Runs script.
    FirePauseAndRejectPendingPlayPromisesForEndedPlayback,
    /// Sets the timeline offset of the element to NaN.
    /// https://html.spec.whatwg.org/multipage/media.html#timeline-offset
    ResetTimelineOffset,
    /// Sets the error attribute of the element to null.
    ClearError,
    /// Fires an event named change at the TextTrackList of the element. Runs script.
    FireChangeAtTextTracks,
    /// Fires the event of the MediaTask that the argument names, one that fires an event, at the element. Runs script.
    FireEvent,
    /// Whether the element fetches a remote media resource that is not complete yet, and that it may suspend the
    /// download of: one that it did not play, seek or change the tracks of since it fetched the first frame.
    RemoteFetchMaySuspend,
    /// Whether the fetch of the remote media resource of the element that the argument names is its current one.
    IsCurrentFetchGeneration,
    /// Whether the node document of the element has completely loaded: its readiness is "complete".
    NodeDocumentIsCompletelyLoaded,
    /// Fetches the entire remote media resource of the element in a new fetch.
    FetchTheEntireRemoteResource,
    /// Whether the element fetches a remote media resource.
    HasRemoteFetch,
    /// Whether 350ms passed since the element last queued a task to fire an event named progress, or it did not yet.
    ProgressEventIsDue,
    /// Whether the download of the remote media resource of the element, where it has one, is suspended.
    DownloadIsSuspended,
    /// Notes that the element now queues a task to fire an event named progress.
    RecordProgressEventTime,
    /// Closes the stream of the remote media resource of the element.
    CloseRemoteStream,
    /// Whether the playback manager of the element, which it must have, is beginning a seek.
    PlaybackManagerIsBeginningSeek,
    /// Sets the timeline offset of the element to the time and date that its playback manager reports for the zero
    /// time on the media timeline.
    /// https://html.spec.whatwg.org/multipage/media.html#timeline-offset
    UpdateTimelineOffsetFromMediaData,
    /// Sets the duration of the element whenever its playback manager reports a new duration.
    FollowDurationChangesOfPlaybackManager,
    /// For a video element, sets its videoWidth and videoHeight attributes from its selected video track, where it has
    /// one.
    SetVideoDimensionsFromSelectedVideoTrack,
    /// Enables the first audio track of the element, where none of its audio tracks is enabled. Runs script.
    EnableAnAudioTrackIfNoneIsEnabled,
    /// Selects the first video track of the element, where none of its video tracks is selected. Runs script.
    SelectAVideoTrackIfNoneIsSelected,
    /// Starts the playback manager of the element, which it must have.
    StartPlaybackManager,
    /// Whether the node document of the element is fully active, and its observers have not yet been told otherwise.
    NodeDocumentIsFullyActiveForItsObservers,
    /// Whether the element delays the load event of its node document.
    /// https://html.spec.whatwg.org/multipage/media.html#delaying-the-load-event-flag
    IsDelayingTheLoadEvent,
    /// Whether a MediaSource is attached to the element.
    HasAttachedMediaSource,
    /// Whether the element has a playback manager whose playback state may still change from the media data it was
    /// given.
    PlaybackStateIsUnsettled,
}

/// Runs `step` for `element`, a media element, with `argument` where it takes one, and answers what the step asks, or
/// false.
///
/// Can allocate. Runs no script but where the step says so, and leaves the tree as it is.
#[inline]
pub(crate) fn media_step(main_thread: &mut MainThread<'_>, element: NodeRef, step: MediaStep, argument: f64) -> bool {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.media_step)(element, step, argument) }
}

/// A position on the media timeline of a media element, see [`media_position`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaPosition {
    /// https://html.spec.whatwg.org/multipage/media.html#current-playback-position
    CurrentPlaybackPosition,
    /// https://html.spec.whatwg.org/multipage/media.html#earliest-possible-position
    EarliestPossiblePosition,
    /// The earliest possible position that the playback manager of the element, which it must have, reports.
    PlaybackManagerEarliestPossiblePosition,
    /// The duration that the playback manager of the element, which it must have, reports.
    PlaybackManagerDuration,
}

/// The position `position` of `element`, a media element, in seconds.
///
/// Can allocate. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn media_position(main_thread: &mut MainThread<'_>, element: NodeRef, position: MediaPosition) -> f64 {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.media_position)(element, position) }
}

/// The steps of a media element task, see [`queue_media_element_task`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTask {
    FireAbort,
    FireCanplay,
    FireCanplaythrough,
    FireDurationchange,
    FireEmptied,
    FireEnded,
    FireLoadeddata,
    FireLoadedmetadata,
    FireLoadstart,
    FirePlay,
    FireRatechange,
    FireSeeked,
    FireSeeking,
    FireVolumechange,
    FireWaiting,
    FireError,
    FireProgress,
    FireSuspend,
    /// Fires an event named timeupdate at the element.
    TimeUpdate,
    /// Takes the pending play promises of the element as the task is queued, and resolves them.
    /// https://html.spec.whatwg.org/multipage/media.html#resolve-pending-play-promises
    ResolvePendingPlayPromises,
    /// The steps that the internal pause steps queue, with the pending play promises taken as the task is queued.
    /// https://html.spec.whatwg.org/multipage/media.html#internal-pause-steps
    InternalPauseSteps,
    /// The steps that notifying about playing queues, with the pending play promises taken, and the current playback
    /// position read, as the task is queued.
    /// https://html.spec.whatwg.org/multipage/media.html#notify-about-playing
    NotifyAboutPlaying,
    /// The steps that finish a seek, which rust_html_media_element_task_ran() runs.
    FinishSeeking,
    /// The steps that pause the element once it reached the end of its media resource, which
    /// rust_html_media_element_task_ran() runs.
    PauseIfEndedPlayback,
    /// The steps that the text track mode change notification queues, which rust_html_media_element_task_ran() runs.
    NotifyAboutTextTrackChange,
    /// The steps of the resource selection algorithm in its first synchronous section, which
    /// rust_html_media_element_task_ran() runs.
    SelectResourceInStableState,
    /// The steps that the failed with elements step of the resource selection algorithm queues, for the run of the
    /// algorithm that the argument names, which rust_html_media_element_task_ran() runs.
    FailedWithElements,
    /// The steps of the resource selection algorithm after its failed with elements step, for the run of the algorithm
    /// that the argument names, which rust_html_media_element_task_ran() runs.
    ContinueAfterFailure,
    /// Stops delaying the load event where the resource selection algorithm still waits in the wait that the argument
    /// names, which rust_html_media_element_task_ran() runs.
    StopDelayingTheLoadEventForWait,
    /// Resumes the resource selection algorithm, which the argument names, where it still waits, which
    /// rust_html_media_element_task_ran() runs.
    ResumeWaitingSourceSelection,
    /// Sets the networkState of the element to NETWORK_LOADING as new media data arrived, unless an error was set or
    /// the download was suspended since, which rust_html_media_element_task_ran() runs.
    SetNetworkStateToLoadingForMediaData,
    /// Fires an event named suspend at the element where its resource fetch algorithm still waits for an
    /// implementation-defined event in the fetch that the argument names, which rust_html_media_element_task_ran()
    /// runs.
    FireSuspendWhileWaitingForAnImplementationDefinedEvent,
    /// Stops delaying the load event where the resource fetch algorithm of the element still waits for an
    /// implementation-defined event in the fetch that the argument names, which rust_html_media_element_task_ran()
    /// runs.
    StopDelayingTheLoadEventWhileWaitingForAnImplementationDefinedEvent,
}

/// Queues a media element task given `element`, a media element, to run the steps of `task`, with `argument` for steps
/// that rust_html_media_element_task_ran() runs.
/// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn queue_media_element_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    task: MediaTask,
    argument: u64,
) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.queue_media_element_task)(element, task, argument) }
}

/// What the playback manager of `element`, a media element that has one, has buffered at and after the current
/// playback position.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn media_buffered_ahead(main_thread: &mut MainThread<'_>, element: NodeRef) -> MediaBufferedAhead {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.media_buffered_ahead)(element) }
}

/// Sets the error attribute of `element`, a media element, to the result of creating a MediaError with `code` and
/// `message`, a borrowed string.
/// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn set_media_error(main_thread: &mut MainThread<'_>, element: NodeRef, code: u8, message: usize) {
    // SAFETY: The callback is called on the main thread with a live element, and the caller keeps the string alive.
    unsafe { (hooks(main_thread).element_steps.set_media_error)(element, code, message) }
}

/// A step that C++ takes for a script element, whose parser document, preparation-time document, script text and result
/// C++ keeps, see [`script_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptStep {
    /// Whether the element is in the shadow tree of a use element, or of an element in such a tree.
    IsInAUseElementShadowTree,
    /// Whether the element is parser-inserted.
    /// https://html.spec.whatwg.org/multipage/scripting.html#parser-inserted
    IsParserInserted,
    /// Sets the parser document of the element to the node, or to null.
    /// https://html.spec.whatwg.org/multipage/scripting.html#parser-document
    SetParserDocument,
    /// Prepares the script text of the element, and answers whether that threw no exception. Runs script.
    /// https://www.w3.org/TR/trusted-types/#prepare-script-text
    PrepareScriptText,
    /// Whether the script text of the element is the empty string.
    ScriptTextIsEmpty,
    /// Whether the element has a src content attribute, or for an SVG script element, an href attribute.
    HasSourceAttribute,
    /// Whether the string is a JavaScript MIME type essence match.
    /// https://mimesniff.spec.whatwg.org/#javascript-mime-type-essence-match
    IsJavaScriptMimeTypeEssenceMatch,
    /// Whether the string, with leading and trailing ASCII whitespace stripped, is a JavaScript MIME type essence
    /// match.
    IsJavaScriptMimeTypeEssenceMatchOnceStripped,
    /// Sets the preparation-time document of the element to the node.
    /// https://html.spec.whatwg.org/multipage/scripting.html#preparation-time-document
    SetPreparationTimeDocument,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-n-noscript
    IsScriptingDisabled,
    /// Whether the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    /// for the element, "script" and its script text.
    InlineBehaviorIsBlockedByContentSecurityPolicy,
    /// Queues an element task on the DOM manipulation task source given the element to fire an event named error at
    /// it.
    QueueErrorEventTask,
    /// Whether the value of the src attribute of the element is the empty string.
    SourceAttributeIsEmpty,
    /// Runs steps 5 to 11 of preparing the element, which has a src attribute: encoding-parses its URL, and where that
    /// does not fail, delays the load event and fetches the script. Answers false where the URL is failure.
    FetchExternalScript,
    /// Creates a classic script from the script text of the element, and marks the element as ready given it.
    CreateInlineClassicScript,
    /// Fetches an inline module script graph from the script text of the element.
    FetchInlineModuleScriptGraph,
    /// Creates an import map parse result from the script text of the element, and marks the element as ready given
    /// it.
    CreateImportMapParseResult,
    /// Appends the element to the set of scripts that will execute as soon as possible of its preparation-time
    /// document.
    AppendToScriptsThatWillExecuteAsSoonAsPossible,
    /// Appends the element to the list of scripts that will execute in order as soon as possible of its
    /// preparation-time document.
    AppendToScriptsThatWillExecuteInOrderAsSoonAsPossible,
    /// Appends the element to the list of scripts that will execute when its parser document has finished parsing.
    AppendToScriptsThatWillExecuteWhenParsingHasFinished,
    /// Sets the pending parsing-blocking script of the parser document of the element to the element.
    SetPendingParsingBlockingScript,
    /// https://html.spec.whatwg.org/multipage/dom.html#block-rendering
    BlockRendering,
    /// Whether the result of the element is "uninitialized".
    ResultIsUninitialized,
    /// Whether the parser document of the element has a style sheet that is blocking scripts.
    ParserDocumentHasAStyleSheetThatIsBlockingScripts,
    /// Whether the preparation-time document of the element is the node.
    PreparationTimeDocumentIs,
    /// https://html.spec.whatwg.org/multipage/dom.html#unblock-rendering
    UnblockRendering,
    /// Whether the result of the element is null.
    ResultIsNull,
    /// Fires an event named error at the element. Runs script.
    FireErrorEvent,
    /// Fires an event named load at the element. Runs script.
    FireLoadEvent,
    /// Increments the ignore-destructive-writes counter of the node, a document.
    IncrementIgnoreDestructiveWritesCounter,
    /// Decrements the ignore-destructive-writes counter of the node, a document.
    DecrementIgnoreDestructiveWritesCounter,
    /// Runs the classic script that is the result of the element, with the currentScript attribute of the node, its
    /// document, set as the "classic" case of executing the element says. Runs script.
    RunClassicScript,
    /// Runs the module script that is the result of the element. Runs script.
    RunModuleScript,
    /// Registers an import map given the relevant global object of the element and its result.
    RegisterImportMap,
}

/// Runs `step` for `element`, a script element, with `node` and `string`, a borrowed string, as `step` says, and
/// answers what the step asks, or false.
///
/// Can allocate. Runs no script but where the step says so.
#[inline]
pub(crate) fn script_step(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    step: ScriptStep,
    node: Option<NodeRef>,
    string: usize,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes and a live string.
    unsafe { (hooks(main_thread).element_steps.script_step)(element, step, node.into(), string) }
}

/// Runs `step` for `element`, which `source`, a source element, affects, and returns whether the step holds, for a step
/// that asks.
///
/// Can allocate. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn source_step(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    step: SourceStep,
    source: NodeRef,
) -> bool {
    // SAFETY: The callback is called on the main thread with live elements.
    unsafe { (hooks(main_thread).element_steps.source_step)(element, step, source) }
}

/// A step that C++ takes for a dialog element, see [`dialog_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogStep {
    /// Has the style engine restyle the element, whose is modal flag changed to the flag, and the elements whose style
    /// depends on it.
    ModalStateChanged,
    /// Has the style engine restyle the element, whose open attribute was set where the flag is true, and removed
    /// otherwise, and the elements whose style depends on it.
    OpenStateChanged,
    /// Updates the inertness that a modal dialog blocking the element's node document gives, as the element's is modal
    /// flag changed to the flag, once the top layer of the document is up to date with it.
    BlockingChanged,
    /// Queues an element task on the user interaction task source given the element to fire an event named close at it.
    QueueCloseEventTask,
}

/// Runs `step` for `dialog`, a dialog element, with `flag`.
///
/// Can allocate. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn dialog_step(main_thread: &mut MainThread<'_>, dialog: NodeRef, step: DialogStep, flag: bool) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.dialog_step)(dialog, step, flag) }
}

/// A step that C++ takes for an option element, whose selectedness the style engine and the accessibility tree report,
/// and whose label the rendering of its select element shows, see [`option_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionStep {
    /// Tells the style engine, the selectedOptions collections, and the accessibility tree that the selectedness of
    /// the option is now false.
    SelectednessChangedToFalse,
    /// Tells the style engine, the selectedOptions collections, and the accessibility tree that the selectedness of
    /// the option is now true.
    SelectednessChangedToTrue,
}

/// Runs `step` for `option`, an option element.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn option_step(main_thread: &mut MainThread<'_>, option: NodeRef, step: OptionStep) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.option_step)(option, step) }
}

/// A step that C++ takes for a select element, whose rendering Rust keeps, see [`select_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectStep {
    /// Fires an event named input at the element, with the bubbles and composed attributes initialized to true, and
    /// then an event named change at the element, with the bubbles attribute initialized to true.
    FireInputAndChangeEvents,
    /// Queues an element task on the DOM manipulation task source given the element, which builds the rows of its
    /// list box again, see rust_html_select_update_list_box().
    QueueListBoxUpdate,
    /// Queues an element task on the DOM manipulation task source given the element, which sends the items of its open
    /// drop-down box again, see rust_html_select_update_picker().
    QueuePickerUpdate,
    /// Answers whether the node document of the element has a navigable and is fully active.
    IsInShownDocument,
    /// Has the page close the drop-down box of the element, where it shows one, without a choice.
    ClosePicker,
    /// Has the other node, the list box of the element, hand each mousedown event at it to
    /// rust_html_select_list_box_mousedown().
    ListenForListBoxMousedown,
    /// Tells the style engine whether the drop-down box of the element is open now, which the flag says.
    OpenStateChanged,
    /// Scrolls the other node, an option of the element, into view, to the nearest edges, instantly.
    ScrollOptionIntoView,
    /// Forgets the keys typed into the type-ahead search of the element.
    ForgetTypeAhead,
    /// Answers whether a type-ahead search of the element is under way, which the next key typed continues.
    TypeAheadIsSearching,
    /// Removes the shadow root of the other node, an option, which may be the element itself where the option has no
    /// select element.
    RemoveShadowRootOfOption,
    /// Answers whether the relevant global object of the element has transient activation.
    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    HasTransientActivation,
    /// Consumes user activation given the relevant global object of the element.
    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    ConsumeUserActivation,
    /// Answers whether the origin of the relevant settings object of the element is same origin with its top-level
    /// origin.
    IsSameOriginWithTopLevelOrigin,
    /// Answers whether the element meets the rendering requirements of a focusable area, which treats an element
    /// outside a display: none subtree as being rendered, without forcing layout.
    MeetsFocusableAreaRenderingRequirements,
}

/// Runs `step` for `select`, a select element, with `other` and `flag` as `step` says.
///
/// Can run script, allocate and change the tree, where `step` fires events.
#[inline]
pub(crate) fn select_step(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    step: SelectStep,
    other: Option<NodeRef>,
    flag: bool,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.select_step)(select, step, other.into(), flag) }
}

/// What an item of the drop-down box of a select element is, see [`SelectPickerItem`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectPickerItemKind {
    /// An option, whose id is one past its index in the picker options of its select element.
    Option,
    /// The start of a group of options, which the items up to the matching end belong to.
    GroupStart,
    /// The end of a group of options.
    GroupEnd,
    /// A separator.
    Separator,
}

/// An item of the drop-down box of a select element, which C++ shows, see [`request_select_dropdown`].
#[repr(C)]
pub struct SelectPickerItem {
    pub kind: SelectPickerItemKind,
    pub selected: bool,
    pub disabled: bool,
    pub id: u32,
    /// The label of an option or a group, stripped and with its whitespace collapsed for an option, as a raw
    /// AK::Utf16String that C++ adopts.
    pub label: usize,
    /// The value of an option, as a raw AK::Utf16String that C++ adopts.
    pub value: usize,
}

/// Has the page show the drop-down box of `select`, a select element, with `items`, below the element. Answers whether
/// the page took the request, which it refuses while another picker or dialog shows, and where the node document of
/// `select` has no navigable.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn request_select_dropdown(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    items: &[SelectPickerItem],
) -> bool {
    // SAFETY: The callback is called on the main thread with a live element and items that live for the call.
    unsafe { (hooks(main_thread).element_steps.request_select_dropdown)(select, ak::Span::new(items)) }
}

/// What the type-ahead search of a select element calls for the label of the option at an index, given the context
/// that [`select_type_ahead`] passes along, as the raw word of a string that passes to the caller.
pub type TypeAheadLabelAt = unsafe extern "C" fn(context: *const c_void, index: usize) -> usize;

/// Runs the type-ahead search of `select`, a select element, for the typed `code_point`, over `count` options, from the
/// option at `current`, if any, and answers the index of the option it finds, if any. The search calls `label_at` with
/// `context` for the label of each option it looks at, an empty label for one that cannot be chosen. The search is
/// shared with the drop-down box that the page shows.
///
/// Allocates. Runs no script, and leaves the tree as it is.
///
/// # Safety
///
/// `label_at` must be sound to call with `context` and any index below `count` for the duration of the call.
#[inline]
pub(crate) unsafe fn select_type_ahead(
    main_thread: &mut MainThread<'_>,
    select: NodeRef,
    code_point: u32,
    count: usize,
    current: Option<usize>,
    label_at: TypeAheadLabelAt,
    context: *const c_void,
) -> Option<usize> {
    let current = current.map_or(-1, |index| i64::try_from(index).unwrap_or(i64::MAX));
    // SAFETY: The callback is called on the main thread with a live element, and `label_at` is sound to call with
    //         `context`, as the caller guarantees.
    let found = unsafe {
        (hooks(main_thread).element_steps.select_type_ahead)(select, code_point, count, current, label_at, context)
    };
    usize::try_from(found).ok()
}

/// Makes a closed shadow root, which is user agent internal, the shadow root of `host`, an element without one, with
/// manual slot assignment where `manual_slot_assignment` says so, and returns it.
///
/// Allocates. Runs no script.
#[inline]
pub(crate) fn create_user_agent_shadow_root(
    main_thread: &mut MainThread<'_>,
    host: NodeRef,
    manual_slot_assignment: bool,
) -> NodeRef {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.create_user_agent_shadow_root)(host, manual_slot_assignment) }
}

/// A step that C++ takes for a datalist element, whose options the input elements that use it as their suggestions
/// source element show, see [`data_list_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataListStep {
    /// Queues an element task given the DOM manipulation task source and the element, to call
    /// rust_html_data_list_input_notification_ran() with it, and then to tell each input element in its root whose
    /// list attribute is the element's id that its suggestions source element changed.
    QueueInputNotification,
    /// Queues an element task given the DOM manipulation task source and the element, to tell each input element in
    /// the given root that has a list attribute that its suggestions source element may have changed.
    QueueInputNotificationInTree,
}

/// Runs `step` for `data_list`, a datalist element, with `root`.
///
/// Allocates. Runs no script.
#[inline]
pub(crate) fn data_list_step(main_thread: &mut MainThread<'_>, data_list: NodeRef, step: DataListStep, root: NodeRef) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.data_list_step)(data_list, step, root) }
}

/// A step that C++ takes for an img element or for the source set of an img or link element, see [`image_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageStep {
    /// The source size that parsing the string as a sizes attribute with the img element `other`, or null, gives for
    /// the node document of the node, in CSS pixels.
    /// https://html.spec.whatwg.org/multipage/images.html#parse-a-sizes-attribute
    SourceSizeInPixels,
    /// Whether the string, a media query list, matches the environment of the node document of the node, as 1 or 0.
    MediaMatchesTheEnvironment,
    /// Whether the string is a supported image MIME type, or the empty string, as 1 or 0.
    IsSupportedImageType,
    /// Sets the dimension attribute source of the node, an img element, to `other`, a source element, or to the node
    /// itself where `other` is null.
    /// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:dimension-attribute-source
    SetDimensionAttributeSource,
    /// The device pixel ratio of the window of the node document of the node, or 1 where it has none.
    DevicePixelRatio,
    /// What the node, an img element, does as "update the image data" starts for a relevant mutation: sets its
    /// dimension attribute source to `other`, a source element, or to the node itself where `other` is null, and notes
    /// the size of the viewport that it selects an image source for.
    BeginUpdateTheImageDataForMutation,
    /// Updates the shadow tree that the node, an img element, renders its alternative text in, and the box it asks for.
    UpdateAltTextShadowTree,
    /// Forgets the map element that the node, an img element, was associated with, and tells its node document that
    /// the areas of its image maps need to be published again, as its usemap attribute changed.
    UsemapChanged,
}

/// Runs `step` for `node` with `string`, the raw word of a live string or 0, and `other`.
///
/// Parsing a sizes attribute with an img element records its last auto-sizes width, and may update the layout of its
/// document. Runs no script.
#[inline]
pub(crate) fn image_step(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    step: ImageStep,
    string: usize,
    other: Option<NodeRef>,
) -> f64 {
    // SAFETY: The callback is called on the main thread with live nodes and a live string.
    unsafe { (hooks(main_thread).element_steps.image_step)(node, step, string, other.into()) }
}

/// A step that C++ takes for a link element, whose fetches, style sheets and icons C++ keeps, see [`link_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStep {
    /// Cancels the processing of the style sheet resource of the element that is pending, if any, which then stops
    /// blocking scripts, rendering and the load event on it.
    CancelPendingStyleSheetProcessing,
    /// For a change of the disabled attribute of the element, to which the stylesheet link type applies: removes the
    /// style sheet associated with the element, if any, and keeps it aside where it comes from the latest fetch of the
    /// element.
    RemoveStyleSheetOfDisabledLink,
    /// Sets the media of the style sheet associated with the element, if any, to the argument, the raw word of a live
    /// string.
    SetStyleSheetMedia,
    /// Takes the style sheet that the element kept aside while it was disabled, if any, and associates it with the
    /// element again where the argument is 1 and the sheet still belongs with the current fetch of the element. Answers
    /// whether it did.
    RestoreStyleSheetKeptWhileDisabled,
    /// Has the style sheet that the element keeps aside while it is disabled, if any, belong with the current fetch of
    /// the element.
    KeepStyleSheetKeptWhileDisabledForCurrentFetch,
    /// Fetching and processing the linked resource of the element ends with one of the steps from here on, which C++
    /// takes after it cancels the pending processing of the style sheet resource of the element, which keeps blocking
    /// rendering, and stops the fetch of the element, if any, which then stops blocking scripts. After the step, it
    /// unblocks rendering on the element where it is render-blocking but no longer fetches a style sheet that blocks
    /// rendering.
    ///
    /// This step fetches nothing.
    FetchNothing,
    /// Removes the style sheet associated with the element, if any.
    RemoveAssociatedStyleSheet,
    /// Runs steps 1 to 6 of the default fetch and process the linked resource steps for the element, which has an href
    /// attribute that is not the empty string.
    /// https://html.spec.whatwg.org/multipage/semantics.html#default-fetch-and-process-the-linked-resource
    DefaultFetchAndProcess,
    /// The fetch and process the linked resource steps for the dns-prefetch link type.
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-dns-prefetch:fetch-and-process-the-linked-resource-2
    FetchAndProcessDnsPrefetch,
    /// The fetch and process the linked resource steps for the preconnect link type.
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-preconnect:fetch-and-process-the-linked-resource-2
    FetchAndProcessPreconnect,
    /// Steps 1 to 6 of the fetch and process the linked resource steps for the preload link type, for an element whose
    /// media attribute matches the environment.
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-preload:fetch-and-process-the-linked-resource-2
    FetchAndProcessPreload,
    /// Steps 4 to 14 of the fetch and process the linked resource steps for the modulepreload link type, with the
    /// argument, a RequestDestination, as the destination.
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload:fetch-and-process-the-linked-resource
    FetchAndProcessModulePreload,
    /// Queues an element task on the networking task source given the element to fire an event named error at it,
    /// unless the element fetched again before the task runs.
    QueueErrorEventTask,
    /// Steps 2 to 7 of the fetch and process the linked resource steps for the prefetch link type.
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-prefetch:fetch-and-process-the-linked-resource-2
    FetchAndProcessPrefetch,
}

/// Runs `step` for `link`, a link element, with `argument` as `step` says, and answers what the step asks, or false.
///
/// Can allocate and start fetches. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn link_step(main_thread: &mut MainThread<'_>, link: NodeRef, step: LinkStep, argument: usize) -> bool {
    // SAFETY: The callback is called on the main thread with a live element, and the caller keeps a string it names
    //         alive.
    unsafe { (hooks(main_thread).element_steps.link_step)(link, step, argument) }
}

/// A step that C++ takes for "update the image data" of an img element and the algorithms around it, see
/// [`image_request_step`]. The cell that a step names is a C++ HTML::SharedResourceRequest or HTML::DecodedImageData
/// that the img element keeps alive.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageRequestStep {
    /// Whether the node document of the img element is fully active, as 1 or 0.
    IsFullyActive,
    /// The shared resource request for the URL that the string parses to, for the node document and the crossorigin
    /// attribute state of the img element, or 0 where the string does not parse.
    SharedResourceRequestForUrl,
    /// Removes the callbacks with the id of the number from the shared resource request.
    RemoveCallbacks,
    /// Whether the shared resource request is fetching, as 1 or 0.
    SharedResourceRequestIsFetching,
    /// The image data of the shared resource request, or 0.
    SharedResourceRequestImageData,
    /// Takes the resource from a navigation response that the img element was given, which its next request presents
    /// instead of fetching the image, or answers 0.
    TakeResourceFromNavigationResponse,
    /// The result of encoding-parsing-and-serializing a URL given the string, relative to the node document, as a
    /// string whose reference passes to the caller, or 0 for failure.
    EncodingParseAndSerializeUrl,
    /// Whether the will lazy load element steps given the img element return true, as 1 or 0.
    WillLazyLoadElement,
    /// Stops delaying the load event of the node document for the img element.
    ClearLoadEventDelayer,
    /// Delays the load event of the node document for the img element.
    DelayLoadEvent,
    /// The list of available images of the document, which it owns.
    AvailableImagesOfDocument,
    /// The origin of the document, as a string whose reference passes to the caller, which is the same for two origins
    /// exactly where they are same origin.
    OriginOfDocument,
    /// Prunes the image caches of the document.
    PruneImageResourceCaches,
    /// Stops registering the img element with the decoded image data of its current request.
    UnregisterWithDecodedImageData,
    /// Registers the img element with the decoded image data of its current request.
    RegisterWithDecodedImageData,
    /// Tells style that the replaced content of the img element changed, as its current request did.
    RecordReplacedContentInput,
    /// Tells the layout, the rendering and the alternative text of the img element that its image data changed.
    ImageDataChanged,
    /// https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
    RestartTheAnimation,
    /// Takes the lazy load resumption steps of the img element and invokes them, and returns 1, or returns 0 where they
    /// are null.
    RunLazyLoadResumptionSteps,
    /// Rejects the decode() calls that wait for the lazy load resumption steps, as these were superseded.
    RejectDecodesWaitingForLazyLoad,
    /// Removes the shadow tree that shows the alternative text of the img element.
    RemoveAltTextShadowTree,
    /// Whether the shared resource request can be shared and is still the one the document has for its key, as 1 or 0.
    SharedResourceRequestIsTheDocumentsForItsKey,
    /// Tells paint timing that the request whose current URL is the string and whose image data is the cell became
    /// completely available, and fires an event named load at the img element.
    FireLoadEvent,
    /// Fires an event named error at the img element.
    FireErrorEvent,
}

// The states of an image request.
// https://html.spec.whatwg.org/multipage/images.html#img-req-state

pub const IMAGE_REQUEST_STATE_UNAVAILABLE: u8 = 0;
pub const IMAGE_REQUEST_STATE_PARTIALLY_AVAILABLE: u8 = 1;
pub const IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE: u8 = 2;
pub const IMAGE_REQUEST_STATE_BROKEN: u8 = 3;

/// Runs `step` for `img`, an img element, with `cell`, `string`, the raw word of a live string or 0, `number` and
/// `document`.
///
/// Firing events runs script, and so does running the lazy load resumption steps where they resume the fetch, as adding
/// callbacks to a fetch that already failed fires an error event. Rejecting decode() calls queues tasks but runs no
/// script; the other steps run no script either.
#[inline]
pub(crate) fn image_request_step(
    main_thread: &mut MainThread<'_>,
    img: NodeRef,
    step: ImageRequestStep,
    cell: *mut c_void,
    string: usize,
    number: f64,
    document: Option<NodeRef>,
) -> usize {
    // SAFETY: The callback is called on the main thread with a live img element, a cell that it keeps alive, a live
    //         string and a live document.
    unsafe { (hooks(main_thread).element_steps.image_request_step)(img, step, cell, string, number, document.into()) }
}

/// A point at which an algorithm of an img element continues later, see [`queue_image_continuation`]. The Rust
/// bindings keep what its ImageContinuationState holds until it continues, and then run html::image::continue_image()
/// with it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageContinuation {
    /// Once the node document is fully active, queue a microtask to continue "update the image data".
    UpdateTheImageDataWhenFullyActive,
    /// A microtask, the rest of "update the image data" from its step 9.
    RestOfUpdateTheImageData,
    /// An element task that finishes presenting an image from the list of available images.
    AvailableImageTask,
    /// An element task that finishes "update the image data" without a selected source.
    NoSelectedSourceTask,
    /// An element task that finishes "update the image data" where parsing the selected source failed.
    InvalidSelectedSourceTask,
    /// An element task that restarts the animation.
    RestartTheAnimationTask,
    /// Fetches the image: creates the request for the selected source, adds callbacks for the fetch to the image
    /// request, and fetches the image.
    FetchTheImage,
    /// Sets the lazy load resumption steps of the img element to fetch the image, and starts intersection-observing it.
    DeferFetchingTheImage,
    /// The lazy load resumption steps.
    LazyLoadResumption,
    /// Adds callbacks for the fetch of the image request, which continue with FetchFinished and FetchFailed.
    AwaitTheFetch,
    /// The fetch of the image finished, which continues with FetchSucceeded in a task of its own.
    FetchFinished,
    FetchSucceeded,
    FetchFailed,
    /// The fetch of the image was stopped, after which it no longer delays the load event for the img element.
    FetchStopped,
    /// Fetches the image for "react to changes in the environment": creates the request for the selected source, adds
    /// callbacks for the fetch, which continue with EnvironmentFetchFinished, and fetches it.
    FetchTheImageForEnvironment,
    /// The fetch of the image for "react to changes in the environment" finished, which continues with
    /// EnvironmentFetchSucceeded in a task of its own.
    EnvironmentFetchFinished,
    EnvironmentFetchSucceeded,
    /// An element task, step 16 of "react to changes in the environment".
    EnvironmentImageTask,
    /// An element task that sets the pending request to null if the request whose fetch for "react to changes in the
    /// environment" failed is the pending request.
    EnvironmentFetchFailedTask,
}

// The flags of an ImageContinuationState.

/// https://html.spec.whatwg.org/multipage/images.html#restart-the-animation
pub const IMAGE_CONTINUATION_RESTART_ANIMATIONS: u8 = 1 << 0;
pub const IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS: u8 = 1 << 1;
/// Whether fetching the image delays the load event of the node document.
pub const IMAGE_CONTINUATION_DELAYS_LOAD_EVENT: u8 = 1 << 2;
/// Whether the request that fetches the image has "imageset" as its initiator.
pub const IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET: u8 = 1 << 3;

/// What an ImageContinuation continues with: the strings are raw words of live strings or 0 for the empty string, and
/// the Rust bindings copy them as they queue the continuation.
#[repr(C)]
pub struct ImageContinuationState {
    /// The serial of the image request that a fetch is for, or 0.
    pub image_request: u32,
    /// The C++ HTML::SharedResourceRequest that fetches the image of that request, or null.
    // NB: An opaque pointer, as the Rust bindings keep the shared resource request alive through the continuation that
    //     holds the state.
    pub shared_resource_request: *mut c_void,
    /// The document that a fetch belongs to, as the start of its cell, or null.
    // NB: An opaque pointer, as the Rust bindings keep the document alive through the continuation that holds the
    //     state.
    pub document: *mut c_void,
    /// The URL string, the result of encoding-parsing-and-serializing the selected source.
    pub url: usize,
    pub previous_url: usize,
    pub selected_source: usize,
    pub update_the_image_data_count: u64,
    pub flags: u8,
    /// The crossorigin attribute state that the key of the image in the list of available images has.
    pub cors_setting: u8,
}

impl ImageContinuationState {
    /// The document that a fetch belongs to, or none.
    #[inline(always)]
    pub(crate) fn document(&self) -> Option<NodeRef> {
        // SAFETY: The Rust bindings keep the document of the state alive for as long as the state is.
        NonNull::new(self.document.cast::<NodeCell>()).map(|cell| unsafe { NodeRef::from_cell_unchecked(cell) })
    }

    /// Sets the document that a fetch belongs to.
    #[inline(always)]
    pub(crate) fn set_document(&mut self, document: Option<NodeRef>) {
        self.document = document.map_or(core::ptr::null_mut(), |document| {
            core::ptr::from_ref(document.cell()).cast_mut().cast()
        });
    }

    #[inline(always)]
    pub(crate) fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// Queues `continuation` for `img`, an img element whose core is `core`, with `state`. Answers, for a continuation that adds removable
/// callbacks for the fetch of the image, the id that removes them from the shared resource request, and 0 otherwise.
///
/// Adding the callbacks of a fetch that already failed runs FetchFailed right away, which fires an error event and so
/// runs script. Queuing any other continuation runs no script.
#[inline]
pub(crate) fn queue_image_continuation(
    main_thread: &mut MainThread<'_>,
    img: NodeRef,
    core: &ImageCore,
    continuation: ImageContinuation,
    state: &ImageContinuationState,
) -> u64 {
    // SAFETY: The callback is called on the main thread with a live img element, its core and live strings.
    unsafe { (hooks(main_thread).element_steps.queue_image_continuation)(img, core, continuation, state) }
}

/// The toggle task tracker of an element that a toggle event task is queued for, see [`queue_toggle_event_task`].
/// https://html.spec.whatwg.org/multipage/interaction.html#toggle-task-tracker
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleTaskTracker {
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#details-toggle-task-tracker
    Details,
    /// https://html.spec.whatwg.org/multipage/popover.html#the-popover-attribute:toggle-task-tracker
    Popover,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-toggle-task-tracker
    Dialog,
}

/// Queues an element task given the DOM manipulation task source and `element` to fire an event named toggle at it,
/// using ToggleEvent, with the oldState attribute initialized to "open" or "closed" as `old_state_is_open` says, the
/// newState attribute initialized as `new_state_is_open` says, and the source attribute initialized to `source`, and
/// then to call rust_html_toggle_task_ran() with it and `tracker`, and answers the id of the task.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-details-toggle-event-task
/// https://html.spec.whatwg.org/multipage/popover.html#queue-a-popover-toggle-event-task
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn queue_toggle_event_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    tracker: ToggleTaskTracker,
    old_state_is_open: bool,
    new_state_is_open: bool,
    source: Option<NodeRef>,
) -> u64 {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe {
        (hooks(main_thread).element_steps.queue_toggle_event_task)(
            element,
            tracker,
            old_state_is_open,
            new_state_is_open,
            source.into(),
        )
    }
}

/// Removes the task whose id is `task_id` from its task queue, if it is still in it.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn remove_task(main_thread: &mut MainThread<'_>, task_id: u64) {
    // SAFETY: The callback is called on the main thread.
    unsafe { (hooks(main_thread).element_steps.remove_task)(task_id) };
}

/// The attribute that a DOMTokenList an element keeps in Rust reflects.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenListAttribute {
    For,
    Rel,
    Sizes,
    Blocking,
    Sandbox,
}

impl TokenListAttribute {
    /// The local name of the content attribute that the DOMTokenList reflects.
    #[inline(always)]
    pub(crate) const fn local_name(self) -> &'static str {
        match self {
            Self::For => "for",
            Self::Rel => "rel",
            Self::Sizes => "sizes",
            Self::Blocking => "blocking",
            Self::Sandbox => "sandbox",
        }
    }
}

/// A new DOMTokenList that C++ allocates, whose element is `element` and whose attribute name is `attribute`, as the
/// start of its cell.
///
/// Allocates from the heap. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn create_dom_token_list(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: TokenListAttribute,
) -> NonNull<c_void> {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.create_dom_token_list)(element, attribute) }
}

/// Runs the attribute change steps of the DOMTokenList whose cell starts at `list`, whose attribute was set or removed.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn dom_token_list_attribute_changed(main_thread: &mut MainThread<'_>, list: NonNull<c_void>) {
    // SAFETY: The callback is called on the main thread with a live DOMTokenList.
    unsafe { (hooks(main_thread).element_steps.dom_token_list_attribute_changed)(list) };
}

/// Enqueues a custom element callback reaction with `element`, a form-associated custom element, callback name
/// "formDisabledCallback", and « `is_disabled` ».
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn enqueue_form_disabled_callback_reaction(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    is_disabled: bool,
) {
    // SAFETY: The callback is called on the main thread with a live form-associated custom element.
    unsafe { (hooks(main_thread).element_steps.enqueue_form_disabled_callback_reaction)(element, is_disabled) };
}

/// Enqueues a custom element callback reaction with `element`, a form-associated custom element, callback name
/// "formResetCallback", and « ».
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn enqueue_form_reset_callback_reaction(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live form-associated custom element.
    unsafe { (hooks(main_thread).element_steps.enqueue_form_reset_callback_reaction)(element) };
}

/// Runs the reset algorithm of `element`, a resettable element whose C++ class has one.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset-control
///
/// Allocates and can change the tree. Runs no script.
#[inline]
pub(crate) fn run_reset_algorithm(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element whose C++ class has a reset algorithm.
    unsafe { (hooks(main_thread).element_steps.run_reset_algorithm)(element) };
}

/// The result of encoding-parsing-and-serializing `url` relative to the node document of `node`, or none where that
/// returns failure.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-and-serializing-a-url
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn encoding_parse_and_serialize_url(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    url: &ak::Utf16String,
) -> Option<ak::Utf16String> {
    let mut serialized = 0;
    // SAFETY: The callback is called on the main thread with a live node and a live string, and passes one reference
    //         to the string it writes to the caller.
    unsafe {
        (hooks(main_thread).element_steps.encoding_parse_and_serialize_url)(node, url.raw_identity(), &mut serialized)
            .then(|| ak::Utf16String::from_raw_owned(serialized))
    }
}

/// The result of encoding-parsing a URL given `url`, relative to the node document of `node`, or None where it is
/// failure.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn encoding_parse_url(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    url: &ak::Utf16String,
) -> Option<liburl_rust::Url> {
    unsafe extern "C" fn on_url(context: *mut c_void, url: *const c_void) {
        // SAFETY: The context is the result below, and C++ lends a live URL for the call.
        unsafe {
            *context.cast::<Option<liburl_rust::Url>>() = Some((*url.cast::<liburl_rust::RustUrl>()).to_url());
        }
    }
    let mut result: Option<liburl_rust::Url> = None;
    // SAFETY: The callback is called on the main thread with a live node and a live string, and calls on_url at most
    //         once, with a live URL, before it returns.
    unsafe {
        (hooks(main_thread).element_steps.encoding_parse_url)(
            node,
            url.raw_identity(),
            (&raw mut result).cast(),
            on_url,
        );
    }
    result
}

/// The serialization of the origin of `url`.
/// https://html.spec.whatwg.org/multipage/browsers.html#ascii-serialisation-of-an-origin
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn serialize_origin_of_url(main_thread: &mut MainThread<'_>, url: &liburl_rust::Url) -> ak::Utf16String {
    let url = liburl_rust::RustUrl::from_url(url);
    // SAFETY: The callback is called on the main thread with a URL that lives for the call, and passes one reference
    //         to the string it returns to the caller.
    unsafe {
        ak::Utf16String::from_raw_owned((hooks(main_thread).element_steps.serialize_origin_of_url)(
            (&raw const url).cast(),
        ))
    }
}

/// Has the style of `element`, an element that creates hyperlinks, follow its hyperlink state, which changed, and where
/// `href_attribute_changed` is set, the link that the page reports while it is hovered.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn hyperlink_state_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    href_attribute_changed: bool,
) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.hyperlink_state_changed)(element, href_attribute_changed) }
}

/// What the activation behavior of an element that creates hyperlinks reads of the element and of the event that
/// activates it, which C++ keeps.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HyperlinkActivationFacts {
    /// Whether the event is a MouseEvent.
    pub is_mouse_event: bool,
    /// Whether the event is a MouseEvent with the modifier key of the platform for opening a link in a new tab.
    pub platform_ctrl_key: bool,
    /// Whether the element is editable or an editing host.
    pub is_editable_or_editing_host: bool,
    /// The user navigation involvement of the event, as HTML::UserNavigationInvolvement numbers it.
    pub user_involvement: u8,
    /// The offset of a MouseEvent from the padding edge of its target, in CSS pixels in fixed point with 6 fractional
    /// bits, as CSSPixels has them.
    pub offset_x: i32,
    pub offset_y: i32,
}

/// What the activation behavior of `element`, an element that creates hyperlinks, reads of it and of `event`.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn hyperlink_activation_facts(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    event: EventRef,
) -> HyperlinkActivationFacts {
    // SAFETY: The callback is called on the main thread with a live element and event.
    unsafe { (hooks(main_thread).element_steps.hyperlink_activation_facts)(element, event) }
}

/// Follows the hyperlink that `element` creates, with `hyperlink_suffix` and `user_involvement`.
/// https://html.spec.whatwg.org/multipage/links.html#following-hyperlinks-2
///
/// Can run script, allocate and change the tree.
pub(crate) fn follow_the_hyperlink(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    hyperlink_suffix: Option<&ak::Utf16String>,
    user_involvement: u8,
) {
    // SAFETY: The callback is called on the main thread with a live element, and the suffix lives for the call.
    unsafe {
        (hooks(main_thread).element_steps.follow_the_hyperlink)(
            element,
            hyperlink_suffix.map_or(0, ak::Utf16String::raw_identity),
            user_involvement,
        );
    }
}

/// Downloads the hyperlink that `element` creates, with `hyperlink_suffix` and `user_involvement`.
/// https://html.spec.whatwg.org/multipage/links.html#downloading-hyperlinks
///
/// Can run script, allocate and change the tree.
pub(crate) fn download_the_hyperlink(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    hyperlink_suffix: Option<&ak::Utf16String>,
    user_involvement: u8,
) {
    // SAFETY: The callback is called on the main thread with a live element, and the suffix lives for the call.
    unsafe {
        (hooks(main_thread).element_steps.download_the_hyperlink)(
            element,
            hyperlink_suffix.map_or(0, ak::Utf16String::raw_identity),
            user_involvement,
        );
    }
}

/// Has the images that use the image map of `area`, an area element whose shape changed, repaint the focus outline of
/// the area, where it is focused.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn area_shape_changed(main_thread: &mut MainThread<'_>, area: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live area element.
    unsafe { (hooks(main_thread).element_steps.area_shape_changed)(area) }
}

/// Gives `host`, a progress or meter element without a shadow root, a closed shadow root that is internal to the user
/// agent, holding a bar that draws as a slider track and, in the bar, a fill that draws as its fill, and returns the
/// bar.
///
/// Allocates. Runs no script.
pub(crate) fn create_slider_shadow_tree(main_thread: &mut MainThread<'_>, host: NodeRef) -> NodeRef {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.create_slider_shadow_tree)(host) }
}

/// Sets the width of `fill`, the fill of a slider shadow tree, to `percentage` percent, or removes it where that is
/// None.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn set_slider_fill_width(main_thread: &mut MainThread<'_>, fill: NodeRef, percentage: Option<f64>) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe {
        (hooks(main_thread).element_steps.set_slider_fill_width)(fill, percentage.is_some(), percentage.unwrap_or(0.0));
    }
}

/// Has the style of `meter`, a meter element, follow the region of its gauge its actual value is in.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn meter_value_state_changed(main_thread: &mut MainThread<'_>, meter: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.meter_value_state_changed)(meter) }
}

/// The serialization of the result of parsing `url` with the fallback base URL of `document` and its character
/// encoding, or none where parsing returns failure.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fallback-base-url
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn parse_and_serialize_url_with_fallback_base_url(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    url: &ak::Utf16String,
) -> Option<ak::Utf16String> {
    let mut serialized = 0;
    // SAFETY: The callback is called on the main thread with a live document and a live string, and passes one
    //         reference to the string it writes to the caller.
    unsafe {
        (hooks(main_thread)
            .element_steps
            .parse_and_serialize_url_with_fallback_base_url)(document, url.raw_identity(), &mut serialized)
        .then(|| ak::Utf16String::from_raw_owned(serialized))
    }
}

/// The container of the node navigable of the node document of `node`, if it has one.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#navigable-container
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn navigable_container(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.navigable_container)(node) }.into()
}

/// The appropriate template contents owner document of `document`, which this makes, and keeps, the first time it is
/// asked for.
/// https://html.spec.whatwg.org/multipage/scripting.html#appropriate-template-contents-owner-document
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn appropriate_template_contents_owner_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> NodeRef {
    // SAFETY: The callback is called on the main thread with a live document, and returns a live document.
    unsafe {
        (hooks(main_thread)
            .element_steps
            .appropriate_template_contents_owner_document)(document)
    }
}

/// The manual slot assignment of `slottable`, which C++ keeps in the rare data of the node.
/// https://dom.spec.whatwg.org/#slottable-manual-slot-assignment
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn manual_slot_assignment(main_thread: &mut MainThread<'_>, slottable: NodeRef) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live slottable, and returns a live slot or null.
    unsafe { (hooks(main_thread).element_steps.manual_slot_assignment)(slottable) }.into()
}

/// Sets the manual slot assignment of `slottable` to `slot`, or to null.
/// https://dom.spec.whatwg.org/#slottable-manual-slot-assignment
///
/// May allocate. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn set_manual_slot_assignment(main_thread: &mut MainThread<'_>, slottable: NodeRef, slot: Option<NodeRef>) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).element_steps.set_manual_slot_assignment)(slottable, slot.into()) }
}

/// Drops what the document of `node` has cached of the accessibility data of `node`, if the page is interested in
/// accessibility.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn invalidate_cached_accessibility_data(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.invalidate_cached_accessibility_data)(node) }
}

/// Which of the colors of the links of a document the link, alink or vlink attribute of a body element gives.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkColor {
    Normal,
    Active,
    Visited,
}

/// Sets the color of the links of `document` that `kind` names to `color`, as red, green, blue and alpha, or to none.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn set_link_color(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    kind: LinkColor,
    color: Option<[u8; 4]>,
) {
    // NB: C++ reads the color as a Gfx::Color, whose value has the alpha, red, green and blue from its top byte down.
    let [red, green, blue, alpha] = color.unwrap_or_default();
    let value = u32::from_be_bytes([alpha, red, green, blue]);
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.set_link_color)(document, kind, color.is_some(), value) }
}

/// Runs the attribute change steps of the event handler content attribute of `element` named `name`, whose value is
/// now the string whose raw word is `value`, or none.
/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-attributes:concept-element-attributes-change-ext
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn event_handler_content_attribute_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    value: Option<usize>,
) {
    // SAFETY: The callback is called on the main thread with a live element, whose name and value the caller holds
    //         references to.
    unsafe {
        (hooks(main_thread).element_steps.event_handler_content_attribute_changed)(
            element,
            NonNull::from(name),
            value.unwrap_or(0),
            value.is_some(),
        );
    }
}

/// The names of the elements that Rust creates through [`create_html_element`]: those that the methods of tables, table
/// sections and rows create, the option elements that an HTMLOptionsCollection appends, the br elements of a rendered
/// text fragment, the title elements, in the HTML namespace or the SVG one, that the title setter of a document creates,
/// and the br and li elements that editing algorithms create.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreatedElementName {
    Caption,
    THead,
    TBody,
    TFoot,
    Tr,
    Td,
    Option,
    Br,
    Title,
    /// A title element in the SVG namespace.
    SvgTitle,
    Div,
    Slot,
    /// An svg element in the SVG namespace.
    Svg,
    /// A path element in the SVG namespace.
    SvgPath,
    Li,
    Span,
}

/// The result of creating an element given the node document `document`, the local name `name` and the HTML namespace,
/// which C++ does.
/// https://dom.spec.whatwg.org/#concept-create-element
///
/// Allocates from the heap. Runs no script, as no custom element definition has such a name, and leaves the tree as it
/// is.
#[inline]
pub(crate) fn create_html_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    name: CreatedElementName,
) -> NodeRef {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.create_html_element)(document, name) }
}

/// String replaces all with the string `value` within `element`, an SVG title element, which C++ does, telling the page
/// of the title once rather than as each step changes the element's children.
///
/// Allocates. Runs no script.
#[inline]
pub(crate) fn svg_title_element_set_text(main_thread: &mut MainThread<'_>, element: NodeRef, value: BorrowedString) {
    // SAFETY: The callback is called on the main thread with a live SVG title element and a live string.
    unsafe { (hooks(main_thread).element_steps.svg_title_element_set_text)(element, value.raw()) }
}

/// Tells the page of the theme color of `document`, which the meta elements named theme-color give.
/// https://html.spec.whatwg.org/multipage/semantics.html#meta-theme-color
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn obtain_theme_color(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.obtain_theme_color)(document) }
}

/// Has `document` take in the color schemes that the meta elements named color-scheme give.
/// https://html.spec.whatwg.org/multipage/semantics.html#meta-color-scheme
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn obtain_supported_color_schemes(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).element_steps.obtain_supported_color_schemes)(document) }
}

/// Steps 4 to 6 of updating the referrer policy of `document` from the content attribute of a meta element named
/// referrer, whose value is `content`.
/// https://html.spec.whatwg.org/multipage/semantics.html#meta-referrer
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn set_referrer_policy_from_meta_content(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    content: &ak::Utf16String,
) {
    // SAFETY: The callback is called on the main thread with a live document and a live string.
    unsafe {
        (hooks(main_thread).element_steps.set_referrer_policy_from_meta_content)(document, content.raw_identity());
    }
}

/// Runs the shared declarative refresh steps with the node document of `meta_element`, `input`, and `meta_element`.
/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#shared-declarative-refresh-steps
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn run_shared_declarative_refresh_steps(
    main_thread: &mut MainThread<'_>,
    meta_element: NodeRef,
    input: &ak::Utf16String,
) {
    // SAFETY: The callback is called on the main thread with a live meta element and a live string.
    unsafe {
        (hooks(main_thread).element_steps.run_shared_declarative_refresh_steps)(meta_element, input.raw_identity());
    }
}

/// Sets the pragma-set default language of `document` to `candidate`, which changes the language of the elements
/// that take it.
/// https://html.spec.whatwg.org/multipage/semantics.html#pragma-set-default-language
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn set_pragma_set_default_language(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    candidate: &ak::Utf16String,
) {
    // SAFETY: The callback is called on the main thread with a live document and a live string.
    unsafe { (hooks(main_thread).element_steps.set_pragma_set_default_language)(document, candidate.raw_identity()) }
}

/// Steps 3 to 5 of the Content security policy state of a meta element, whose content attribute's value is `input`,
/// which enforce the policy it gives on `document`.
/// https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-content-security-policy
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn enforce_meta_content_security_policy(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    input: &ak::Utf16String,
) {
    // SAFETY: The callback is called on the main thread with a live document and a live string.
    unsafe { (hooks(main_thread).element_steps.enforce_meta_content_security_policy)(document, input.raw_identity()) }
}

/// Tells `document` which of its base elements are the first base element with an href attribute and the first base
/// element with a target attribute, in tree order, either of which may have changed, as may the href attribute of the
/// first with one where `href_of_first_base_element_with_href_changed` says so. Sets the frozen base URL of the first
/// with an href attribute where the spec says to.
/// https://html.spec.whatwg.org/multipage/semantics.html#frozen-base-url
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn first_base_elements_changed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    first_base_element_with_href: Option<NodeRef>,
    first_base_element_with_target: Option<NodeRef>,
    href_of_first_base_element_with_href_changed: bool,
) {
    // SAFETY: The callback is called on the main thread with a live document and live base elements of it.
    unsafe {
        (hooks(main_thread).element_steps.first_base_elements_changed)(
            document,
            first_base_element_with_href.into(),
            first_base_element_with_target.into(),
            href_of_first_base_element_with_href_changed,
        );
    }
}

/// The C++ scope that serves the insertion steps of the subtrees that join the children of one connected parent in one
/// insertion, DOM::SubtreeInsertionScope, which lives in the C++ frame below the Rust code that inserts them, see
/// with_subtree_insertion_scope(). It remembers the form and fieldset ancestors of the parent as they are first asked
/// for, and says whether the content blocker has cosmetic rules, which it reads as it opens.
#[derive(Clone, Copy)]
pub(crate) struct SubtreeInsertionScope {
    scope: NonNull<c_void>,
    content_blocker_has_cosmetic_rules: bool,
}

/// The callback of with_subtree_insertion_scope() that runs its steps, whose closure, of type `C`, is the context.
///
/// # Safety
///
/// The context must point to a live closure of type `C`, which nothing else uses for the call.
unsafe extern "C" fn run_steps_in_subtree_insertion_scope<C: FnMut(SubtreeInsertionScope)>(
    context: *mut c_void,
    scope: NonNull<c_void>,
    content_blocker_has_cosmetic_rules: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { &mut *context.cast::<C>() };
    steps(SubtreeInsertionScope {
        scope,
        content_blocker_has_cosmetic_rules,
    });
}

/// The callback that runs the closure `steps` with its scope, see run_steps_in_subtree_insertion_scope().
fn subtree_insertion_scope_steps_of<C: FnMut(SubtreeInsertionScope)>(
    _steps: &C,
) -> unsafe extern "C" fn(context: *mut c_void, scope: NonNull<c_void>, content_blocker_has_cosmetic_rules: bool) {
    run_steps_in_subtree_insertion_scope::<C>
}

/// Runs `steps` once, inside a C++ scope that serves the insertion steps of the subtrees that join the children of
/// `parent`, which is connected, see inserted_into_connected_children(). The scope serves no other steps.
///
/// Can run script, allocate and change the tree, as `steps` can.
pub(crate) fn with_subtree_insertion_scope<'host>(
    main_thread: &mut MainThread<'host>,
    parent: NodeRef,
    mut steps: impl FnMut(&mut MainThread<'host>, SubtreeInsertionScope),
) {
    let hooks = hooks(main_thread);
    let mut run_steps = |scope: SubtreeInsertionScope| steps(main_thread, scope);
    let callback = subtree_insertion_scope_steps_of(&run_steps);
    // SAFETY: The callback is called on the main thread with a live node, and calls `callback` once, with the closure
    //         as the context, which lives for the call, and a scope that lives for that call.
    unsafe { (hooks.with_subtree_insertion_scope)(parent, (&raw mut run_steps).cast(), callback) }
}

/// What the DOM's insertions do for `node` after steps 7.2 to 7.6, which have inserted it into the children of `parent`,
/// which is connected, or not where `parent` does not allow it: brings the state of the focused area to the ancestors
/// of a subtree that holds it, records the arrival of the subtree for the style engine, and runs step 7.7 through
/// rust_dom_run_insertion_steps(), inside `scope`, which serves the insertion steps of the subtree while they run.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn inserted_into_connected_children(
    main_thread: &mut MainThread<'_>,
    scope: SubtreeInsertionScope,
    parent: NodeRef,
    node: NodeRef,
    any_node_has_post_connection_steps: &mut bool,
) {
    // SAFETY: The callback is called on the main thread with live nodes, inside the call of the callback that opened
    //         the scope.
    unsafe {
        (hooks(main_thread).inserted_into_connected_children)(
            scope.scope,
            scope.content_blocker_has_cosmetic_rules,
            parent,
            node,
            any_node_has_post_connection_steps,
        );
    }
}

/// Runs the insertion steps with `node`, then, if it is connected, step 7.7.1 or 7.7.2 of inserting nodes for it.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn run_insertion_steps<I: Inserter>(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (insertion_hooks::<I>(main_thread).run_insertion_steps)(node) }
}

/// Step 9 of inserting `node`, whose nodes are `nodes`, into `parent`: runs the children changed steps for `parent`.
/// Then marks the layout tree for the inserted nodes.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn end_insertion<I: Inserter>(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    node: NodeRef,
    nodes: &[NodeRef],
) {
    // OPTIMIZATION: The callback runs the children changed steps, which can have nothing to do, see
    //               children_changed_steps_do_nothing(). For the DOM's insertions, it then marks the layout tree for
    //               a parent that is connected, which it checks after those steps. A parent that is not connected
    //               before them stays so where they do nothing.
    if !(I::KIND == InsertionKind::Dom && parent.is_connected()) && children_changed_steps_do_nothing(parent) {
        return;
    }
    // SAFETY: The callback is called on the main thread with live nodes, which the caller roots.
    unsafe { (insertion_hooks::<I>(main_thread).end_insertion)(parent, node, ak::Span::new(nodes)) }
}

/// The steps of removing all children of `parent` that concern only `parent`, and so run once before the first child
/// is removed: tells the editing history of the mutation and consumes the deferred style change events of the document.
/// Answers what the removals keep across them.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn begin_removing_all_children(main_thread: &mut MainThread<'_>, parent: NodeRef) -> ChildrenRemoval {
    // OPTIMIZATION: The callback consumes the deferred style change event, which only a document whose style engine
    //               may have deferred one has, and finds whether a child holds the focused area of the document, which
    //               is connected.
    let may_have_deferred_style_change_event =
        notify_editing_history_and_check_deferred_style_change_event(parent.document());
    if !parent.is_connected() && !may_have_deferred_style_change_event {
        return ChildrenRemoval {
            a_child_holds_a_propagating_state_source: false,
            list_owner_renumber_scheduled: false,
            children_already_reported: 0,
        };
    }
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).begin_removing_all_children)(parent) }
}

/// The steps of removing all children of `parent` that concern only `parent`, and so run once after the last child is
/// removed: runs the children changed steps for `parent`.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn end_removing_all_children(main_thread: &mut MainThread<'_>, parent: NodeRef) {
    // OPTIMIZATION: The children changed steps can have nothing to do, see children_changed_steps_do_nothing(). Nor
    //               can the steps for the targets of pointers, see DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET.
    if children_changed_steps_do_nothing(parent) && !parent.document_core().has_had_pointer_boundary_target() {
        return;
    }
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).end_removing_all_children)(parent) }
}

/// The steps of removing `node` from `parent` that come before the node leaves its parent's children, but for the live
/// range and NodeIterator pre-remove steps: tells the editing history, the document and the page of the removal,
/// schedules the list item renumbering the removal causes, and records the removal for layout and the style engine.
///
/// For one of all the children of `parent`, which `children_removal` tracks, the steps that
/// begin_removing_all_children() ran for every child are left out, and the facts every child shares are read from and
/// kept in `children_removal`.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn prepare_removal(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    children_removal: Option<&mut ChildrenRemoval>,
) -> RemovalFacts {
    // OPTIMIZATION: What the callback does, and when it does it:
    //               - For a node removed on its own, it consumes the deferred style change event, which only a
    //                 document whose style engine may have deferred one has.
    //               - It tells the page of the removal of a connected node, and reports the removal of a node the style
    //                 engine tracks, which is connected, to layout and the style engine.
    //               - It finds whether the subtree holds the focused area of the document, which is connected.
    //               - It schedules the renumbering of the list of an element's list owner, which an element without
    //                 one has none of, see element_has_list_owner().
    //               Where it does none of that, the facts it answers are all false.
    // NB: The removal of all children told the editing history for each of them, see begin_removing_all_children().
    let may_have_deferred_style_change_event =
        children_removal.is_none() && notify_editing_history_and_check_deferred_style_change_event(node.document());
    if !node.is_connected() && !may_have_deferred_style_change_event && !element_has_list_owner(node) {
        return RemovalFacts {
            was_connected: false,
            was_tracked_by_style_engine: false,
            holds_a_propagating_state_source: false,
        };
    }
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).prepare_removal)(node, parent, children_removal) }
}

/// The steps of removing `node` from `parent` after it has left its parent's children and the slottables have been
/// assigned: pins the style records of the boxes of a subtree that was not connected, and takes the state of the focused
/// or hovered node out of the old ancestors of a subtree that held it, which start at `old_assigned_slot`, the slot the
/// node was assigned to, where it was an element assigned to one.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn after_removal_unlink(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    old_assigned_slot: Option<NodeRef>,
    facts: RemovalFacts,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).after_removal_unlink)(node, parent, old_assigned_slot.into(), facts) }
}

/// Step 17 of removing `node` from `parent`, whose previous sibling was `old_previous_sibling`: runs the children changed
/// steps for `parent`.
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn finish_removal(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    old_previous_sibling: Option<NodeRef>,
) {
    // OPTIMIZATION: The children changed steps can have nothing to do, see children_changed_steps_do_nothing(). Nor
    //               can the steps for the targets of pointers, see DOCUMENT_STYLE_HAS_HAD_POINTER_BOUNDARY_TARGET.
    if children_changed_steps_do_nothing(parent) && !parent.document_core().has_had_pointer_boundary_target() {
        return;
    }
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).finish_removal)(node, parent, old_previous_sibling.into()) }
}

/// Runs the removing steps with `node`, `is_subtree_root` and `parent`, as Node::removed_from() does, after cancelling
/// the CSS animations and transitions of an element the style engine tracked. Then, if `is_parent_connected`, enqueues
/// a "disconnectedCallback" custom element callback reaction for `node` if it is custom. For the root of the removed
/// subtree, `is_parent_connected` is ignored: the callback reads whether `parent` is connected after the root's
/// removing steps.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
///
/// Can run script, allocate and change the tree.
#[allow(clippy::too_many_arguments)]
#[inline]
pub(crate) fn run_removing_steps(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    parent: NodeRef,
    parent_root: NodeRef,
    was_tracked_by_style_engine: bool,
    is_parent_connected: bool,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe {
        (hooks(main_thread).run_removing_steps)(
            node,
            is_subtree_root,
            parent,
            parent_root,
            was_tracked_by_style_engine,
            is_parent_connected,
        );
    }
}

/// Step 3 of adopting `node`, which has no parent, into `document`, which is not `old_document`, its node document
/// before the adoption: runs the steps for each of its shadow-including inclusive descendants, and moves what the
/// systems whose state C++ keeps keep for the subtree, such as adopted style sheets, and the document registry of
/// live ranges, from `old_document` to `document`.
/// https://dom.spec.whatwg.org/#concept-node-adopt
///
/// Can run script, allocate and change the tree.
#[inline]
pub(crate) fn adopt_from_other_document(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    old_document: NodeRef,
    document: NodeRef,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).adopt_from_other_document)(node, old_document, document) }
}

/// What moving `node` from `old_parent`, whose root is `old_parent_root`, into `new_parent` does before it runs the
/// live range pre-remove steps and the NodeIterator pre-remove steps given `node`, steps 9 and 10: tells the page of
/// the move, consumes the deferred style change events of the document, and keeps in `scope` the `:read-write` state
/// of the elements of a subtree that changes editability. Then has the style engine take in its pending arrivals, keeps
/// in `scope` where an element was and whether the subtree holds the focused or hovered node, marks the layout tree of
/// `old_parent`, and unregisters the anchor names a subtree that leaves its tree scope registered.
/// https://dom.spec.whatwg.org/#move
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn begin_move(
    main_thread: &mut MainThread<'_>,
    scope: &mut MoveScope,
    node: NodeRef,
    old_parent: NodeRef,
    old_parent_root: NodeRef,
    new_parent: NodeRef,
) {
    // SAFETY: The callback is called on the main thread with live nodes and the scope of the move.
    unsafe { (hooks(main_thread).moving.begin_move)(scope, node, old_parent, old_parent_root, new_parent) }
}

/// What moving `node`, which has joined the children of `new_parent`, from `old_parent`, whose root was
/// `old_parent_root`, does before steps 22 to 24: records the move for the style engine, marks the layout tree,
/// refreshes the lookup caches of the document, and takes the state of the focused or hovered node out of the old
/// ancestors of a subtree that holds it.
/// https://dom.spec.whatwg.org/#move
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn after_move_link(
    main_thread: &mut MainThread<'_>,
    scope: &mut MoveScope,
    node: NodeRef,
    old_parent: NodeRef,
    old_parent_root: NodeRef,
    new_parent: NodeRef,
) {
    // SAFETY: The callback is called on the main thread with live nodes and the scope of the move.
    unsafe { (hooks(main_thread).moving.after_link)(scope, node, old_parent, old_parent_root, new_parent) }
}

/// Steps 25.2 and 25.3 of moving a node from `old_parent` into `new_parent`, for `inclusive_descendant`, a
/// shadow-including inclusive descendant of the moved node: if `inclusive_descendant` is custom and `new_parent` is
/// connected, enqueues a custom element callback reaction with it, callback name "connectedMoveCallback", and « », and
/// then runs the moving steps with `inclusive_descendant`, `is_subtree_root` and `old_parent`.
/// https://dom.spec.whatwg.org/#move
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn run_moving_steps(
    main_thread: &mut MainThread<'_>,
    inclusive_descendant: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_parent: NodeRef,
    new_parent: NodeRef,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe {
        (hooks(main_thread).moving.run_moving_steps)(inclusive_descendant, is_subtree_root, old_parent, new_parent);
    }
}

/// What moving `node` from `old_parent`, where its previous sibling was `old_previous_sibling`, into `new_parent` does
/// after steps 26 and 27: invalidates the styles of the elements whose `:read-write` state the move changed, and does
/// for an <html> or media element parent what the children changed steps, which a move does not run, would have done.
/// https://dom.spec.whatwg.org/#move
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn end_move(
    main_thread: &mut MainThread<'_>,
    scope: &mut MoveScope,
    node: NodeRef,
    old_parent: NodeRef,
    new_parent: NodeRef,
    old_previous_sibling: Option<NodeRef>,
) {
    // SAFETY: The callback is called on the main thread with live nodes and the scope of the move.
    unsafe {
        (hooks(main_thread).moving.end_move)(scope, node, old_parent, new_parent, old_previous_sibling.into());
    }
}

/// Tells the selection and the highlights of each live range of `document` that the live range pre-remove steps set the
/// start or end of, which RANGE_BOUNDARY_POINT_SET_BY_MUTATION marks, of the change, and clears the marks.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn live_range_boundary_points_set(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).live_range_boundary_points_set)(document) }
}

/// Tells the owner document, the selection and the highlights of `range` that a range method has set its start or end,
/// as setting them through the range's methods does.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn range_boundary_points_set(main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>) {
    // SAFETY: The callback is called on the main thread with a live range.
    unsafe { (hooks(main_thread).range_boundary_points_set)(range) }
}

/// Tells the selection and the highlights of `range` that collapse() has set its start or end, as collapsing it through
/// the range's methods does.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn range_collapsed(main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>) {
    // SAFETY: The callback is called on the main thread with a live range.
    unsafe { (hooks(main_thread).range_collapsed)(range) }
}

/// A new live range whose start is (`start_node`, `start_offset`) and whose end is (`end_node`, `end_offset`), which
/// C++ allocates.
///
/// Allocates from the heap. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn create_range(
    main_thread: &mut MainThread<'_>,
    start_node: NodeRef,
    start_offset: u32,
    end_node: NodeRef,
    end_offset: u32,
) -> NonNull<RangeCell> {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).create_range)(start_node, start_offset, end_node, end_offset) }
}

/// Tells the rest of the engine that the range of the selection of `document` changed from `old_range` to `new_range`,
/// either of which may be none: the old range is no longer the selection's, and the new one is. This invalidates the
/// painted selection, schedules a selectionchange event, unsets the state and value overrides where a boundary point
/// changed, ends typing coalescence in the editing history, and focuses an editing host that the new range starts in.
///
/// Allocates, and can run script, as focusing an editing host fires events.
#[inline]
pub(crate) fn selection_range_changed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    old_range: Option<NonNull<RangeCell>>,
    new_range: Option<NonNull<RangeCell>>,
) {
    // SAFETY: The callback is called on the main thread with a live document and live ranges, which the caller keeps
    //         alive.
    unsafe { (hooks(main_thread).selection_range_changed)(document, old_range, new_range) }
}

/// Tells the rest of the engine that the user moved or extended the selection of `document`: it restarts the blinking
/// of the cursor where `reset_cursor_blink_cycle` holds, repaints the cursor, and scrolls the focus of the selection
/// into view.
///
/// Brings layout up to date. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn selection_moved_by_user(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    reset_cursor_blink_cycle: bool,
) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).selection_moved_by_user)(document, reset_cursor_blink_cycle) }
}

/// The innerHeight of the window of `document`, or zero where it has none.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn window_inner_height(main_thread: &mut MainThread<'_>, document: NodeRef) -> i32 {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).window_inner_height)(document) }
}

/// Whether the filter that C++ keeps for `collection` matches `node`.
///
/// Can allocate. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn collection_filter_matches(
    main_thread: &mut MainThread<'_>,
    collection: &CollectionCell,
    node: NodeRef,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live collection and node.
    unsafe { (hooks(main_thread).collection_filter_matches)(collection, node) }
}

/// The first element in `collection`, an HTMLCollection, whose id or name is `key`, as C++ finds it in the map from
/// names to elements that it keeps for the collection until the tree or the attributes change.
/// https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn collection_named_item(
    main_thread: &mut MainThread<'_>,
    collection: &CollectionCell,
    key: &ak::Utf16String,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live collection and a string that lives for the call.
    unsafe { (hooks(main_thread).collection_named_item)(collection, key.raw_identity()) }.into()
}

/// A new HTMLCollection that C++ allocates, rooted at `root`, with the scope `scope` and the filter `filter`, which
/// needs no C++ state.
///
/// Allocates from the heap. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn create_collection(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    scope: CollectionScope,
    filter: CollectionFilter,
) -> NonNull<CollectionCell> {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).create_collection)(root, scope, filter) }
}

/// Has C++ allocate the rare data of `node`, which holds its registered observer list.
///
/// Allocates outside the heap. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn ensure_rare_data(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).ensure_rare_data)(node) }
}

/// Tells what hears of every mutation in the document of `target` but its mutation observers, an assistive
/// technology, the document's translator and DevTools, of the mutation a mutation record made of `facts`,
/// `added_nodes`, `removed_nodes`, `previous_sibling` and `next_sibling` is queued for.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn mutation_side_effects(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    facts: &MutationRecordFacts,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
    previous_sibling: Option<NodeRef>,
    next_sibling: Option<NodeRef>,
) {
    // SAFETY: The callback is called on the main thread with live nodes, which the caller roots, and the strings of the
    //         facts, which the caller holds.
    unsafe {
        (hooks(main_thread).mutation_side_effects)(
            target,
            facts,
            ak::Span::new(added_nodes),
            ak::Span::new(removed_nodes),
            previous_sibling.into(),
            next_sibling.into(),
        );
    }
}

/// Steps 5 and 6 of queuing a mutation record for `target`: for each of `interested_observers`, which is not empty,
/// enqueues a new MutationRecord made of `facts`, with oldValue null where the observer does not map to it,
/// `added_nodes`, `removed_nodes`, `previous_sibling` and `next_sibling` to its record queue and appends it to the
/// surrounding agent's pending mutation observers. Then queues a mutation observer microtask.
/// https://dom.spec.whatwg.org/#queue-a-mutation-record
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[allow(clippy::too_many_arguments)]
#[inline]
pub(crate) fn enqueue_mutation_records(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    facts: &MutationRecordFacts,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
    previous_sibling: Option<NodeRef>,
    next_sibling: Option<NodeRef>,
    interested_observers: &[InterestedObserver],
) {
    // SAFETY: The callback is called on the main thread with live nodes, which the caller roots, the strings of the
    //         facts, which the caller holds, and live observers, which the registered observer lists of the inclusive
    //         ancestors of the target keep alive.
    unsafe {
        (hooks(main_thread).enqueue_mutation_records)(
            target,
            facts,
            ak::Span::new(added_nodes),
            ak::Span::new(removed_nodes),
            previous_sibling.into(),
            next_sibling.into(),
            ak::Span::new(interested_observers),
        );
    }
}

/// Steps 1.6 to 1.8 of adding transient registered observers, for `observer`, a DOM::MutationObserver, which a new
/// transient registered observer on `node` has: appends a weak reference to `node` to the observer's transient node set,
/// appends the observer to the surrounding agent's pending mutation observers, and queues a mutation observer
/// microtask.
/// https://dom.spec.whatwg.org/#add-transient-registered-observers
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn transient_registered_observer_added(
    main_thread: &mut MainThread<'_>,
    observer: *const c_void,
    node: NodeRef,
) {
    // SAFETY: The callback is called on the main thread with a live observer, which node's registered observer list
    //         keeps alive, and a live node.
    unsafe { (hooks(main_thread).transient_registered_observer_added)(observer, node) }
}

/// Steps 1 to 4 and 6 of cloning a single node `node` with `document` and the fallback registry `fallback_registry`:
/// makes the copy, and gives it the state of `node` that its interface has but for an element's attributes, which the
/// caller copies. For a node that is no element, also runs the cloning steps of cloning a node with `subtree`, step 3
/// of it. Answers the copy, or none where a step threw, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#clone-a-single-node
/// https://dom.spec.whatwg.org/#concept-node-clone
///
/// Allocates, and changes no tree but for the template contents the cloning steps of a template clone into. Runs no
/// script, as it creates elements without synchronous custom element constructors.
#[inline]
pub(crate) fn clone_single_node(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    document: NodeRef,
    node: NodeRef,
    fallback_registry: FallbackRegistry,
    subtree: bool,
) -> Option<NodeRef> {
    let mut copy = NullableNodeRef::from(None);
    // SAFETY: The callback is called on the main thread with live nodes, the fallback registry of the clone, and the
    //         slot of the clone's exception.
    let ok = unsafe {
        (hooks(main_thread).cloning.clone_single_node)(exception, document, node, fallback_registry, subtree, &mut copy)
    };
    ok.then(|| Option::from(copy).expect("a callback that does not throw makes a copy"))
}

/// The rest of cloning a single node, the element `node`, into `copy` after its attributes: has `copy` take the inline
/// style declarations of `node`, and runs the cloning steps of cloning a node with `subtree`, step 3 of it. Answers
/// false where a step threw, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#clone-a-single-node
/// https://dom.spec.whatwg.org/#concept-node-clone
///
/// Allocates, and changes no tree but for the template contents the cloning steps of a template clone into. Runs no
/// script.
#[inline]
pub(crate) fn run_element_cloning_steps(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    node: NodeRef,
    copy: NodeRef,
    subtree: bool,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes and the slot of the clone's exception.
    unsafe { (hooks(main_thread).cloning.run_element_cloning_steps)(exception, node, copy, subtree) }
}

/// Steps 6.1 to 6.6 of cloning a node, for `node`, a shadow host, and its copy `copy`: where the shadow root of `node`
/// is clonable, attaches a shadow root to `copy` like it, and answers it. Answers Ok(None) where the shadow root is not
/// clonable, and Err(()) where a step threw, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#concept-node-clone
///
/// Allocates. Runs no script, and changes no tree.
#[inline]
pub(crate) fn attach_shadow_root_copy(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    node: NodeRef,
    copy: NodeRef,
) -> Result<Option<NodeRef>, ()> {
    let mut shadow_root_copy = NullableNodeRef::from(None);
    // SAFETY: The callback is called on the main thread with live nodes and the slot of the clone's exception.
    let ok =
        unsafe { (hooks(main_thread).cloning.attach_shadow_root_copy)(exception, node, copy, &mut shadow_root_copy) };
    match ok {
        true => Ok(shadow_root_copy.into()),
        false => Err(()),
    }
}

/// Has `slottable`'s assigned slot go from `old_slot` to `new_slot`, and tells the systems whose state C++ keeps,
/// the page, the document and the style engine, of the change.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn assigned_slot_changed(
    main_thread: &mut MainThread<'_>,
    slottable: NodeRef,
    old_slot: Option<NodeRef>,
    new_slot: Option<NodeRef>,
) {
    // SAFETY: The callback is called on the main thread with live nodes.
    unsafe { (hooks(main_thread).slots.assigned_slot_changed)(slottable, old_slot.into(), new_slot.into()) }
}

/// Runs the C++ steps for `slot` that `steps` names, see SLOT_CHANGE_*.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn slot_changed(main_thread: &mut MainThread<'_>, slot: NodeRef, steps: u8) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).slots.slot_changed)(slot, steps) }
}

/// Has the document of `shadow_root`, a slot of whose tree has just come to need assignment, bring the assigned nodes
/// of its slots up to date before the style engine next reads them.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn shadow_root_needs_slot_assignment(main_thread: &mut MainThread<'_>, shadow_root: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).slots.shadow_root_needs_slot_assignment)(shadow_root) }
}

/// Runs the C++ steps of handling attribute changes, see DomHooks::attribute_changed. The callback can run script.
#[inline]
pub(crate) fn attribute_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    old_value: usize,
    new_value: usize,
    steps: u8,
) {
    // SAFETY: The callback is called on the main thread with a live element, whose name and values the caller holds
    //         references to.
    unsafe { (hooks(main_thread).attribute_changed)(element, name, old_value, new_value, steps) }
}

#[inline]
pub(crate) fn synchronize_style_attribute(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).synchronize_style_attribute)(element) }
}

/// Makes `element`'s NamedNodeMap, which holds the Attr nodes of its attributes, where it has none.
#[inline]
pub(crate) fn ensure_attribute_map(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).ensure_attribute_map)(element) }
}

/// https://w3c.github.io/trusted-types/dist/spec/#validate-attribute-mutation
///
/// Gets the Trusted Types-compliant attribute value for the attribute named `name` of `element`, given `value`, see
/// DomHooks::trusted_types_compliant_attribute_value. Answers none where it threw, whose exception `exception` then
/// holds. The callback can run script.
#[inline]
pub(crate) fn trusted_types_compliant_attribute_value(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    value: &ak::Utf16String,
) -> Option<ak::Utf16String> {
    let mut verified_value = 0;
    // SAFETY: The callback is called on the main thread with a live element, whose name and value the caller holds
    //         references to.
    let ok = unsafe {
        (hooks(main_thread).trusted_types_compliant_attribute_value)(
            exception,
            element,
            name,
            value.raw_identity(),
            &mut verified_value,
        )
    };
    // SAFETY: The callback passes a reference to the verified value where it did not throw.
    ok.then(|| unsafe { ak::Utf16String::from_raw_owned(verified_value) })
}

/// Runs the C++ steps of replacing the data of a CharacterData node, see DomHooks::character_data_replaced. The
/// callback can run script.
#[inline]
pub(crate) fn character_data_replaced(main_thread: &mut MainThread<'_>, node: NodeRef, old_data: usize, steps: u8) {
    // SAFETY: The callback is called on the main thread with a live node, whose old data the caller holds.
    unsafe { (hooks(main_thread).character_data_replaced)(node, old_data, steps) }
}

/// Has the style engine that tracks the tree of `document` request a frame, as the input the DOM algorithms just staged
/// with it is the first since its last barrier, unless an arrival it awaits requests one.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn style_engine_staged_first_input(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).style_engine_staged_first_input)(document) }
}

/// Whether `element`'s local name is a valid custom element name, or its is value is not null, and the custom element
/// definition that looking one up given its custom element registry, its namespace, its local name and its is value
/// finds is non-null and disables shadow, as step 3 of attaching a shadow root asks.
/// https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn custom_element_definition_disables_shadow(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).custom_element_definition_disables_shadow)(element) }
}

/// Has C++ construct the payload of the new shadow root `shadow_root`, whose prefix Rust made, as DOM::ShadowRoot's
/// constructor does.
///
/// Allocates, runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn construct_shadow_root(main_thread: &mut MainThread<'_>, shadow_root: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live shadow root, whose payload nothing constructed.
    unsafe { (hooks(main_thread).construct_shadow_root)(shadow_root) }
}

/// Whether an attribute of `element` whose qualified name is the string whose raw word is `name` is a presentational
/// hint for it, as its C++ class says.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn is_presentational_hint(main_thread: &mut MainThread<'_>, element: NodeRef, name: usize) -> bool {
    // SAFETY: The callback is called on the main thread with a live element, and the caller holds the string.
    unsafe { (hooks(main_thread).presentational_hints.is_presentational_hint)(element, name) }
}

/// Appends the presentational hints that the C++ class of `element` maps its attributes to, to the C++ list `list`.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn apply_presentational_hints(main_thread: &mut MainThread<'_>, element: NodeRef, list: *mut c_void) {
    // SAFETY: The callback is called on the main thread with a live element, and the caller passes on the list C++
    //         gave it.
    unsafe { (hooks(main_thread).presentational_hints.apply_presentational_hints)(element, list) }
}

/// Appends `hints` to the C++ list `list`, which takes the references to their values.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn append_presentational_hints(
    main_thread: &mut MainThread<'_>,
    list: *mut c_void,
    hints: &[FfiPresentationalHint],
) {
    // SAFETY: The callback is called on the main thread, and the caller passes on the list C++ gave it.
    unsafe { (hooks(main_thread).presentational_hints.append_presentational_hints)(list, ak::Span::new(hints)) }
}

/// Which principal box `element` asks for, before its computed style has a say, as its C++ class works it out, as a
/// CSS::ElementBoxKind.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn box_kind(main_thread: &mut MainThread<'_>, element: NodeRef) -> u8 {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).box_kind)(element) }
}

// What the rendered text collection steps read from the box of a node, see [`RenderedTextBox`].
pub const RENDERED_TEXT_BOX_HAS_LAYOUT_NODE: u16 = 1 << 0;
pub const RENDERED_TEXT_BOX_HAS_STYLE: u16 = 1 << 1;
pub const RENDERED_TEXT_BOX_VISIBLE: u16 = 1 << 2;
pub const RENDERED_TEXT_BOX_CONTENT_VISIBILITY_HIDDEN: u16 = 1 << 3;
pub const RENDERED_TEXT_BOX_TEXT: u16 = 1 << 4;
pub const RENDERED_TEXT_BOX_ATOMIC_INLINE: u16 = 1 << 5;
pub const RENDERED_TEXT_BOX_TABLE_CELL: u16 = 1 << 6;
pub const RENDERED_TEXT_BOX_TABLE_ROW: u16 = 1 << 7;
pub const RENDERED_TEXT_BOX_BLOCK_LEVEL_OR_TABLE_CAPTION: u16 = 1 << 8;
pub const RENDERED_TEXT_BOX_NOT_LAST_TABLE_CELL: u16 = 1 << 9;
pub const RENDERED_TEXT_BOX_NOT_LAST_TABLE_ROW: u16 = 1 << 10;

/// What the rendered text collection steps read from the layout node of a node, which C++ fills in.
/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
#[repr(C)]
#[derive(Default)]
pub struct RenderedTextBox {
    /// The RENDERED_TEXT_BOX_* flags. HAS_STYLE says whether the layout node or one of its ancestors has style, and only
    /// then are the others set, from the layout node with style that is the node's or its parent: VISIBLE for a
    /// 'visibility' of 'visible', CONTENT_VISIBILITY_HIDDEN for a 'content-visibility' of 'hidden', and the 'display'
    /// flags. TEXT says the layout node is a text node. NOT_LAST_TABLE_CELL and NOT_LAST_TABLE_ROW say that a later
    /// 'table-cell' box of the enclosing 'table-row' box, or a later 'table-row' box of the nearest ancestor 'table'
    /// box, follows the box.
    pub flags: u16,
    /// The 'white-space-collapse' of a text node, as css_enums::white_space_collapse has it.
    pub white_space_collapse: u8,
    /// The raw word of the rendered text of a text node, owned, before the 'white-space' processing rules apply to it,
    /// or 0. C++ only computes it for a visible text node whose 'content-visibility' is not 'hidden'.
    pub text: usize,
}

/// Fills `rendered_box` in with what the rendered text collection steps read from the layout node of `node`, where
/// `read` is the C++ Layout::BegunRead that the caller holds. Runs no script.
#[inline]
pub(crate) fn rendered_text_box(
    main_thread: &mut MainThread<'_>,
    read: *const c_void,
    node: NodeRef,
) -> RenderedTextBox {
    let mut rendered_box = RenderedTextBox::default();
    // SAFETY: The callback is called on the main thread with a live node and the read that the caller holds.
    unsafe { (hooks(main_thread).element_steps.rendered_text_box)(read, node, &mut rendered_box) };
    rendered_box
}

/// No ARIA role, where [`aria_step`] answers with one.
pub const ARIA_ROLE_NONE: u8 = 0xFF;
/// No role in the internal content attribute map, where [`AriaStep::DefaultSemanticsRole`] answers.
pub const ARIA_ROLE_NOT_IN_MAP: u8 = 0xFE;

/// What working out the default ARIA role of an HTML element asks C++, see [`aria_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AriaStep {
    /// The role of the element, an ARIA::Role, or ARIA_ROLE_NONE.
    /// https://w3c.github.io/core-aam/#roleMappingComputedRole
    RoleOrDefault,
    /// Whether the accessible name of the element is the empty string, as 1 or 0.
    /// https://w3c.github.io/accname/#dfn-accessible-name
    AccessibleNameIsEmpty,
    /// Whether the element is custom, as 1 or 0.
    /// https://dom.spec.whatwg.org/#concept-element-custom
    IsCustom,
    /// The role that the "role" entry of the element's internal content attribute map gives, an ARIA::Role or
    /// ARIA_ROLE_NONE, or ARIA_ROLE_NOT_IN_MAP where the map has no such entry.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    DefaultSemanticsRole,
    /// Whether the hyperlink href of the element, an a or area element, is the empty string, as 1 or 0.
    HyperlinkHrefIsEmpty,
    /// The role that the role attribute of the element gives, an ARIA::Role, or ARIA_ROLE_NONE.
    /// https://w3c.github.io/aria/#document-handling_author-errors_roles
    RoleFromRoleAttribute,
    /// The default role of the element, an ARIA::Role, or ARIA_ROLE_NONE.
    DefaultRole,
    /// Whether the accessible name of the element, computed without looking up its role, is the empty string, as 1 or
    /// 0.
    AccessibleNameWithoutRoleIsEmpty,
    /// Whether the element is focusable, as 1 or 0.
    /// https://html.spec.whatwg.org/multipage/interaction.html#focusable
    IsFocusable,
    /// Whether the element has a global WAI-ARIA state or property, as 1 or 0.
    /// https://www.w3.org/TR/wai-aria-1.2/#global_states
    HasGlobalAriaAttribute,
}

/// Asks C++ `step` about `element`. Runs no script.
#[inline]
pub(crate) fn aria_step(main_thread: &mut MainThread<'_>, element: NodeRef, step: AriaStep) -> u8 {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.aria_step)(element, step) }
}

/// What finding the offsetParent of an element asks C++ about an element, see [`offset_parent_step`]. A step that
/// reads the layout node is false for an element without one.
/// https://drafts.csswg.org/cssom-view-1/#dom-htmlelement-offsetparent
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffsetParentStep {
    /// Whether the element has a layout node.
    HasLayoutNode,
    /// Whether the layout node of the element is fixed-positioned.
    LayoutNodeIsFixedPosition,
    /// Whether no ancestor of the layout node of the element, which it has, establishes a fixed position containing
    /// block.
    NoAncestorEstablishesAFixedPositionContainingBlock,
    /// Whether the computed value of the position property of the element, which has style, is fixed.
    StylePositionIsFixed,
    /// Whether the computed value of the position property of the element, which has style, is static.
    StylePositionIsStatic,
    /// Whether the layout node of the element establishes a fixed positioning containing block.
    EstablishesAFixedPositioningContainingBlock,
    /// Whether the layout node of the element is positioned or establishes an absolute positioning containing block.
    IsPositionedOrEstablishesAnAbsolutePositioningContainingBlock,
}

/// Asks C++ `step` about `element`, where `read` is the C++ Layout::BegunRead that the caller holds. Runs no script.
#[inline]
pub(crate) fn offset_parent_step(
    main_thread: &mut MainThread<'_>,
    read: *const c_void,
    element: NodeRef,
    step: OffsetParentStep,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live element and the read that the caller holds.
    unsafe { (hooks(main_thread).element_steps.offset_parent_step)(read, element, step) }
}

/// The read of an element's geometry that a CSSOM View algorithm makes, which says how C++ brings layout up to date for
/// it, see [`prepare_geometry_read`].
/// https://drafts.csswg.org/cssom-view/
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryRead {
    /// Brings nothing up to date, for the facts of the document alone.
    DocumentState,
    /// Brings layout up to date for the element, as scrollTop reads it.
    ScrollTop,
    /// Brings layout up to date for the element, as scrollLeft reads it.
    ScrollLeft,
    /// Brings the whole layout up to date, as scrollWidth reads it.
    ScrollWidth,
    /// Brings the whole layout up to date, as scrollHeight reads it.
    ScrollHeight,
    /// Finds the box whose committed size answers clientWidth, or brings layout up to date for it.
    ClientWidth,
    /// Finds the box whose committed size answers clientHeight, or brings layout up to date for it.
    ClientHeight,
    /// Brings layout up to date for the element, as offsetTop reads it.
    OffsetTop,
    /// Brings layout up to date for the element, as offsetLeft reads it.
    OffsetLeft,
    /// Finds the box whose committed size answers offsetWidth, or brings layout up to date for it.
    OffsetWidth,
    /// Finds the box whose committed size answers offsetHeight, or brings layout up to date for it.
    OffsetHeight,
    /// Brings layout up to date for the element, as offsetParent reads it.
    OffsetParent,
    /// Says whether the element, the body element, is potentially scrollable, which brings the whole layout up to date.
    IsPotentiallyScrollable,
    /// Finds the box whose committed rect answers getClientRects() for the element, or brings layout up to date for
    /// it, where the document has a navigable.
    ClientRects,
    /// Brings the whole layout up to date, as scroll() reads it.
    ElementScroll,
    /// Brings the whole layout up to date, as setting scrollTop reads it.
    ElementSetScrollTop,
    /// Brings the whole layout up to date, as setting scrollLeft reads it.
    ElementSetScrollLeft,
    /// Brings the whole layout up to date, as getClientRects() of a range reads it, where the document of the node, a
    /// boundary point's node, has a navigable.
    RangeClientRects,
    /// Brings the layout of the element up to date, as getBBox() of an SVG graphics element reads it.
    SVGGraphicsElementGetBBox,
    /// Brings the layout of the element up to date, as getScreenCTM() of an SVG graphics element reads it.
    SVGGraphicsElementGetScreenCTM,
    /// Brings the layout of the element up to date, as getCTM() of an SVG graphics element reads it.
    SVGGraphicsElementGetCTM,
}

/// What C++ answers for a [`GeometryRead`]: the facts of the element's document after it brought layout up to date.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GeometryReadFacts {
    /// Whether the document is the active document of its navigable.
    pub is_active: bool,
    /// Whether the document has the committed box of its viewport.
    pub is_rendered: bool,
    /// For [`GeometryRead::IsPotentiallyScrollable`], whether the element is potentially scrollable.
    pub is_potentially_scrollable: bool,
    /// The device pixels per CSS pixel of the document's page.
    pub device_pixels_per_css_pixel: f64,
    /// The viewport of the document's navigable, as raw CSS pixels: where it is scrolled to and its size, or zero
    /// without a navigable.
    pub viewport_x: i32,
    pub viewport_y: i32,
    pub viewport_width: i32,
    pub viewport_height: i32,
    /// The index of the slot of the box whose committed size or rect answers the read, or the invalid index where
    /// layout was brought up to date instead.
    pub committed_box: u32,
    /// For [`GeometryRead::ClientRects`], the scroll offset of the viewport, as raw CSS pixels, that the committed rect
    /// of the box is to be moved back by.
    pub committed_rect_scroll_offset_x: i32,
    pub committed_rect_scroll_offset_y: i32,
    /// Whether the document has a navigable.
    pub has_navigable: bool,
    /// Whether the document has the box of its layout root.
    pub has_layout_root: bool,
}

/// Has C++ bring layout up to date for `read` of the geometry of `element`, and answers the facts of its document.
///
/// Can allocate and run layout. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn prepare_geometry_read(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    read: GeometryRead,
) -> GeometryReadFacts {
    let mut facts = GeometryReadFacts::default();
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).element_steps.prepare_geometry_read)(element, read, &mut facts) };
    facts
}

/// What scrolling an element asks C++ to do or answer, see [`scroll_step`].
/// https://drafts.csswg.org/cssom-view/#element-scrolling-members
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollStep {
    /// Resolves the promise.
    ResolvePromise,
    /// Invokes scroll() on the window of the element's document with x and y as arguments, and resolves the promise,
    /// if any, with the promise that returns.
    ScrollWindow,
    /// Performs a scroll of the element to the position, with the behavior, where its document has a navigable, and
    /// resolves the promise, if any, with the promise that returns, or else resolves it.
    ScrollElement,
    /// Whether the element's own scroll offset is zero and, once style is up to date, its computed scroll snap
    /// strictness is none.
    IsUnscrolledAndDoesNotSnap,
}

/// The arguments of a [`ScrollStep`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollStepArguments {
    /// For [`ScrollStep::ScrollWindow`], the arguments of scroll().
    pub x: f64,
    pub y: f64,
    /// For [`ScrollStep::ScrollElement`], the position to scroll to, as raw CSS pixels.
    pub position_x: i32,
    pub position_y: i32,
    /// For [`ScrollStep::ScrollElement`], the Bindings::ScrollBehavior of the scroll.
    pub behavior: u8,
    /// The displacement of a scrollBy() call that the scroll is, as raw CSS pixels, where it is one.
    pub has_relative_displacement: bool,
    pub relative_displacement_x: i32,
    pub relative_displacement_y: i32,
}

/// Has C++ do `step` of scrolling `element`, with `promise`, a WebIDL::Promise, or null. Can allocate and run layout.
/// Can run script where `promise` is not null: resolving it with the promise of the scroll reads the `then` of that
/// promise. The events of a scroll fire later.
#[inline]
pub(crate) fn scroll_step(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    step: ScrollStep,
    arguments: &ScrollStepArguments,
    promise: *mut c_void,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live element and a live promise or null.
    unsafe { (hooks(main_thread).element_steps.scroll_step)(element, step, arguments, promise) }
}

/// What the HTML fragment serialization algorithm asks C++ about a node, see [`html_serialization_step`].
/// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlSerializationStep {
    /// Whether the element has an is value, which C++ then lends as the raw word of a Utf16FlyString.
    /// https://dom.spec.whatwg.org/#concept-element-is-value
    IsValue,
    /// Whether scripting is disabled for the node.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-n-noscript
    ScriptingIsDisabled,
    /// Whether the serialization of the shadow root gets a shadowrootcustomelementregistry attribute, which the
    /// shouldAppendRegistryAttribute steps decide from the custom element registries of the shadow root and of its
    /// node document.
    ShouldAppendRegistryAttribute,
}

/// Asks C++ `step` about `node`. Runs no script.
#[inline]
pub(crate) fn html_serialization_step(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    step: HtmlSerializationStep,
) -> bool {
    let mut unused = 0;
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.html_serialization_step)(node, step, &mut unused) }
}

/// The is value of `element`, or none.
/// https://dom.spec.whatwg.org/#concept-element-is-value
#[inline]
pub(crate) fn html_serialization_is_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> Option<ak::Utf16FlyString> {
    let mut raw = 0;
    // SAFETY: The callback is called on the main thread with a live element.
    let has_is_value = unsafe {
        (hooks(main_thread).element_steps.html_serialization_step)(element, HtmlSerializationStep::IsValue, &mut raw)
    };
    // SAFETY: C++ lends the raw word of the element's is value, which stays alive for the call.
    has_is_value.then(|| unsafe { ak::Utf16FlyString::from_raw_borrowed(raw) })
}

/// What the accessible name and description computation asks C++ about a node, see [`accessible_name_step`]. A step
/// that gives a string answers whether there is one.
/// https://w3c.github.io/accname/#computation-steps
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessibleNameStep {
    /// The aria-label of the element, or its default ARIA state and property semantics for it.
    AriaLabel,
    /// The aria-description of the element, or its default ARIA state and property semantics for it.
    AriaDescription,
    /// The aria-selected of the element, or its default ARIA state and property semantics for it.
    AriaSelected,
    /// The aria-valuenow of the element, or its default ARIA state and property semantics for it.
    AriaValueNow,
    /// The aria-valuetext of the element, or its default ARIA state and property semantics for it.
    AriaValueText,
    /// The value of the element, an input element.
    /// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
    InputValue,
    /// The form value of the element, a select element.
    SelectFormValue,
    /// The CSS generated content of the ::before pseudo-element of the element, where it has a box.
    GeneratedContentBefore,
    /// The CSS generated content of the ::after pseudo-element of the element, where it has a box.
    GeneratedContentAfter,
    /// Whether the text alternative of the node, a child of the element whose content is the text alternative, takes
    /// a space before it, which it does unless its box is an inline-level box of flow layout. Updates the layout.
    ChildTakesSpace,
    /// The text alternative of the node, a Text node, where it has one: its rendered text, or otherwise its data.
    TextAlternative,
}

/// Asks C++ `step` about `node`, with the context of the computation that C++ began. Runs no script.
#[inline]
pub(crate) fn accessible_name_step(
    main_thread: &mut MainThread<'_>,
    context: *const c_void,
    node: NodeRef,
    step: AccessibleNameStep,
) -> Option<ak::Utf16String> {
    let mut raw = 0;
    // SAFETY: The callback is called on the main thread with a live node and the context that the caller holds.
    let has_string = unsafe { (hooks(main_thread).element_steps.accessible_name_step)(context, node, step, &mut raw) };
    // SAFETY: C++ hands over a reference to the string.
    has_string.then(|| unsafe { ak::Utf16String::from_raw_owned(raw) })
}

/// Asks C++ whether `step` holds for `node`, with the context of the computation that C++ began. Runs no script.
#[inline]
pub(crate) fn accessible_name_condition(
    main_thread: &mut MainThread<'_>,
    context: *const c_void,
    node: NodeRef,
    step: AccessibleNameStep,
) -> bool {
    let mut unused = 0;
    // SAFETY: The callback is called on the main thread with a live node and the context that the caller holds.
    unsafe { (hooks(main_thread).element_steps.accessible_name_step)(context, node, step, &mut unused) }
}

/// Elements that the accessible name and description computation reads, see [`accessible_name_elements`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessibleNameElements {
    /// The attr-associated elements of the aria-labelledby attribute of the element where it has the attribute, and
    /// otherwise those of its default ARIA state and property semantics, if any. None at all and none that exists are
    /// alike to the computation.
    LabelledBy,
    /// As for LabelledBy, of aria-describedby.
    DescribedBy,
    /// The labels of the element, an HTML element, if it is labelable.
    /// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
    Labels,
}

unsafe extern "C" fn append_to_rooted_nodes(list: *mut c_void, node: RawNodeRef) {
    // SAFETY: The list is the one that accessible_name_elements() lends.
    let list = unsafe { &mut *list.cast::<RootedNodes<'_>>() };
    list.push(node);
}

/// Appends the `elements` of `element` to `list`. Runs no script.
#[inline]
pub(crate) fn accessible_name_elements(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    elements: AccessibleNameElements,
    list: &mut RootedNodes<'_>,
) {
    // SAFETY: The callback is called on the main thread with a live element, and appends live nodes to the list.
    unsafe {
        (hooks(main_thread).element_steps.accessible_name_elements)(
            element,
            elements,
            core::ptr::from_mut(list).cast(),
            append_to_rooted_nodes,
        );
    }
}

/// The dir attribute states of an element, which C++ keeps, see [`DirectionalityStep::DirAttributeState`].
/// https://html.spec.whatwg.org/multipage/dom.html#the-dir-attribute
pub const DIR_STATE_UNDEFINED: u8 = 0;
pub const DIR_STATE_LTR: u8 = 1;
pub const DIR_STATE_RTL: u8 = 2;
pub const DIR_STATE_AUTO: u8 = 3;

/// A directionality, numbered as C++'s DOM::Element::Directionality numbers them, or null.
/// https://html.spec.whatwg.org/multipage/dom.html#the-directionality
pub const DIRECTIONALITY_LTR: u8 = 0;
pub const DIRECTIONALITY_RTL: u8 = 1;
pub const DIRECTIONALITY_NULL: u8 = 2;

/// What finding the directionality of an element asks C++, see [`directionality_step`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectionalityStep {
    /// The state of the dir attribute of the element, a DIR_STATE_*.
    DirAttributeState,
    /// The auto directionality of the element, an auto-directionality form-associated element, which its value gives,
    /// a DIRECTIONALITY_*.
    /// https://html.spec.whatwg.org/multipage/dom.html#auto-directionality
    ValueDirectionality,
    /// The text node directionality of the node, a Text node, a DIRECTIONALITY_*.
    /// https://html.spec.whatwg.org/multipage/dom.html#text-node-directionality
    TextNodeDirectionality,
}

/// Asks C++ `step` about `node`. Runs no script.
#[inline]
pub(crate) fn directionality_step(main_thread: &mut MainThread<'_>, node: NodeRef, step: DirectionalityStep) -> u8 {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).element_steps.directionality_step)(node, step) }
}

/// Fires an input event with the inputType of `action` at `editing_host`, or a cancelable beforeinput event where
/// `before_input` is set, and answers whether the event was not canceled.
///
/// Runs script.
#[inline]
pub(crate) fn dispatch_history_input_event(
    main_thread: &mut MainThread<'_>,
    editing_host: NodeRef,
    action: HistoryAction,
    before_input: bool,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).editing.dispatch_history_input_event)(editing_host, action, before_input) }
}

/// Whether a script that calls execCommand() on `document` now edits for the user: it runs while the user presses a
/// key or pastes, or the window of `document` has transient activation, as from the click handler of a toolbar button.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn script_edits_for_the_user(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).editing.script_edits_for_the_user)(document) }
}

/// Notes that the user changed the content of an editing host in `document`, which they would lose if the document
/// were unloaded without asking them, unless a script edits on its own.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn did_make_user_edit(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).editing.did_make_user_edit)(document) }
}

/// Performs the copy action, or the cut action where `cut` holds, of the event handler of the navigable of `document`,
/// as a script triggers it, and answers what the action returns, or false where `document` is not the active document
/// of a navigable. While the action runs, `document` is inside a script edit on its own unless the script edits for
/// the user, as [`script_edits_for_the_user`] decides first.
///
/// Can run script, and change the tree.
#[inline]
pub(crate) fn perform_clipboard_action(main_thread: &mut MainThread<'_>, document: NodeRef, cut: bool) -> bool {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).editing.perform_clipboard_action)(document, cut) }
}

/// The text content of the fragment that parsing `html` as a fragment with a div element of `document` as the context
/// element makes, or the empty string where parsing fails.
///
/// Allocates. Runs no script, and leaves the tree of `document` as it is.
#[inline]
pub(crate) fn text_content_of_html_fragment(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    html: &ak::Utf16String,
) -> ak::Utf16String {
    // SAFETY: The callback is called on the main thread with a live document, reads the string during the call, and
    //         hands back a reference of its own to the text.
    unsafe {
        ak::Utf16String::from_raw_owned((hooks(main_thread).editing.text_content_of_html_fragment)(
            document,
            html.raw_identity(),
        ))
    }
}

/// Finishes a user edit of the text control `control`, which changed the data of its text node where `data_changed`
/// says so: has the page note the user edit where the data changed, restyles the control, whose validity may have
/// changed, fires an input event at it whose inputType attribute is `input_type`, and whose data attribute is `data`,
/// if not null, has the spellchecker and the writing suggestions look at the edit, and reveals the cursor.
///
/// Runs script, as it fires the input event.
#[inline]
pub(crate) fn text_control_did_user_edit(
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    input_type: &ak::Utf16FlyString,
    data: Option<&ak::Utf16String>,
    data_changed: bool,
) {
    // SAFETY: The callback is called on the main thread with a live element, and reads the strings during the call.
    unsafe {
        (hooks(main_thread).editing.text_control_did_user_edit)(
            control,
            input_type.raw_identity(),
            data.map_or(0, ak::Utf16String::raw_identity),
            data_changed,
        );
    }
}

/// The input event that [`finish_editing_command`] fires: its inputType attribute, and its data attribute, if not null.
pub(crate) struct CommandInputEvent<'a> {
    pub input_type: &'a ak::Utf16FlyString,
    pub data: Option<&'a ak::Utf16String>,
}

/// Finishes an editing command that ran in `document`: Queues the global tasks `tasks` (see EDITING_TASK_*) that the
/// spellchecker and the writing suggestions of the document want for the user's edit, fires `input_event`, if any, at
/// `editing_host`, and then scrolls the focus of the selection of `document` into view.
///
/// The input event is a trusted event named "input" that bubbles, using InputEvent, whose isComposing attribute says
/// whether an input method is composing in the document. It fires while replacing the data of a node in the document
/// with the same data keeps the offsets of its selection.
///
/// Runs script where it fires the input event.
#[inline]
pub(crate) fn finish_editing_command(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    editing_host: Option<NodeRef>,
    tasks: u8,
    input_event: Option<CommandInputEvent<'_>>,
) {
    let (input_type, data) = input_event.map_or((0, 0), |event| {
        (
            event.input_type.raw_identity(),
            event.data.map_or(0, ak::Utf16String::raw_identity),
        )
    });
    // SAFETY: The callback is called on the main thread with live nodes, and reads the strings during the call.
    unsafe {
        (hooks(main_thread).editing.finish_editing_command)(document, editing_host.into(), tasks, input_type, data);
    }
}

/// Asks the user interface of the page of `document` to check the spelling of `text`, and to hand the misspellings it
/// finds to rust_editing_did_check_spelling() with `request_id`, unless the document is gone by then.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn request_spell_check(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    request_id: u64,
    text: &ak::Utf16String,
) {
    // SAFETY: The callback is called on the main thread with a live document, and copies the string during the call.
    unsafe { (hooks(main_thread).editing.request_spell_check)(document, request_id, text.raw_identity()) }
}

/// Whether the user told the spellchecker of the page of `document` to ignore or learn `word`.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn is_accepted_spelling_word(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    word: &ak::Utf16String,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live document, and reads the string during the call.
    unsafe { (hooks(main_thread).editing.is_accepted_spelling_word)(document, word.raw_identity()) }
}

/// Tells `document` that the spelling markers of its text changed, so that it updates the style of its ::spelling-error
/// highlights and repaints them.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn spelling_markers_changed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).editing.spelling_markers_changed)(document) }
}

/// Asks the user interface of the page of `document` to predict how `text` continues at `caret_offset`, and to hand the
/// answer to rust_editing_did_receive_writing_suggestion() with `request_id`, unless the document is gone by then.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn request_writing_suggestion(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    request_id: u64,
    text: &ak::Utf16String,
    caret_offset: u32,
) {
    // SAFETY: The callback is called on the main thread with a live document, and copies the string during the call.
    unsafe {
        (hooks(main_thread).editing.request_writing_suggestion)(
            document,
            request_id,
            text.raw_identity(),
            caret_offset,
        );
    }
}

/// Tells `document` that the writing suggestion that shows left `old_text`, if any, and shows `remainder` at `offset` in
/// `new_text`, if any: Layout of both nodes' parents is updated, and the suggestion is published to the render state.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn writing_suggestion_changed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    old_text: Option<NodeRef>,
    new_text: Option<NodeRef>,
    offset: usize,
    remainder: &ak::Utf16String,
) {
    // SAFETY: The callback is called on the main thread with live nodes, and reads the string during the call.
    unsafe {
        (hooks(main_thread).editing.writing_suggestion_changed)(
            document,
            old_text.into(),
            new_text.into(),
            offset,
            remainder.raw_identity(),
        );
    }
}

/// Whether layout draws a writing suggestion in `text`. Text without a box, or that a ::first-letter may split, gets
/// none, so a suggestion there would be one the user can't see.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn can_draw_writing_suggestion_at(main_thread: &mut MainThread<'_>, text: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).editing.can_draw_writing_suggestion_at)(text) }
}

/// Tells the user interface of the page of `document` whether undo and redo are available.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn editing_history_state_changed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    can_undo: bool,
    can_redo: bool,
) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).editing.editing_history_state_changed)(document, can_undo, can_redo) }
}

/// How [`create_element_named`] creates an element.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementCreation {
    /// As createElement() on the document does.
    /// https://dom.spec.whatwg.org/#dom-document-createelement
    CreateElementMethod,
    /// As creating an element given the document, the local name and the HTML namespace does.
    /// https://dom.spec.whatwg.org/#concept-create-element
    HtmlNamespace,
}

/// The result of creating an element named `local_name` in `document`, as `creation` says. The editing algorithms
/// only create elements whose names are those of HTML elements, which no custom element definition has.
///
/// Allocates from the heap. Runs no script, throws nothing, and leaves the tree as it is.
#[inline]
pub(crate) fn create_element_named(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    local_name: &ak::Utf16FlyString,
    creation: ElementCreation,
) -> NodeRef {
    // SAFETY: The callback is called on the main thread with a live document, and reads the name during the call.
    unsafe { (hooks(main_thread).editing.create_element_named)(document, local_name.raw_identity(), creation) }
}

/// Sets the property numbered `property` of the inline style of `element` to `value`, as setProperty() does, or
/// removes it, as removeProperty() does, where `value` is none and `element` has an inline style.
///
/// Allocates. Runs no script.
#[inline]
pub(crate) fn set_inline_style_property(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    property: u16,
    value: Option<&ak::Utf16String>,
) {
    let value = value.map_or(0, ak::Utf16String::raw_identity);
    // SAFETY: The callback is called on the main thread with a live element, and reads the value during the call.
    unsafe { (hooks(main_thread).editing.set_inline_style_property)(element, property, value) }
}

/// Set by the parse_a_css_color hook where the value is currentColor.
pub const CSS_COLOR_IS_CURRENT_COLOR: u8 = 1 << 0;
/// Set by the parse_a_css_color hook where the color the value resolves to depends on where it applies: on the
/// element's currentcolor or its color scheme.
pub const CSS_COLOR_DEPENDS_ON_CONTEXT: u8 = 1 << 1;

/// What parse_a_css_color() answers about a value.
#[derive(Clone, Copy)]
pub(crate) struct ParsedCssColor {
    /// The sRGB color the value resolves to, packed as 0xAARRGGBB, or none where it is not a valid CSS color.
    pub rgba: Option<u32>,
    /// Whether the value is currentColor.
    pub is_current_color: bool,
    /// Whether the color the value resolves to depends on context: a system color, currentColor, light-dark(), or a
    /// color-mix() over one.
    pub depends_on_context: bool,
}

/// https://drafts.csswg.org/css-color/#parse-a-css-color-value
///
/// Parses `value` with the CSS parser and resolves it to an sRGB color at `context`, if given: a system color or
/// currentColor resolves to its value there.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn parse_a_css_color(
    main_thread: &mut MainThread<'_>,
    value: &ak::Utf16String,
    context: Option<NodeRef>,
) -> ParsedCssColor {
    let mut rgba = 0;
    let mut flags = 0;
    // SAFETY: The callback is called on the main thread with a live context node, if any, and reads the value during
    //         the call.
    let is_color = unsafe {
        (hooks(main_thread).editing.parse_a_css_color)(value.raw_identity(), context.into(), &mut rgba, &mut flags)
    };
    ParsedCssColor {
        rgba: is_color.then_some(rgba),
        is_current_color: flags & CSS_COLOR_IS_CURRENT_COLOR != 0,
        depends_on_context: flags & CSS_COLOR_DEPENDS_ON_CONTEXT != 0,
    }
}

/// Whether a style rule in one of the author style sheets of the document of `element` sets its white-space style.
/// This looks at the rules that match `element`, and not at the cascade, so it also finds rules that are overridden.
///
/// Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn author_style_sheet_sets_white_space(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).editing.author_style_sheet_sets_white_space)(element) }
}

/// The result of calling createContextualFragment(`html`) on `range`, which C++ parses the HTML for, or none where it
/// throws. The parsing is staging content, which the editing history does not record.
///
/// Allocates, and can run script, as custom element reactions run once the fragment is made.
#[inline]
pub(crate) fn create_contextual_fragment(
    main_thread: &mut MainThread<'_>,
    range: NonNull<RangeCell>,
    html: &ak::Utf16String,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live range, and reads the string during the call.
    unsafe { (hooks(main_thread).editing.create_contextual_fragment)(range, html.raw_identity()) }.into()
}

/// Which declarations of the inline style of an element repeat what the element computes without them, as
/// [`inline_style_without_redundant_declarations`] answers.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyleRedundancyKind {
    /// None of them, or the element has no inline style or computed style to compare.
    NoneRedundant,
    /// Some of them: the serialization of the rest is the out-param.
    SomeRedundant,
    /// All of them.
    AllRedundant,
}

/// What is left of the inline style of an element once the declarations that repeat what the element computes without
/// them are removed.
pub(crate) enum InlineStyleRedundancy {
    /// The style to set, where it changes.
    Retained(Option<ak::Utf16String>),
    /// Nothing: every declaration is redundant.
    AllRedundant,
}

/// Compares what `element` computes with and without its inline style, as the selection replacement does to remove
/// the declarations of pasted content that merely repeat its cascade context.
///
/// Brings the style and the layout of `element` up to date. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn inline_style_without_redundant_declarations(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> InlineStyleRedundancy {
    let mut serialized_style = 0;
    // SAFETY: The callback is called on the main thread with a live element, and passes the reference of the string it
    //         writes to the caller.
    match unsafe {
        (hooks(main_thread).editing.inline_style_without_redundant_declarations)(element, &mut serialized_style)
    } {
        InlineStyleRedundancyKind::NoneRedundant => InlineStyleRedundancy::Retained(None),
        // SAFETY: The callback wrote a string whose reference passes to the caller.
        InlineStyleRedundancyKind::SomeRedundant => {
            InlineStyleRedundancy::Retained(Some(unsafe { ak::Utf16String::from_raw_owned(serialized_style) }))
        }
        InlineStyleRedundancyKind::AllRedundant => InlineStyleRedundancy::AllRedundant,
    }
}

/// The color with which the color attribute of the font element `font` is materialized as inline style when editing
/// moves its run, if it has one that does.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn materialized_legacy_font_color(
    main_thread: &mut MainThread<'_>,
    font: NodeRef,
) -> Option<ak::Utf16String> {
    let mut color = 0;
    // SAFETY: The callback is called on the main thread with a live element, and passes the reference of the string it
    //         writes to the caller.
    let materializes = unsafe { (hooks(main_thread).editing.materialized_legacy_font_color)(font, &mut color) };
    // SAFETY: The callback wrote a string whose reference passes to the caller.
    materializes.then(|| unsafe { ak::Utf16String::from_raw_owned(color) })
}

/// The units into which a text node's cached segmenter splits its data.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextSegmenterGranularity {
    Grapheme,
    Word,
}

/// The Unicode::Segmenter of `granularity` that the CharacterData node `text` keeps of its data, which it makes the
/// first time it is asked for, see DOM::CharacterData::grapheme_segmenter(). The node segments its new data with it
/// whenever its data changes, and keeps it until it dies.
///
/// Allocates. Runs no script, and leaves the tree as it is.
#[inline]
pub(crate) fn cached_text_segmenter(
    main_thread: &mut MainThread<'_>,
    text: NodeRef,
    granularity: TextSegmenterGranularity,
) -> NonNull<c_void> {
    // SAFETY: The callback is called on the main thread with a live CharacterData node.
    unsafe { (hooks(main_thread).element_steps.cached_text_segmenter)(text, granularity) }
}

/// Fills `state` with what the event handler `handler` sees now. Runs no script.
pub(crate) fn key_input_state(main_thread: &mut MainThread<'_>, handler: EventHandlerRef, state: &mut KeyInputState) {
    // SAFETY: The callback is called on the main thread with a live event handler.
    unsafe { (hooks(main_thread).key_input.state)(handler, state) }
}

/// Fires the key event at `target`, and the keypress event that follows it where the event asks for one, and fills
/// `state` with what the event handler `state_handler` sees after each of them. Runs script.
pub(crate) fn fire_key_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    event: &KeyEventDescription,
    state_handler: EventHandlerRef,
    state: &mut KeyInputState,
) -> KeyEventOutcome {
    // SAFETY: The callback is called on the main thread with a live node and event handler.
    unsafe { (hooks(main_thread).key_input.fire_key_event)(target, event, state_handler, state) }
}

/// Fires a textInput event with the data at `target`, and fills `state` with what the event handler `state_handler`
/// sees after it. Answers whether the event was not canceled. Runs script.
pub(crate) fn fire_text_input_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    data: InputData,
    state_handler: EventHandlerRef,
    state: &mut KeyInputState,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live node and event handler, and the caller keeps the
    //         string of the data alive.
    unsafe { (hooks(main_thread).key_input.fire_text_input_event)(target, &data, state_handler, state) }
}

/// Fires the beforeinput event at `target`, and fills `state` with what the event handler `state_handler` sees after
/// it. Answers whether the event was not canceled. Runs script.
pub(crate) fn fire_beforeinput_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    event: &BeforeInputEventDescription,
    state_handler: EventHandlerRef,
    state: &mut KeyInputState,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes and event handler, and the caller keeps the
    //         string of the data alive.
    unsafe { (hooks(main_thread).key_input.fire_beforeinput_event)(target, event, state_handler, state) }
}

/// Fires the beforeinput event of the sequence at `target`, then its textInput event and edit as the sequence says,
/// and fills `state` with what the event handler `state_handler` sees after each event. Runs script.
pub(crate) fn fire_input_event_sequence(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    sequence: &mut InputEventSequence,
    state_handler: EventHandlerRef,
    state: &mut KeyInputState,
) -> InputEventSequenceOutcome {
    // SAFETY: The callback is called on the main thread with live nodes and event handler, and the caller keeps the
    //         strings of the data alive.
    unsafe { (hooks(main_thread).key_input.fire_input_event_sequence)(target, sequence, state_handler, state) }
}

/// Makes the edit with the InputEventsTarget of the kind whose node is `target`, and answers as the edit says. Runs
/// script.
#[allow(clippy::too_many_arguments, reason = "the arguments of an edit")]
pub(crate) fn input_events_target_edit(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    kind: InputEventsTargetKind,
    edit: InputEventsTargetEdit,
    input_type: InputType,
    data: InputData,
    typed_code_point: u32,
    range: &mut TargetRange,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live node, and the caller keeps the string of the data
    //         alive.
    unsafe {
        (hooks(main_thread).key_input.input_events_target_edit)(
            target,
            kind,
            edit,
            input_type,
            &data,
            typed_code_point,
            range,
        )
    }
}

/// Moves the selection of the InputEventsTarget of the kind whose node is `target`, collapsing it or extending it.
/// Allocates, and can run script.
pub(crate) fn input_events_target_move(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    kind: InputEventsTargetKind,
    movement: InputEventsTargetMovement,
    collapse: bool,
) {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).key_input.input_events_target_move)(target, kind, movement, collapse) }
}

/// Takes the step of the event handler `handler`, which answers as the step says. Can run script.
pub(crate) fn event_handler_step(
    main_thread: &mut MainThread<'_>,
    handler: EventHandlerRef,
    step: EventHandlerStep,
    document: Option<NodeRef>,
    modifiers: u32,
) -> EventResult {
    // SAFETY: The callback is called on the main thread with a live event handler and document.
    unsafe { (hooks(main_thread).key_input.event_handler_step)(handler, step, document.into(), modifiers) }
}

/// Answers whether `container`, a navigable container, has a content navigable, and gives the event handler of that
/// navigable where it is in this process, leaving it null otherwise. Runs no script.
pub(crate) fn content_navigable_event_handler(
    main_thread: &mut MainThread<'_>,
    container: NodeRef,
    handler: &mut EventHandlerRef,
) -> bool {
    // SAFETY: The callback is called on the main thread with a live node.
    unsafe { (hooks(main_thread).key_input.content_navigable_event_handler)(container, handler) }
}

/// The event handler of the focused navigable of the page of `handler`, if this process hosts it, or else null. Runs no
/// script.
pub(crate) fn hosted_focused_navigable_event_handler(
    main_thread: &mut MainThread<'_>,
    handler: EventHandlerRef,
) -> EventHandlerRef {
    // SAFETY: The callback is called on the main thread with a live event handler.
    unsafe { (hooks(main_thread).key_input.hosted_focused_navigable_event_handler)(handler) }
}

/// Takes the step with the keyboard activation target of the event handler `handler`, which it holds weakly. Runs no
/// script.
pub(crate) fn keyboard_activation_target(
    main_thread: &mut MainThread<'_>,
    handler: EventHandlerRef,
    step: KeyboardActivationStep,
    element: Option<NodeRef>,
) -> Option<NodeRef> {
    // SAFETY: The callback is called on the main thread with a live event handler and element.
    unsafe { (hooks(main_thread).key_input.keyboard_activation_target)(handler, step, element.into()) }.into()
}

/// Fires a synthetic pointer event named click at `element`, without the not trusted flag, with the modifiers of the
/// key that activates it. Runs script.
/// https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-synthetic-pointer-event
pub(crate) fn fire_a_trusted_synthetic_click_event(main_thread: &mut MainThread<'_>, element: NodeRef, modifiers: u32) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).key_input.fire_a_trusted_synthetic_click_event)(element, modifiers) }
}

/// Shows the picker of `input`, if applicable. Can run script.
/// https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
pub(crate) fn show_the_picker_if_applicable(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // SAFETY: The callback is called on the main thread with a live element.
    unsafe { (hooks(main_thread).key_input.show_the_picker_if_applicable)(input) }
}

/// Scrolls `document`, the active document of the navigable of the event handler `handler`, as the key does, which
/// keeps the gesture of each box it scrolls in progress until it is released.
pub(crate) fn scroll_for_key(
    main_thread: &mut MainThread<'_>,
    handler: EventHandlerRef,
    document: NodeRef,
    key: u32,
    scroll: KeyScroll,
) {
    // SAFETY: The callback is called on the main thread with a live event handler and document.
    unsafe { (hooks(main_thread).key_input.scroll_for_key)(handler, document, key, scroll) }
}

/// Whether script may write to the clipboard of `document`, which it may do while its window has transient activation.
pub(crate) fn script_may_access_clipboard(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // SAFETY: The callback is called on the main thread with a live document.
    unsafe { (hooks(main_thread).key_input.script_may_access_clipboard)(document) }
}

/// Fires the clipboard event of the action at `target`, with a data store of its own, and fills `state` with what the
/// event handler `state_handler` sees after it. Where the event is canceled, the script may access the clipboard, and
/// `document` is still fully active, writes the content of the data store to the clipboard. Answers whether the event
/// was not canceled. Runs script.
/// https://w3c.github.io/clipboard-apis/#fire-a-clipboard-event
pub(crate) fn fire_clipboard_event(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    document: NodeRef,
    action: ClipboardAction,
    may_access_clipboard: bool,
    state_handler: EventHandlerRef,
    state: &mut KeyInputState,
) -> bool {
    // SAFETY: The callback is called on the main thread with live nodes and event handler.
    unsafe {
        (hooks(main_thread).key_input.fire_clipboard_event)(
            target,
            document,
            action,
            may_access_clipboard,
            state_handler,
            state,
        )
    }
}

/// Finds whether anything is selected in the navigable of the event handler `handler`, and copies it to the clipboard
/// of `document` unless `leave_selected_contents` asks to leave it.
pub(crate) fn copy_selected_contents(
    main_thread: &mut MainThread<'_>,
    handler: EventHandlerRef,
    document: NodeRef,
    leave_selected_contents: bool,
) -> SelectedContentsCopy {
    // SAFETY: The callback is called on the main thread with a live event handler and document.
    unsafe { (hooks(main_thread).key_input.copy_selected_contents)(handler, document, leave_selected_contents) }
}
