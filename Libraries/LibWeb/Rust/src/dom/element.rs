/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Elements as Rust reaches them: nodes whose cells embed an element core, which Rust reads in place.

use core::ffi::c_void;
use core::ptr::NonNull;

use super::anchor_name_map;
use super::attributes::fly_string_of;
use super::bindings::main_thread_and_node;
use super::document;
use super::element_core::Attribute;
use super::element_core::ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION;
use super::element_core::ELEMENT_EXTRA_HAS_CLASS_LIST;
use super::element_core::ELEMENT_IS_CUSTOM;
use super::element_core::ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK;
use super::element_core::ElementCore;
use super::element_core::ElementRareCore;
use super::fullscreen;
use super::hooks;
use super::hooks::IsSubtreeRoot;
use super::hooks::TokenListAttribute;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::node::Node;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_STYLE_HAS_SPELLING_MARKERS;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::CUSTOM_ELEMENT_STATE_FAILED;
use super::prefix::CUSTOM_ELEMENT_STATE_PRECUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::prefix::CUSTOM_ELEMENT_STATE_UNDEFINED;
use super::prefix::ElementPrefix;
use super::prefix::prefix_of;
use super::qualified_name::QualifiedNameImpl;
use super::steps::web_dom_element_run_pointer_lock_removing_steps;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::StringField;
use crate::css::declaration_block::DeclarationBlock;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::state_invalidation::invalidate_after_custom_element_state_change;
use crate::css::style::arrivals::ElementInputChange;
use crate::css::style::arrivals::record_element_input_changed;
use crate::css::style::arrivals::record_waiting_element_classes_changed;
use crate::css::style::arrivals::web_css_record_element_id_changed;
use crate::css::style::pipeline::Record;
use crate::css::style::scope_sheets::note_counter_style_scope_to_settle;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::entry_node::EntryNode;
use crate::editing::spelling;
use crate::html::form_owner::reposition_associated_elements_after_move;
use crate::html::html_element;
use crate::html::html_element::input_method_context_changed;
use crate::html::microsyntaxes::{table_cell_column_span, table_cell_row_span};
use crate::html::option::update_selection_label;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::style_element::is_render_blocking;
use crate::html::style_element::unblock_rendering;
use crate::html::table;
use crate::stage::MainThread;
use crate::stage::OnMainThread;

unsafe extern "C" {
    /// Has the children of `element` whose style reads their place among their siblings restyled.
    fn web_dom_element_invalidate_style_after_children_changed(element: RawNodeRef);

    /// `value` is a raw word, or 0 where the element takes no declarations from the attribute.
    fn web_dom_element_set_inline_style_from_attribute(element: RawNodeRef, value: usize);

    /// https://w3c.github.io/webappsec-csp/#should-block-inline
    fn web_dom_element_style_attribute_is_blocked_by_content_security_policy(element: RawNodeRef, value: usize)
    -> bool;

    /// `old_value` and `value` are raw words, or 0 for none.
    fn web_dom_element_tell_style_engine_of_attribute_change(
        element: RawNodeRef,
        name: NonNull<QualifiedNameImpl>,
        old_value: usize,
        value: usize,
    );

    fn web_dom_element_invalidate_content_blocker_style_if_needed(element: RawNodeRef);

    fn web_layout_restamp_table_spans(element: RawNodeRef);

    fn web_dom_element_mark_style_attribute_dirty(element: RawNodeRef);

    fn web_dom_element_require_namespace_style_sheet(element: RawNodeRef);

    fn web_dom_element_play_or_cancel_animations(element: RawNodeRef);

    fn web_dom_element_unregister_anchor_names(element: RawNodeRef, tree_root: RawNodeRef);

    /// Drops the styles of `element`, its synthetic pseudo-elements and its custom highlights.
    fn web_dom_element_clear_styles(element: RawNodeRef);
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
            // SAFETY: The element is live.
            unsafe { web_css_record_element_id_changed(element.cell()) };
        }
    } else if local_name == ak::fly_string_raw!("class") {
        // NB: The element already has its new classes, see handle_attribute_changes_of().
        let core = element.element_core().expect("only an element has classes");
        if core.extra_flags() & ELEMENT_EXTRA_HAS_CLASS_LIST != 0
            && let Some(list) = rare_core(&element).and_then(|core| core.class_list.get())
        {
            hooks::dom_token_list_attribute_changed(main_thread, list);
        }

        if element.core().style_node_id().is_none() && element.is_connected() {
            record_waiting_element_classes_changed(main_thread, element);
        }
    } else if local_name == ak::fly_string_raw!("style") {
        style_attribute_changed(main_thread, element, value);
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
    if inline_style.is_some_and(|style| hooks::css_style_properties_is_updating(main_thread, style)) {
        return;
    }

    // NB: This is the last point at which the style from before the change can be committed.
    flush_deferred_style_change_event(element.document());

    let set_inline_style = |value: Option<BorrowedString<'_>>| {
        // SAFETY: The element is live, and the caller holds a reference to the value.
        unsafe { web_dom_element_set_inline_style_from_attribute(element, value.map_or(0, BorrowedString::raw)) };
    };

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
        set_inline_style(value);
        return;
    }

    set_inline_style(value.filter(|value| !style_attribute_is_blocked_by_content_security_policy(element, *value)));
}

fn style_attribute_is_blocked_by_content_security_policy(element: NodeRef, value: BorrowedString<'_>) -> bool {
    // SAFETY: The element is live, and the caller holds a reference to the value.
    unsafe { web_dom_element_style_attribute_is_blocked_by_content_security_policy(element, value.raw()) }
}

pub(super) fn tell_style_engine_of_attribute_change(
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString<'_>>,
    value: Option<BorrowedString<'_>>,
) {
    // SAFETY: The element is live, and the caller holds references to the name and the values.
    unsafe {
        web_dom_element_tell_style_engine_of_attribute_change(
            element,
            name.into(),
            old_value.map_or(0, BorrowedString::raw),
            value.map_or(0, BorrowedString::raw),
        );
    }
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
    tell_style_engine_of_attribute_change(element, name, old_value, value);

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
        // SAFETY: The element is live.
        unsafe { web_layout_restamp_table_spans(element) };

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

/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub(super) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // NB: Keep in sync with connecting_element_insertion_steps_do_nothing().
    let core = inserted_node.element_core().expect("the node is an element");

    if inserted_node.is_connected() {
        check_awaiting_style_attribute(main_thread, inserted_node);
        if core.style_attribute_is_dirty() {
            // SAFETY: The element is live.
            unsafe { web_dom_element_mark_style_attribute_dirty(inserted_node) };
        }
        // NB: An HTMLElement is always in the HTML namespace.
        if !inserted_node.class_id().is_a(NodeClassId::HTMLElement) {
            // SAFETY: The element is live.
            unsafe { web_dom_element_require_namespace_style_sheet(inserted_node) };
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
            // SAFETY: The element is live.
            unsafe { web_dom_element_play_or_cancel_animations(inserted_node) };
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
            .is_some_and(|value| {
                style_attribute_is_blocked_by_content_security_policy(element, BorrowedString::of(&value))
            });
    if !is_blocked {
        return;
    }
    if core.inline_style().get().is_some() {
        // SAFETY: The element is live.
        unsafe { web_dom_element_set_inline_style_from_attribute(element, 0) };
        return;
    }
    // SAFETY: Nothing borrows the declarations the element had.
    unsafe { core.data().set_inline_declarations(core::ptr::null_mut(), false) };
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
            unblock_rendering(removed_node);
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
            unregister_anchor_names_before_leaving_tree_scope(removed_node, anchor_name_root);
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

    // NB: The styles of synthetic pseudo-elements and custom highlights live in rare data.
    // SAFETY: The element is live, and its prefix does not change during the call.
    if has_installed_style || unsafe { element_prefix(&removed_node).has_rare_data() } {
        // SAFETY: The element is live.
        unsafe { web_dom_element_clear_styles(removed_node) };
    }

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
        // SAFETY: The element is live.
        unsafe { web_dom_element_invalidate_style_after_children_changed(element) };
    }

    // NB: Option labels include descendant text, so mutations below a wrapper must update their cached labels too.
    for ancestor in element.ancestors() {
        if ancestor.class_id().is_a(NodeClassId::HTMLOptionElement) {
            update_selection_label(main_thread, ancestor);
        }
    }
}

/// Unregisters the anchor names `element` registered in the tree scope `tree_root` is the root of.
pub(super) fn unregister_anchor_names_before_leaving_tree_scope(element: NodeRef, tree_root: NodeRef) {
    // SAFETY: The nodes are live.
    unsafe { web_dom_element_unregister_anchor_names(element, tree_root) };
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
pub(super) fn class_list(main_thread: &mut MainThread<'_>, element: NodeRef) -> NonNull<c_void> {
    // The classList getter steps are to return a DOMTokenList object whose associated element is this and whose
    // associated attribute’s local name is class.
    if let Some(list) = rare_core(&element).and_then(|core| core.class_list.get()) {
        return list;
    }
    // NB: The list is made before the element keeps it, as making it can collect garbage, which traces the element.
    let list = hooks::create_dom_token_list(main_thread, element, TokenListAttribute::Class);
    ensure_rare_core(main_thread, &element).class_list.set(list);
    let core = &element_prefix(&element).core;
    core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_HAS_CLASS_LIST);
    list
}

/// The CSSOM object of the declarations of `element`'s style attribute, or none where it has no declarations.
fn inline_style(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<NonNull<c_void>> {
    let core = &element_prefix(&element).core;
    if let Some(style) = core.inline_style().get() {
        return Some(style);
    }
    // NB: The object takes the declarations over from the element's data. Elements that share the data keep theirs.
    let declarations = NonNull::new(core.data().take_inline_declarations())?;
    // SAFETY: The element gave the declarations up.
    let style = unsafe { hooks::create_css_style_properties(main_thread, element, declarations) };
    core.inline_style().set(style);
    Some(style)
}

/// https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
pub(super) fn style(main_thread: &mut MainThread<'_>, element: NodeRef) -> NonNull<c_void> {
    // The style attribute must return a CSSStyleProperties object whose readonly flag is unset, whose parent CSS rule is
    // null, and whose owner node is this.
    if let Some(style) = inline_style(main_thread, element) {
        return style;
    }
    let declarations = Box::new(DeclarationBlock::new(SharedDeclarationBlock::default()));
    // SAFETY: Nothing else holds the declarations.
    let style =
        unsafe { hooks::create_css_style_properties(main_thread, element, NonNull::from(Box::leak(declarations))) };
    element_prefix(&element).core.inline_style().set(style);
    style
}

/// https://drafts.css-houdini.org/css-typed-om-1/#dom-elementcssinlinestyle-attributestylemap
pub(super) fn attribute_style_map(main_thread: &mut MainThread<'_>, element: NodeRef) -> NonNull<c_void> {
    if let Some(map) = rare_core(&element).and_then(|core| core.attribute_style_map.get()) {
        return map;
    }
    let style = style(main_thread, element);
    let map = hooks::create_style_property_map(main_thread, style);
    ensure_rare_core(main_thread, &element).attribute_style_map.set(map);
    map
}

/// The declarations of the style attribute of `element`, or none where it has none.
pub(crate) fn inline_style_declarations(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> Option<SharedDeclarationBlock> {
    let core = &element_prefix(&element).core;
    if let Some(style) = core.inline_style().get() {
        return Some(hooks::css_style_properties_declarations(main_thread, style));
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
        core.cpp_flags().set_is_intersection_observer_root();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_class_list(element: EntryNode<'_>) -> NonNull<c_void> {
    let (mut main_thread, element) = element.enter();
    class_list(&mut main_thread, element)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_inline_style(element: EntryNode<'_>) -> *mut c_void {
    let (mut main_thread, element) = element.enter();
    inline_style(&mut main_thread, element).map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_style(element: EntryNode<'_>) -> NonNull<c_void> {
    let (mut main_thread, element) = element.enter();
    style(&mut main_thread, element)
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
