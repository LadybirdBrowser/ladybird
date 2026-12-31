/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Elements as Rust reaches them: nodes whose cells embed an element core, which Rust reads in place.

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::AtomicU64;
use core::sync::atomic::Ordering;
use std::sync::Arc;

use hashbrown::HashMap;

use super::anchor_name_map;
use super::attributes::fly_string_of;
use super::attributes::set_an_attribute_value;
use super::bindings::main_thread_and_node;
use super::cssom_view;
use super::cssom_view::element_scroll_offset;
use super::cssom_view::publish_element_scroll_offset;
use super::document;
use super::document::add_render_blocking_element;
use super::document::allows_adding_render_blocking_elements;
use super::document::remove_render_blocking_element;
use super::element_core::Attribute;
use super::element_core::ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION;
use super::element_core::ELEMENT_EXTRA_HAS_CLASS_LIST;
use super::element_core::ELEMENT_IS_CUSTOM;
use super::element_core::ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK;
use super::element_core::ELEMENT_STYLE_IS_INTERSECTION_OBSERVER_ROOT;
use super::element_core::ElementCore;
use super::element_core::ElementRareCore;
use super::element_style::{
    clear_styles, host_with_layout_arena, invalidate_style_after_children_changed,
    play_or_cancel_animations_after_display_property_change, record_partial_relayout_escape,
};
use super::fullscreen;
use super::hooks;
use super::hooks::IsSubtreeRoot;
use super::inline_style::set_inline_style_from_attribute;
use super::language::parent_or_shadow_host_element;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::LayoutUpdateReason;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::layout_invalidation::set_needs_layout_update;
use super::node::Node;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE;
use super::node_core::DOCUMENT_HIGHLIGHT_HAS_CUSTOM_HIGHLIGHTS;
use super::node_core::DOCUMENT_STYLE_HAS_SPELLING_MARKERS;
use super::node_object_hooks;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::CUSTOM_ELEMENT_STATE_FAILED;
use super::prefix::CUSTOM_ELEMENT_STATE_PRECUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNDEFINED;
use super::prefix::ElementPrefix;
use super::prefix::prefix_of;
use super::pseudo_element;
use super::pseudo_element::synthetic_pseudo_elements;
use super::qualified_name::QualifiedNameImpl;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::steps::web_dom_element_run_pointer_lock_removing_steps;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::StringField;
use super::trace::InterfaceObjectRef;
use crate::bindings_hooks::bindings_hooks;
use crate::bindings_hooks::security_hooks;
use crate::css::declaration_block::DeclarationBlock;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::selector::PseudoElementType;
use crate::css::state_invalidation::invalidate_after_custom_element_state_change;
use crate::css::state_invalidation::invalidate_style_after_attribute_change;
use crate::css::style::arrivals::ElementInputChange;
use crate::css::style::arrivals::note_unpublished_inline_style_that_may_follow_scrolling;
use crate::css::style::arrivals::record_element_input_changed;
use crate::css::style::arrivals::record_waiting_element_classes_changed;
use crate::css::style::arrivals::record_waiting_element_id_changed;
use crate::css::style::boundary::StyleChange;
use crate::css::style::bridge::style_engine_record_identity;
use crate::css::style::document_style::mark_style_attribute_dirty;
use crate::css::style::dom_inputs::record_element_attribute_changed;
use crate::css::style::engine_calls::park_element_random_base_values;
use crate::css::style::engine_calls::unpark_element_random_base_values;
use crate::css::style::index::StyleAtomID;
use crate::css::style::non_author_sheets::require_namespace_sheet;
use crate::css::style::pipeline::Record;
use crate::css::style::random_bases::ParkedBaseValues;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::scope_sheets::note_counter_style_scope_to_settle;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::style_computer::record_published_style_to_recompute;
use crate::css::style::tree::StyleNodeID;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::InlineType;
use crate::editing::document_editing::WeakNode;
use crate::editing::spelling;
use crate::html::form_owner::reposition_associated_elements_after_move;
use crate::html::hover_link;
use crate::html::html_element;
use crate::html::html_element::input_method_context_changed;
use crate::html::hyperlink::creates_a_hyperlink;
use crate::html::microsyntaxes::{table_cell_column_span, table_cell_row_span};
use crate::html::option::update_selection_label;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::reflected_token_lists::TokenListAttribute;
use crate::html::table;
use crate::layout::layout_changes;
use crate::painting::paint_changes;
use crate::painting::paint_changes::PaintChange;
use crate::render_state::ArenaChange;
use crate::stage::MainThread;
use crate::stage::OnMainThread;

unsafe extern "C" {
    /// Whether the CSP list of the relevant settings object of the document of `element` has a policy.
    fn web_dom_element_is_subject_to_content_security_policies(element: RawNodeRef) -> bool;

    fn web_dom_element_invalidate_content_blocker_style_if_needed(element: RawNodeRef);
    fn web_dom_document_queue_content_blocker_removals(document: RawNodeRef);
}

/// An element of the DOM, borrowed on the main thread for `'a`, during which the DOM does not change. Made from a node
/// handle that is an element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Element<'a> {
    node: Node<'a>,
}

impl<'a> Node<'a> {
    /// The node as an element, if it is one.
    #[inline(always)]
    pub fn as_element(self) -> Option<Element<'a>> {
        self.is_element().then_some(Element { node: self })
    }
}

impl<'a> Element<'a> {
    #[inline(always)]
    pub fn node(self) -> Node<'a> {
        self.node
    }

    #[inline(always)]
    pub fn core(self) -> &'a ElementCore {
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts.
        &unsafe { prefix_of::<ElementPrefix, _>(self.node.cell()) }.core
    }

    /// https://dom.spec.whatwg.org/#concept-element-local-name
    #[inline(always)]
    pub fn local_name(self) -> &'a FlyStringField {
        self.core().qualified_name().local_name()
    }

    /// The namespace, or none for the null namespace.
    /// https://dom.spec.whatwg.org/#concept-element-namespace
    #[inline(always)]
    pub fn namespace(self) -> Option<&'a FlyStringField> {
        self.core().qualified_name().namespace()
    }
    /// https://dom.spec.whatwg.org/#concept-id
    #[inline(always)]
    pub fn id(self) -> Option<&'a FlyStringField> {
        self.core().id()
    }

    /// https://dom.spec.whatwg.org/#concept-class
    #[inline(always)]
    pub fn classes(self) -> &'a [FlyStringField] {
        self.core().classes()
    }

    /// https://dom.spec.whatwg.org/#concept-element-shadow-root
    #[inline(always)]
    pub fn shadow_root(self) -> Option<Node<'a>> {
        self.node.follow(self.core().shadow_root())
    }

    /// https://dom.spec.whatwg.org/#concept-element-attribute
    #[inline(always)]
    pub fn attributes(self) -> &'a [Attribute] {
        self.core().attributes()
    }

    /// The element's style inherits from the slot the element is assigned to, or else from its parent or the host of
    /// the shadow root it is a child of.
    pub(crate) fn element_to_inherit_style_from(self) -> Option<Element<'a>> {
        if let Some(slot) = self.node.follow(self.core().assigned_slot()) {
            return slot.as_element();
        }
        let parent = self.node.parent()?;
        if parent.is_shadow_root() {
            return parent.host()?.as_element();
        }
        parent.as_element()
    }

    /// The record of the style the element installed, or none while it holds no style.
    pub(crate) fn installed_style(self) -> Option<&'a Record> {
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts, and C++ installs no style while
        //         the DOM does not change.
        unsafe { prefix_of::<ElementPrefix, _>(self.node.cell()).installed_style() }
    }

    /// The filter of the attribute local names and classes of the element and its descendants, see ElementCore.
    #[inline(always)]
    pub fn subtree_name_filter(self) -> u64 {
        self.core().subtree_name_filter()
    }
}

/// `element` as an element, to read its attributes, for as long as `main_thread` is borrowed.
pub(crate) fn as_element<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Element<'a> {
    element.read(main_thread).as_element().expect("the node is an element")
}

/// https://dom.spec.whatwg.org/#concept-element-custom-element-state
/// An element’s custom element state is one of "undefined", "failed", "uncustomized", "precustomized", or "custom".
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomElementState {
    Undefined = CUSTOM_ELEMENT_STATE_UNDEFINED,
    Failed = CUSTOM_ELEMENT_STATE_FAILED,
    Uncustomized = CUSTOM_ELEMENT_STATE_UNCUSTOMIZED,
    Precustomized = CUSTOM_ELEMENT_STATE_PRECUSTOMIZED,
    Custom = CUSTOM_ELEMENT_STATE_CUSTOM,
}

impl CustomElementState {
    /// https://dom.spec.whatwg.org/#concept-element-defined
    pub(crate) fn is_defined(self) -> bool {
        // An element whose custom element state is "uncustomized" or "custom" is said to be defined.
        matches!(self, Self::Uncustomized | Self::Custom)
    }
}

fn element_prefix(element: &NodeRef) -> &ElementPrefix {
    element.element_prefix().expect("only an element has an element prefix")
}

/// The custom element state of `element`.
#[inline(always)]
pub(crate) fn custom_element_state(element: NodeRef) -> CustomElementState {
    match element_prefix(&element).core.custom_element_state() {
        CUSTOM_ELEMENT_STATE_UNDEFINED => CustomElementState::Undefined,
        CUSTOM_ELEMENT_STATE_FAILED => CustomElementState::Failed,
        CUSTOM_ELEMENT_STATE_UNCUSTOMIZED => CustomElementState::Uncustomized,
        CUSTOM_ELEMENT_STATE_PRECUSTOMIZED => CustomElementState::Precustomized,
        _ => CustomElementState::Custom,
    }
}

/// Whether `node` is an element that is custom.
/// https://dom.spec.whatwg.org/#concept-element-custom
#[inline(always)]
pub(crate) fn is_custom(node: NodeRef) -> bool {
    // An element whose custom element state is "custom" is said to be custom.
    // NB: The flag says so too, see set_custom_element_state().
    node.element_core()
        .is_some_and(|core| core.flags() & ELEMENT_IS_CUSTOM != 0)
}

/// Sets the custom element state of `element` to `state`.
///
/// Runs no script.
pub(crate) fn set_custom_element_state(main_thread: &mut MainThread<'_>, element: NodeRef, state: CustomElementState) {
    let old_state = custom_element_state(element);
    if old_state == state {
        return;
    }
    // Several custom element states are `:defined` and several are not, so the state moving is not the same as
    // `:defined` moving. Saying it moved when it did not has the engine note a change from a value the element never
    // held.
    let core = &element_prefix(&element).core;
    core.set_custom_element_state(state as u8);
    core.set_flag(ELEMENT_IS_CUSTOM, state == CustomElementState::Custom);
    if old_state.is_defined() == state.is_defined() {
        return;
    }

    invalidate_after_custom_element_state_change(main_thread, element);
}

/// Sets the namespace prefix of `element` to `prefix`.
pub(crate) fn set_prefix(main_thread: &mut MainThread<'_>, element: NodeRef, prefix: Option<&ak::Utf16FlyString>) {
    // SAFETY: Nothing borrows the parts of the element's name across the call.
    unsafe {
        element_prefix(&element)
            .core
            .qualified_name()
            .set_prefix(main_thread, prefix);
    }
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-change-ext
fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString<'_>>,
    value: Option<BorrowedString<'_>>,
) {
    let local_name = name.local_name().raw_identity();

    // NB: The only attribute in a namespace that has steps is xml:lang, which gives the element's language as lang does.
    if let Some(namespace) = name.namespace() {
        if namespace.raw_identity() == crate::namespace::XML.raw_identity() && local_name == ak::fly_string_raw!("lang")
        {
            record_element_input_changed(main_thread, element, ElementInputChange::Language);
        }
        return;
    }

    if local_name == ak::fly_string_raw!("id") {
        // NB: The element already has its new ID, see handle_attribute_changes_of().
        let old_id = old_value
            .filter(|old_value| !old_value.units().is_empty())
            .map(fly_string_of);

        // Setting the id an element already has moves nothing that is keyed by it.
        let id = element.element_core().expect("only an element has an ID").id();
        if id.map(FlyStringField::raw_identity) != old_id.as_ref().map(ak::Utf16FlyString::raw_identity) {
            if element.is_connected() {
                document::element_id_changed(main_thread, element.document(), element, old_id);
            }
            if element.style_node_id().is_none() {
                record_waiting_element_id_changed(element);
            } else if element.class_id().is_a(NodeClassId::SVGGeometryElement) {
                // NB: The element's new ID was staged with the engine by handle_attribute_changes_of().
                record_published_style_to_recompute(main_thread, element);
            }
        }
    } else if local_name == ak::fly_string_raw!("class") {
        // NB: The element already has its new classes, see handle_attribute_changes_of().
        let core = element.element_core().expect("only an element has classes");
        if core.extra_flags() & ELEMENT_EXTRA_HAS_CLASS_LIST != 0
            && let Some(list) = rare_core(&element).and_then(|core| core.class_list.get())
        {
            (node_object_hooks::hooks().dom_token_list_attribute_changed)(list);
        }

        if element.core().style_node_id().is_none() && element.is_connected() {
            record_waiting_element_classes_changed(main_thread, element);
        }
    } else if local_name == ak::fly_string_raw!("style") {
        style_attribute_changed(main_thread, element, value);
        note_unpublished_inline_style_that_may_follow_scrolling(main_thread, element);
    } else if local_name == ak::fly_string_raw!("dir") {
        record_element_input_changed(main_thread, element, ElementInputChange::DirAttribute);
    } else if local_name == ak::fly_string_raw!("lang") {
        record_element_input_changed(main_thread, element, ElementInputChange::Language);
    } else if local_name == ak::fly_string_raw!("part") {
        record_element_input_changed(main_thread, element, ElementInputChange::Part);
    } else if local_name == ak::fly_string_raw!("exportparts") {
        record_element_input_changed(main_thread, element, ElementInputChange::ExportParts);
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-style-attribute
fn style_attribute_changed(main_thread: &mut MainThread<'_>, element: NodeRef, value: Option<BorrowedString<'_>>) {
    let core = element.element_core().expect("only an element has a style attribute");
    let inline_style = core.inline_style().get();

    // https://drafts.csswg.org/cssom/#ref-for-cssstyledeclaration-updating-flag
    if inline_style.is_some_and(node_object_hooks::hooks().css_style_properties_is_updating) {
        return;
    }

    // NB: This is the last point at which the style from before the change can be committed.
    flush_deferred_style_change_event(element.document());

    // However, if the Should element's inline behavior be blocked by Content Security Policy? algorithm returns
    // "Blocked" when executed upon the attribute's element, "style attribute", and the attribute's value, then
    // the style rules defined in the attribute's value must not be applied to the element.
    // NB: The elements of user agent shadow trees are exempt, but get their style attribute before they are inserted.
    // NB: Script that has the CSSOM object of the declarations can read them before that.
    let awaits_check = value.is_some() && !element.is_connected() && inline_style.is_none();
    core.set_state_flag(
        ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK,
        awaits_check,
    );
    if awaits_check {
        // OPTIMIZATION: Data adopted from another element already has the declarations of the same value.
        if core.data().is_shared() && core.data().inline_declarations_are_shareable() {
            return;
        }
        set_inline_style_from_attribute(main_thread, element, value);
        return;
    }

    let value = value.filter(|value| !style_attribute_is_blocked(main_thread, element, *value));
    set_inline_style_from_attribute(main_thread, element, value);
}

fn style_attribute_is_blocked(main_thread: &mut MainThread<'_>, element: NodeRef, value: BorrowedString<'_>) -> bool {
    // OPTIMIZATION: Without a policy, nothing blocks the attribute.
    // SAFETY: The element is live.
    if !unsafe { web_dom_element_is_subject_to_content_security_policies(element) } {
        return false;
    }
    let is_blocked = security_hooks(main_thread).inline_behavior_is_blocked;
    is_blocked(element.cell(), InlineType::StyleAttribute, &value.to_utf16_string())
}

pub(super) fn tell_style_engine_of_attribute_change(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString<'_>>,
    value: Option<BorrowedString<'_>>,
) {
    let local_name = BorrowedString::of(name.local_name());
    let namespace = name.namespace().map(BorrowedString::of);
    let had_old_value = old_value.is_some();
    record_element_attribute_changed(main_thread, element, local_name, namespace, had_old_value, value);
    invalidate_style_after_attribute_change(main_thread, element, local_name.raw(), had_old_value, value.is_some());
}

pub(super) fn run_attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString<'_>>,
    value: Option<BorrowedString<'_>>,
    value_changed: bool,
) {
    attribute_change_steps(main_thread, element, name, old_value, value);

    if !value_changed {
        return;
    }

    // NB: The style engine also hears of the changes that attribute_change_steps() returns early for.
    tell_style_engine_of_attribute_change(main_thread, element, name, old_value, value);

    let document = element.document();
    let local_name = name.local_name().raw_identity();
    if [
        ak::fly_string_raw!("spellcheck"),
        ak::fly_string_raw!("readonly"),
        ak::fly_string_raw!("disabled"),
        ak::fly_string_raw!("type"),
        ak::fly_string_raw!("contenteditable"),
    ]
    .contains(&local_name)
        && document
            .document_core()
            .has_style_flag(DOCUMENT_STYLE_HAS_SPELLING_MARKERS)
    {
        spelling::did_change_checking_state(main_thread, element);
    }

    // NB: Whether the focused area is mutable is part of the input method state, which asks the UI for a keyboard.
    if local_name == ak::fly_string_raw!("readonly") && document.document_core().focused_area() == Some(element) {
        input_method_context_changed(document);
    }

    if [
        ak::fly_string_raw!("colspan"),
        ak::fly_string_raw!("rowspan"),
        ak::fly_string_raw!("span"),
    ]
    .contains(&local_name)
    {
        table::publish_spans(main_thread, element);
        if let Some(host) = host_with_layout_arena(main_thread, element)
            && let Some(node) = cssom_view::layout_node(main_thread, host, element)
        {
            layout_changes::render_state_restamp_table_spans(host, node);
        }

        // NB: The spans decide which cells of the table's grid are missing, which its boxes fill.
        let effective_span = |value: Option<BorrowedString<'_>>| {
            let value = value.as_ref().map(BorrowedString::units);
            if local_name == ak::fly_string_raw!("colspan") {
                table_cell_column_span(value)
            } else if local_name == ak::fly_string_raw!("rowspan") {
                table_cell_row_span(value)
            } else {
                1
            }
        };
        if element.class_id() == NodeClassId::HTMLTableCellElement
            && effective_span(old_value) != effective_span(value)
            && let Some(table) = element
                .ancestors()
                .find(|ancestor| ancestor.class_id() == NodeClassId::HTMLTableElement)
        {
            set_needs_layout_tree_update(main_thread, table, LayoutTreeUpdateReason::TableCellSpanAttribute);
        }
    }

    if local_name == ak::fly_string_raw!("id") || local_name == ak::fly_string_raw!("class") {
        // SAFETY: The element is live.
        unsafe { web_dom_element_invalidate_content_blocker_style_if_needed(element) };
    }
}

pub(super) fn queue_content_blocker_removals_if_observed(changed_node: NodeRef) {
    let document = changed_node.document();
    if document.document_core().observes_removals.get() && changed_node.is_connected() {
        // SAFETY: The document is live.
        unsafe { web_dom_document_queue_content_blocker_removals(document) };
    }
}

/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub(super) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // NB: Keep in sync with connecting_element_insertion_steps_do_nothing().
    let core = inserted_node.element_core().expect("the node is an element");

    if inserted_node.is_connected() {
        check_awaiting_style_attribute(main_thread, inserted_node);
        if core.style_attribute_is_dirty() {
            mark_style_attribute_dirty(main_thread, inserted_node);
        }
        // NB: An HTMLElement is always in the HTML namespace.
        if !inserted_node.class_id().is_a(NodeClassId::HTMLElement) {
            require_namespace_sheet(main_thread, inserted_node);
        }
        if core.id().is_some() {
            document::element_with_id_was_added_or_removed(main_thread, inserted_node.document(), inserted_node);
        }
        if core.id().is_some() || !core.classes().is_empty() {
            // SAFETY: The element is live.
            unsafe { web_dom_element_invalidate_content_blocker_style_if_needed(inserted_node) };
        }

        // SAFETY: The element is live, and its prefix does not change during the call.
        if unsafe { element_prefix(&inserted_node).has_animations() } {
            play_or_cancel_animations_after_display_property_change(main_thread, inserted_node);
        }
    }

    // A shadow root's counter style names pass on to the scope its host is in, which a move of the host can change.
    if let Some(shadow_root) = inserted_node.shadow_root() {
        note_counter_style_scope_to_settle(shadow_root.document(), shadow_root);
    }

    if inserted_node.class_id().is_a(NodeClassId::HTMLElement) {
        html_element::insertion_steps(main_thread, inserted_node);
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-style-attribute
pub(super) fn check_awaiting_style_attribute(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = element.element_core().expect("only an element has a style attribute");
    if !core.has_state_flag(ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK) {
        return;
    }
    core.set_state_flag(
        ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK,
        false,
    );

    let is_blocked = core.has_inline_style()
        && attribute_in_no_namespace(as_element(main_thread, element), ak::fly_string_raw!("style"))
            .map(StringField::to_utf16_string)
            .is_some_and(|value| style_attribute_is_blocked(main_thread, element, BorrowedString::of(&value)));
    if !is_blocked {
        return;
    }
    if core.inline_style().get().is_some() {
        set_inline_style_from_attribute(main_thread, element, None);
        return;
    }
    // SAFETY: Nothing borrows the declarations the element had.
    unsafe { core.data().set_inline_declarations(core::ptr::null_mut(), false) };
}

/// https://html.spec.whatwg.org/multipage/dom.html#block-rendering
pub(crate) fn block_rendering(element: NodeRef) {
    // 1. Let document be element's node document.
    let document = element.document();

    // 2. If document allows adding render-blocking elements, then append element to document's render-blocking element
    //    set.
    if allows_adding_render_blocking_elements(document) {
        add_render_blocking_element(document, element);
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#unblock-rendering
pub(crate) fn unblock_rendering(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let document be element's node document.
    let document = element.document();

    // 2. Remove element from document's render-blocking element set.
    remove_render_blocking_element(main_thread, document, element);
}

pub(crate) fn is_render_blocking(element: NodeRef) -> bool {
    element.document_core().render_blocking_elements().contains(element)
}

/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub(super) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    let document = removed_node.document();
    let was_connected = old_root.is_connected();
    // SAFETY: The element is live, and C++ installs no style during the call.
    let has_installed_style = unsafe { element_prefix(&removed_node).installed_style() }.is_some();

    if was_connected {
        // https://html.spec.whatwg.org/multipage/dom.html#render-blocking-mechanism
        // Whenever a render-blocking element element becomes browsing-context disconnected, unblock rendering on element.
        if is_render_blocking(removed_node) {
            unblock_rendering(main_thread, removed_node);
        }

        let core = removed_node.element_core().expect("the node is an element");
        if core.id().is_some() {
            document::element_with_id_was_added_or_removed(main_thread, document, removed_node);
        }
        // Only an element with an installed style could have registered anchor names.
        if has_installed_style {
            // NB: An element that left with its shadow host still has its shadow root, which holds its anchor names.
            let root = removed_node.root();
            let anchor_name_root = if root.is_shadow_root() { root } else { old_root };
            unregister_anchor_names_before_leaving_tree_scope(main_thread, removed_node, anchor_name_root);
        }
    }

    fullscreen::removing_steps(main_thread, removed_node);

    // https://w3c.github.io/pointerlock/#requirements
    // Pointer lock must be exited if the pointer-lock target becomes disconnected, or the user agent, window, or tab
    // loses focus.
    // NB: The target is this element or one in the subtree that left with it.
    if is_subtree_root == IsSubtreeRoot::Yes && was_connected {
        // SAFETY: The element is live.
        unsafe { web_dom_element_run_pointer_lock_removing_steps(removed_node.cell().into()) };
    }

    if has_installed_style || synthetic_pseudo_elements(removed_node).next().is_some() {
        clear_styles(main_thread, removed_node);
    }
    clear_custom_highlight_styles(removed_node);

    // A shadow root's counter style names pass on to the scope its host is in, which a move of the host can change.
    if let Some(shadow_root) = removed_node.shadow_root() {
        note_counter_style_scope_to_settle(shadow_root.document(), shadow_root);
    }

    if removed_node.class_id().is_a(NodeClassId::HTMLElement) {
        html_element::removing_steps(main_thread, removed_node, old_ancestor);
    }
}

/// https://dom.spec.whatwg.org/#concept-node-children-changed-ext
pub(super) fn children_changed_steps(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = element.element_core().expect("the node is an element");
    if element.style_node_id().is_some() || core.flags() & ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION != 0 {
        invalidate_style_after_children_changed(main_thread, element);
    }

    // NB: Option labels include descendant text, so mutations below a wrapper must update their cached labels too.
    for ancestor in element.ancestors() {
        if ancestor.class_id().is_a(NodeClassId::HTMLOptionElement) {
            update_selection_label(main_thread, ancestor);
        }
    }
}

/// Unregisters the anchor names `element` registered in the tree scope `tree_root` is the root of.
pub(super) fn unregister_anchor_names_before_leaving_tree_scope(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    tree_root: NodeRef,
) {
    // Positioned boxes in the scope left behind may hold geometry resolved against these names, which the partial
    // relayout planner's subtree check can no longer see.
    if anchor_name_map::unregister_names_of(main_thread, element, tree_root) {
        record_partial_relayout_escape(main_thread, element, "AnchorNamesUnregisteredByElementRemoval");
    }
}

/// https://dom.spec.whatwg.org/#concept-node-move-ext
pub(super) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    moved_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    subtree_root: NodeRef,
) {
    if moved_node.is_connected() {
        anchor_name_map::register_again_after_move(main_thread, moved_node);
    }

    if is_subtree_root == IsSubtreeRoot::Yes {
        reposition_associated_elements_after_move(main_thread, moved_node);
    }

    // A shadow root's counter style names pass on to the scope its host is in, which a move of the host can change.
    if let Some(shadow_root) = moved_node.shadow_root() {
        note_counter_style_scope_to_settle(shadow_root.document(), shadow_root);
    }

    if moved_node.class_id().is_a(NodeClassId::HTMLElement) {
        html_element::moving_steps(main_thread, moved_node, old_ancestor, subtree_root);
    }
}

fn rare_core(element: &NodeRef) -> Option<&ElementRareCore> {
    element_prefix(element).rare_core()
}

fn ensure_rare_core<'a>(main_thread: &mut MainThread<'_>, element: &'a NodeRef) -> &'a ElementRareCore {
    hooks::ensure_rare_data(main_thread, *element);
    rare_core(element).expect("the element has rare data")
}

/// https://dom.spec.whatwg.org/#dom-element-classlist
pub(super) fn class_list(main_thread: &mut MainThread<'_>, element: NodeRef) -> InterfaceObjectRef {
    // The classList getter steps are to return a DOMTokenList object whose associated element is this and whose
    // associated attribute’s local name is class.
    if let Some(list) = rare_core(&element).and_then(|core| core.class_list.get()) {
        return list;
    }
    // NB: The list is made before the element keeps it, as making it can collect garbage, which traces the element.
    let list = (node_object_hooks::hooks().create_dom_token_list)(element.cell(), TokenListAttribute::Class);
    ensure_rare_core(main_thread, &element).class_list.set(list);
    let core = &element_prefix(&element).core;
    core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_HAS_CLASS_LIST);
    list
}

/// The CSSOM object of the declarations of `element`'s style attribute, or none where it has no declarations.
fn inline_style(element: NodeRef) -> Option<InterfaceObjectRef> {
    let core = &element_prefix(&element).core;
    if let Some(style) = core.inline_style().get() {
        return Some(style);
    }
    // NB: The object takes the declarations over from the element's data. Elements that share the data keep theirs.
    let declarations = NonNull::new(core.data().take_inline_declarations())?;
    // SAFETY: The element gave the declarations up, which came from a Box.
    let declarations = unsafe { *Box::from_raw(declarations.as_ptr()) };
    let style = (node_object_hooks::hooks().create_css_style_properties)(element.cell(), declarations);
    core.inline_style().set(style);
    Some(style)
}

/// https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
pub(crate) fn style(element: NodeRef) -> InterfaceObjectRef {
    // The style attribute must return a CSSStyleProperties object whose readonly flag is unset, whose parent CSS rule is
    // null, and whose owner node is this.
    if let Some(style) = inline_style(element) {
        return style;
    }
    let declarations = DeclarationBlock::new(SharedDeclarationBlock::default());
    let style = (node_object_hooks::hooks().create_css_style_properties)(element.cell(), declarations);
    element_prefix(&element).core.inline_style().set(style);
    style
}

/// https://drafts.css-houdini.org/css-typed-om-1/#dom-elementcssinlinestyle-attributestylemap
pub(super) fn attribute_style_map(main_thread: &mut MainThread<'_>, element: NodeRef) -> InterfaceObjectRef {
    if let Some(map) = rare_core(&element).and_then(|core| core.attribute_style_map.get()) {
        return map;
    }
    let map = (node_object_hooks::hooks().create_style_property_map)(style(element));
    ensure_rare_core(main_thread, &element).attribute_style_map.set(map);
    map
}

/// Calls `callback` with the block of the declarations of the style attribute of `element`, or none where it has none,
/// as it is, which [`inline_style_declarations`] would freeze.
pub(crate) fn with_inline_style_block(
    _: &MainThread<'_>,
    element: NodeRef,
    mut callback: impl FnMut(Option<&DeclarationBlock>),
) {
    let data = element_prefix(&element).core.data();
    if let Some(style) = element_prefix(&element).core.inline_style().get() {
        (node_object_hooks::hooks().with_css_style_properties_block)(style, &mut |block| callback(Some(block)));
        return;
    }
    // SAFETY: The block is the live block of the element, which nothing changes during this call.
    callback(
        data.inline_declarations()
            .map(|declarations| unsafe { declarations.as_ref() }),
    );
}

/// The declarations of the style attribute of `element`, or none where it has none.
pub(crate) fn inline_style_declarations(_: &MainThread<'_>, element: NodeRef) -> Option<SharedDeclarationBlock> {
    let core = &element_prefix(&element).core;
    if let Some(style) = core.inline_style().get() {
        return Some((node_object_hooks::hooks().css_style_properties_declarations)(style));
    }
    // SAFETY: The block is the live block of the element, which nothing changes during this call.
    core.data()
        .inline_declarations()
        .map(|declarations| unsafe { declarations.as_ref() }.data())
}

/// The cell of the intersection observers that observe `element`, or none.
/// https://www.w3.org/TR/intersection-observer/#dom-element-registeredintersectionobservers-slot
pub fn registered_intersection_observers(cx: impl OnMainThread, element: &NodeCell) -> Option<NonNull<c_void>> {
    let (_, element) = main_thread_and_node(cx, element);
    rare_core(&element).and_then(|core| core.registered_intersection_observers.get())
}

/// Whether an intersection observer observes `element`. Runs no script.
pub(crate) fn is_intersection_observation_target(element: NodeRef) -> bool {
    // OPTIMIZATION: Hardly any element was ever observed.
    rare_core(&element).is_some_and(|core| core.registered_intersection_observers.get().is_some())
        && (bindings_hooks()
            .intersection_observers
            .is_intersection_observation_target)(element.cell())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_is_intersection_observation_target(element: EntryNode<'_>) -> bool {
    let (_, element) = element.enter();
    is_intersection_observation_target(element)
}

pub fn set_registered_intersection_observers(cx: impl OnMainThread, element: &NodeCell, observers: NonNull<c_void>) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    ensure_rare_core(&mut main_thread, &element)
        .registered_intersection_observers
        .set(observers);
}

/// The cell of the resize observers that observe `element`, or none.
/// https://drafts.csswg.org/resize-observer-1/#lifetime
pub fn registered_resize_observers(cx: impl OnMainThread, element: &NodeCell) -> Option<NonNull<c_void>> {
    let (_, element) = main_thread_and_node(cx, element);
    rare_core(&element).and_then(|core| core.registered_resize_observers.get())
}

pub fn set_registered_resize_observers(cx: impl OnMainThread, element: &NodeCell, observers: NonNull<c_void>) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    ensure_rare_core(&mut main_thread, &element)
        .registered_resize_observers
        .set(observers);
}

/// Notes that an intersection observer was made with `root` as its root.
pub fn note_intersection_observer_root(cx: impl OnMainThread, root: &NodeCell) {
    let (_, root) = main_thread_and_node(cx, root);
    // NB: A document as the root leaves no tree.
    if let Some(core) = root.element_core() {
        core.set_style_flags(core.style_flags() | ELEMENT_STYLE_IS_INTERSECTION_OBSERVER_ROOT);
    }
}

/// The style state that few elements have.
#[derive(Default)]
pub(crate) struct ElementStyleExtras {
    /// The styles of the element's custom highlights, by the atoms of their names.
    custom_highlight_styles: RefCell<HashMap<StyleAtomID, Arc<Record>>>,
    /// https://drafts.csswg.org/css-anchor-position-1/#implicit-anchor-element
    implicit_anchor_element: RefCell<Option<WeakNode>>,
    /// The elements whose implicit anchor element the element is.
    implicit_anchor_dependents: RefCell<Vec<WeakNode>>,
    /// https://drafts.csswg.org/css-values-5/#random-caching
    /// The random base values of the keys that name the element, while it has no style node.
    random_base_values_without_style_node: Cell<Option<ParkedBaseValues>>,
    /// The stamp animation_style_generation() gives, or 0 while nothing has read one.
    animation_style_generation: Cell<u64>,
}

#[inline(always)]
fn style_extras<'a>(element: NodeRef) -> Option<&'a ElementStyleExtras> {
    rare_extras(element)?.element_style.get().map(|style| &**style)
}

fn ensure_style_extras<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a ElementStyleExtras {
    ensure_rare_extras(main_thread, element)
        .element_style
        .get_or_init(Box::default)
}

/// https://drafts.csswg.org/css-anchor-position-1/#implicit-anchor-element
fn implicit_anchor_element(element: NodeRef) -> Option<NodeRef> {
    style_extras(element)?
        .implicit_anchor_element
        .borrow()
        .as_ref()
        .and_then(WeakNode::get)
}

pub(crate) fn set_implicit_anchor_element(main_thread: &mut MainThread<'_>, element: NodeRef, anchor: Option<NodeRef>) {
    let previous = implicit_anchor_element(element);
    if previous == anchor {
        return;
    }
    if let Some(previous) = previous.and_then(style_extras) {
        previous
            .implicit_anchor_dependents
            .borrow_mut()
            .retain(|dependent| dependent.get().is_some_and(|dependent| dependent != element));
    }
    ensure_style_extras(main_thread, element)
        .implicit_anchor_element
        .replace(anchor.map(WeakNode::new));
    if let Some(anchor) = anchor {
        let mut dependents = ensure_style_extras(main_thread, anchor)
            .implicit_anchor_dependents
            .borrow_mut();
        dependents.retain(|dependent| dependent.get().is_some());
        dependents.push(WeakNode::new(element));
        drop(dependents);
        set_needs_layout_update(main_thread, anchor, LayoutUpdateReason::ImplicitAnchorChange);
    }
    publish_implicit_anchor_element(element);
    set_needs_layout_update(
        main_thread,
        element.document(),
        LayoutUpdateReason::ImplicitAnchorChange,
    );
}

fn publish_implicit_anchor_element(element: NodeRef) {
    let Some(style_node) = element.style_node_id() else {
        return;
    };
    let anchor = implicit_anchor_element(element)
        .filter(|anchor| anchor.document() == element.document())
        .and_then(NodeRef::style_node_id);
    if let Some(host) = layout_node_arena_host(element.document(), true) {
        layout_changes::set_implicit_anchor_element(host, style_node, anchor);
    }
}

/// Has what is keyed by the style node of `element` follow it from `old_style_node` to the one it has.
pub(crate) fn style_node_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    old_style_node: Option<StyleNodeID>,
) {
    if let Some(style) = style_extras(element) {
        if implicit_anchor_element(element).is_some() {
            publish_implicit_anchor_element(element);
        }
        for dependent in style
            .implicit_anchor_dependents
            .borrow()
            .iter()
            .filter_map(WeakNode::get)
        {
            publish_implicit_anchor_element(dependent);
        }
    }
    if creates_a_hyperlink(main_thread, element) {
        hover_link::style_node_changed(main_thread, element, old_style_node);
    }

    // An element keeps the random base values of its own keys for its whole life: it holds them while it has no style
    // node, and its next one takes them back.
    let document = element.document();
    let host = document.document_core().style_engine_host();
    let Some(style_node) = element.style_node_id() else {
        if let Some(host) = host
            && let Some(old_style_node) = old_style_node
            && let Some(values) = park_element_random_base_values(host, old_style_node)
        {
            ensure_style_extras(main_thread, element)
                .random_base_values_without_style_node
                .set(Some(values));
        }
        return;
    };
    if let Some(host) = host
        && let Some(values) = style_extras(element).and_then(|style| style.random_base_values_without_style_node.take())
    {
        unpark_element_random_base_values(host, style_node, values);
    }

    // What the element and its pseudo-elements have scrolled to is held against its identity for the rows a build stamps
    // for them, so it arrives with the identity, as the element connects or its identity changes.
    if !element_scroll_offset(element).is_zero() {
        publish_element_scroll_offset(main_thread, element);
    }
    pseudo_element::publish_scroll_offsets(main_thread, element);
    let highlight_flags = document.document_core().highlight_flags();
    if highlight_flags.get() & DOCUMENT_HIGHLIGHT_HAS_CUSTOM_HIGHLIGHTS != 0 {
        highlight_flags.set(highlight_flags.get() | DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE);
    }
}

/// The last stamp an element's style took, see animation_style_generation().
static LAST_ANIMATION_STYLE_GENERATION: AtomicU64 = AtomicU64::new(0);

fn next_animation_style_generation() -> u64 {
    LAST_ANIMATION_STYLE_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

/// A stamp of the style of `element` and its pseudo-elements, which a later read gives again exactly where neither
/// moved in between.
// OPTIMIZATION: Only an element whose style generation something read keeps one, in its rare data, so that every element
//               is a smaller cell. An element that nothing read the generation of needs none, as no reader holds an
//               earlier one to compare with. A generation is a stamp that no other element and no other moment takes,
//               so a stamp read before equals one read later exactly where the element's style did not move in between.
pub(crate) fn animation_style_generation(main_thread: &mut MainThread<'_>, element: NodeRef) -> u64 {
    let generation = &ensure_style_extras(main_thread, element).animation_style_generation;
    if generation.get() == 0 {
        generation.set(next_animation_style_generation());
    }
    generation.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_animation_style_generation(element: EntryNode<'_>) -> u64 {
    let (mut main_thread, element) = element.enter();
    animation_style_generation(&mut main_thread, element)
}

/// A stamp of the style of `element` and its flat tree descendants, which moves on as any of theirs does.
pub(crate) fn animation_subtree_style_generation(element: NodeRef) -> u64 {
    element_prefix(&element).core.animation_subtree_style_generation().get()
}

pub(super) fn note_style_moved_for_animations(element: NodeRef) {
    if let Some(style) = style_extras(element)
        && style.animation_style_generation.get() != 0
    {
        style.animation_style_generation.set(next_animation_style_generation());
    }
}

/// Moves the animation subtree style generation of `element` and its ancestors to `generation`.
pub(super) fn set_subtree_style_generation(element: NodeRef, generation: u64) {
    // NB: Within an installation, an ancestor that holds its generation already had its own ancestors take it too.
    let mut current = Some(element);
    while let Some(element) = current {
        let held = element_prefix(&element).core.animation_subtree_style_generation();
        if held.replace(generation) == generation {
            return;
        }
        current = parent_or_shadow_host_element(element);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_has_custom_highlight_styles(element: EntryNode<'_>) -> bool {
    let (_, element) = element.enter();
    style_extras(element).is_some_and(|style| !style.custom_highlight_styles.borrow().is_empty())
}

pub(crate) fn swap_in_custom_highlight_style(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: StyleAtomID,
    record: Option<Arc<Record>>,
) {
    if let Some(record) = record {
        ensure_style_extras(main_thread, element)
            .custom_highlight_styles
            .borrow_mut()
            .insert(name, record);
    } else if let Some(style) = style_extras(element) {
        style.custom_highlight_styles.borrow_mut().remove(&name);
    }
}

/// Drops the styles of the custom highlights of `element`.
pub(super) fn clear_custom_highlight_styles(element: NodeRef) {
    let Some(style) = style_extras(element) else {
        return;
    };
    let styles = style.custom_highlight_styles.take();
    let document = element.document();
    let Some(style_node) = element.style_node_id() else {
        return;
    };
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    for (name, record) in &styles {
        host.queue_change(ArenaChange::Style(StyleChange::SetHeldPseudoStyleRecord {
            node: style_node,
            pseudo_kind: PseudoElementType::Highlight as u8,
            highlight_name: *name,
            style_record: 0,
            released: Some(record.clone()).into(),
        }));
    }
}

/// Gives the styles of the custom highlights of `element` to its document's painting.
pub(super) fn sync_custom_highlight_styles(element: NodeRef) {
    let document = element.document();
    let (Some(style_node), Some(host)) = (element.style_node_id(), document.document_core().style_engine_host()) else {
        return;
    };
    let style_records = style_extras(element).map_or_else(Box::default, |style| {
        style
            .custom_highlight_styles
            .borrow()
            .iter()
            .map(|(&name, record)| (name, style_engine_record_identity(record)))
            .collect()
    });
    paint_changes::queue(
        host,
        PaintChange::SyncCustomHighlightPseudoStyles {
            element: style_node,
            style_records,
        },
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_matches_removal_selector(element: EntryNode<'_>, selector: usize) -> bool {
    let (mut main_thread, element) = element.enter();
    // SAFETY: The caller holds a reference to the selector.
    let selector = unsafe { ak::Utf16String::from_raw_borrowed(selector) };
    super::selector_query::matches(&mut main_thread, element, &selector).unwrap_or(false)
}

/// Has `element` have the class `class`, or not, as DOMTokenList's toggle(token, force) does.
/// https://dom.spec.whatwg.org/#dom-domtokenlist-toggle
pub(crate) fn set_class(main_thread: &mut MainThread<'_>, element: NodeRef, class: &ak::Utf16FlyString, present: bool) {
    let mut classes: Vec<ak::Utf16FlyString> = Vec::new();
    for name in element.element_core().expect("only an element has classes").classes() {
        let name = name.to_fly_string();
        if !classes.contains(&name) {
            classes.push(name);
        }
    }
    if classes.contains(class) == present {
        return;
    }
    if present {
        classes.push(class.clone());
    } else {
        classes.retain(|name| name != class);
    }
    let mut value = ak::Utf16StringBuilder::new();
    for (index, class) in classes.iter().enumerate() {
        if index > 0 {
            value.append_ascii(" ");
        }
        value.append(class.as_units());
    }
    set_an_attribute_value(
        main_thread,
        element,
        BorrowedString::of(&ak::fly_string!("class")),
        value.to_utf16_string(),
        None,
        None,
    );
}

/// Removes the class `class`, the raw word of an interned string, from `element`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_remove_class(element: EntryNode<'_>, class: usize) {
    let (mut main_thread, element) = element.enter();
    // SAFETY: The caller holds a reference to the string.
    let class = unsafe { ak::Utf16FlyString::from_raw_borrowed(class) };
    set_class(&mut main_thread, element, &class, false);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_inline_style(element: EntryNode<'_>) -> *mut c_void {
    let (_, element) = element.enter();
    inline_style(element).map_or(core::ptr::null_mut(), |style| style.cell().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_style(element: EntryNode<'_>) -> NonNull<c_void> {
    let (_, element) = element.enter();
    style(element).cell()
}

#[cfg(test)]
mod tests {
    use super::super::node_core::NodeType;
    use super::super::test_tree;
    use super::*;
    use crate::stage::MainThread;

    #[test]
    fn only_an_element_node_is_an_element() {
        let main_thread = MainThread::for_test();
        let element = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        assert_eq!(element.as_element().map(Element::node), Some(element));
        for node_type in [
            NodeType::TEXT_NODE,
            NodeType::COMMENT_NODE,
            NodeType::DOCUMENT_NODE,
            NodeType::DOCUMENT_FRAGMENT_NODE,
        ] {
            assert_eq!(test_tree::node(&main_thread, node_type).as_element(), None);
        }
    }
}
