/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Focusable areas, focus delegates, the focusing, unfocusing and focus update steps, the dialog and popover focusing
//! steps, and sequential focus navigation.
//! https://html.spec.whatwg.org/multipage/interaction.html#focus
//!
//! The navigables and pages the focus algorithms reach and the focus events they fire are C++, and reached through hooks.

use crate::dom::entry_node::EntryNode;
use core::cell::Cell;
use core::cell::OnceCell;
use core::ptr::NonNull;
use libsnapshot_rust::SnapshotInParts;

use libgc_api::Trace;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use crate::css::css_enums::{overflow, visibility};
use crate::css::state_invalidation::{
    invalidate_after_pseudo_class_state_change, push_focus_within_chain, record_focus_of_elements_that_have_the_focus,
};
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::dom::cssom_view::{document_element, host_of, layout_node};
use crate::dom::dispatch::{self, FocusEventAt, FocusEventType, retarget_node};
use crate::dom::document::{UpdateLayoutReason, is_active, is_fully_active, update_layout_if_needed_for_node};
use crate::dom::editability;
use crate::dom::element::as_element;
use crate::dom::element_core::ELEMENT_IS_INERT;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_BUTTON, INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_COLOR, INPUT_TYPE_STATE_FILE_UPLOAD,
    INPUT_TYPE_STATE_HIDDEN, INPUT_TYPE_STATE_IMAGE_BUTTON, INPUT_TYPE_STATE_RADIO_BUTTON,
    INPUT_TYPE_STATE_RESET_BUTTON, INPUT_TYPE_STATE_SUBMIT_BUTTON,
};
use crate::dom::element_steps::element_steps;
use crate::dom::element_visibility::{
    is_being_rendered, is_delegating_its_rendering_to_its_children, is_in_content_visibility_hidden_skipped_contents,
    update_style_for_rendering,
};
use crate::dom::event_listeners::has_event_listener_of_type_in;
use crate::dom::event_target::EventTargetRef;
use crate::dom::highlight_states::next_in_pre_order;
use crate::dom::hooks;
use crate::dom::hooks::FocusAction;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE;
use crate::dom::node_core::NodeMember;
use crate::dom::node_core::NodeType;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::queries::containing_shadow_root;
use crate::dom::queries::flat_tree_parent;
use crate::dom::queries::is_before;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::slots;
use crate::dom::slots::NodeListField;
use crate::dom::top_layer;
use crate::editing::document_editing;
use crate::editing::document_editing::host_outside_user_agent_shadow_trees;
use crate::html::body::body_element;
use crate::html::currently_focused_area::{focus_navigable_of, page_has_system_focus};
use crate::html::date_time_fields;
use crate::html::dialog;
use crate::html::form_controls::is_actually_disabled;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::html_canvas_element::is_being_used_as_relevant_canvas_fallback_content;
use crate::html::html_element::input_method_context_changed;
use crate::html::hyperlink;
use crate::html::image::area_has_rendered_associated_image;
use crate::html::inertness::{content_blocker_may_change_visibility, modal_dialogs};
use crate::html::input_state::{INPUT_FACT_HAS_DATE_PICKER, INPUT_FACT_HAS_SELECTABLE_TEXT, facts, type_state};
use crate::html::key_input::editing_host_focus_changed;
use crate::html::keyboard_scroll::invalidate_keyboard_scroll_state;
use crate::html::label;
use crate::html::microsyntaxes::parse_integer_units;
use crate::html::navigable::has_cross_origin_ancestor;
use crate::html::navigable::{LocalNavigableRef, NavigableRef, RawNavigableRef, RawNullableNavigableRef};
use crate::html::navigable_container::{
    active_document_of_content_navigable, container_of_node_navigable, content_navigable, is_top_level_document,
    node_navigable, top_level_document,
};
use crate::html::navigation_hooks;
use crate::html::popover;
use crate::html::presentational_hints::attribute;
use crate::html::radio_button_group::checked_element_in_group;
use crate::html::radio_button_group::push_radio_button_group_members;
use crate::html::radio_button_group::push_radio_button_group_members_in_any_order;
use crate::html::script::script_blocking_style_sheet_set_is_empty;
use crate::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, scroll_element_into_view};
use crate::html::summary;
use crate::painting::ffi::{layout_row_paintable_wheel_scrollable_axes, render_state_has_paintable_row};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::stage::script_calls;
use crate::svg;

// NB: What focus asks of C++, which DOM/Document.cpp and DOM/Element.cpp define.
unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Tells the accessibility tree of the page of `document` that the node with the ID has the focus.
    fn web_dom_document_accessibility_focus_changed(document: NonNull<NodeCell>, node_id: i64);
    fn web_html_document_allow_focus(document: RawNodeRef) -> bool;
    /// Makes `navigable` the focused navigable of the page of `root`, which another page of the tab chose.
    fn web_html_update_focused_navigable_of_page(root: RawNavigableRef, navigable: RawNullableNavigableRef);
}

script_calls! {
    /// Runs the steps for the focused area of `document` before it changes.
    fn web_dom_document_will_change_focused_area(document: NonNull<NodeCell>);
}

crate::stage::main_thread_ffi_entries!(without_host);

/// What causes a focus, as HTML::FocusTrigger numbers them.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTrigger {
    Click,
    Key,
    Script,
    Other,
}

impl libsnapshot_rust::field::AtRest for FocusTrigger {
    fn is_at_rest(&self) -> bool {
        *self == Self::Other
    }
}

/// Whether the focusing steps scroll the element they focus into view.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollIntoViewOnFocus {
    No,
    Yes,
}

/// What focus()'s focusVisible option asks of the focus indication of the element it focuses, if anything.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestedFocusVisibility {
    Unspecified,
    NotVisible,
    Visible,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-direction
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SequentialFocusDirection {
    Forward,
    Backward,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#selection-mechanism
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionMechanism {
    Dom,
    Sequential,
}

/// Whether `element`, an element, has an attribute whose qualified name is `name`.
fn has_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    let element = as_element(main_thread, element);
    attribute(element, name).is_some()
}

/// Whether `node` is an HTML element whose inert flag is set.
fn is_inert_html_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
        && node
            .element_core()
            .is_some_and(|core| core.flags() & ELEMENT_IS_INERT != 0)
}

/// Whether `node` is inert: an HTML element is inert where its inert flag is set, which takes the inert attributes of its
/// ancestors and a modal dialog that blocks the document into account. Any other node is inert where its nearest flat
/// tree ancestor that is an HTML element is, or, with none, where it is connected to a document blocked by a modal
/// dialog, as an unassigned slottable whose flat tree ends short of the document is.
pub(crate) fn is_inert(node: NodeRef) -> bool {
    if node.class_id().is_a(NodeClassId::HTMLElement) {
        return is_inert_html_element(node);
    }
    let mut current = flat_tree_parent(node);
    while let Some(node) = current {
        if node.class_id().is_a(NodeClassId::HTMLElement) {
            return is_inert_html_element(node);
        }
        if node.node_type() == NodeType::DOCUMENT_NODE {
            return dialog::document_is_blocked_by_a_modal_dialog(node);
        }
        current = flat_tree_parent(node);
    }
    node.parent().is_some() && node.is_connected() && dialog::document_is_blocked_by_a_modal_dialog(node.document())
}

/// Whether the shadow root of `element` delegates focus, for an element that is a shadow host.
fn shadow_root_delegating_focus(element: NodeRef) -> Option<NodeRef> {
    element
        .shadow_root()
        .filter(|shadow_root| slots::delegates_focus(*shadow_root))
}

/// Whether the DOM anchor of `node` is inert, as the focusing steps need it.
pub(crate) fn is_inert_for_focus(node: NodeRef) -> bool {
    // NB: For image map shapes, area_has_rendered_associated_image() checks the inertness of the associated image.
    if node.class_id().is_a(NodeClassId::HTMLAreaElement) {
        return false;
    }

    is_inert(node)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute
fn is_focusable_by_default(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // Modulo platform conventions, it is suggested that the following elements should be considered as focusable
    // areas and be sequentially focusable:

    // * a elements that have an href attribute
    if hyperlink::creates_a_hyperlink(main_thread, element) {
        return true;
    }

    // * button elements
    if element.class_id() == NodeClassId::HTMLButtonElement {
        // NB: An input's internal buttons leave focus with the input.
        return !containing_shadow_root(element)
            .filter(|root| root.is_user_agent_internal_shadow_root())
            .and_then(NodeRef::host)
            .is_some_and(|host| host.class_id() == NodeClassId::HTMLInputElement);
    }

    // * input elements whose type attribute are not in the Hidden state
    if element.class_id() == NodeClassId::HTMLInputElement {
        return type_state(element) != INPUT_TYPE_STATE_HIDDEN;
    }

    // * select elements
    // * textarea elements
    if matches!(
        element.class_id(),
        NodeClassId::HTMLSelectElement | NodeClassId::HTMLTextAreaElement
    ) {
        return true;
    }

    // * summary elements that are the first summary element child of a details element
    if element.class_id() == NodeClassId::HTMLSummaryElement && summary::is_summary_for_its_parent_details(element) {
        return true;
    }

    // FIXME: * Elements with a draggable attribute set, if that would enable the user agent to allow the user to begin
    //          drag operations for those elements without the use of a pointing device

    // * Editing hosts
    if editability::is_editing_host(main_thread, element) {
        return true;
    }

    // * Navigable containers
    if element.class_id().is_a(NodeClassId::NavigableContainer) {
        return true;
    }

    // NB: Ladybird also makes dialogs and media elements focusable by default.
    if matches!(
        element.class_id(),
        NodeClassId::HTMLDialogElement | NodeClassId::HTMLAudioElement | NodeClassId::HTMLVideoElement
    ) {
        return true;
    }

    element.class_id().is_a(NodeClassId::SVGElement) && svg::focus::is_focusable_by_default(main_thread, element)
}

/// Whether the element's tabindex value is non-null, or the element is determined by the user agent to be focusable.
fn has_tabindex_value_or_is_focusable_by_default(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    tabindex_value(main_thread, element).is_some() || is_focusable_by_default(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub(crate) fn is_focusable(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    if !element.is_element() {
        return false;
    }

    // The shapes of area elements in an image map associated with an img element that is being rendered and is
    // not inert.
    if element.class_id() == NodeClassId::HTMLAreaElement {
        // NB: We allow focus on shapes that create a hyperlink or have a tabindex value.
        return (hyperlink::creates_a_hyperlink(main_thread, element)
            || tabindex_value(main_thread, element).is_some())
            && area_has_rendered_associated_image(main_thread, element);
    }

    // https://svgwg.org/svg2-draft/interact.html#Focus
    // - any directly rendered element with a valid integer ‘tabindex’ attribute
    // NB: A never-rendered element and its descendants are never directly rendered.
    if element.class_id().is_a(NodeClassId::SVGElement)
        && document_element(element.document()) != Some(element)
        && svg::box_kinds::is_in_never_rendered_subtree(element.read(main_thread))
    {
        return false;
    }

    // Elements that meet all the following criteria:

    // * the element's tabindex value is non-null, or the element is determined by the user agent to be focusable;
    if !has_tabindex_value_or_is_focusable_by_default(main_thread, element) {
        return false;
    }

    // * the element is either not a shadow host, or has a shadow root whose delegates focus is false;
    if shadow_root_delegating_focus(element).is_some() {
        return false;
    }

    // * the element is not actually disabled;
    if is_actually_disabled(main_thread, element) {
        return false;
    }

    // * the element is not inert;
    if is_inert(element) {
        return false;
    }

    // * the element is either being rendered, delegating its rendering to its children, or being used as relevant
    //   canvas fallback content.
    if is_being_rendered(main_thread, element) || is_delegating_its_rendering_to_its_children(main_thread, element) {
        return is_visible_for_focus(main_thread, element);
    }

    is_being_used_as_relevant_canvas_fallback_content(main_thread, element)
        && update_style_for_rendering(main_thread, element)
        && !is_in_content_visibility_hidden_skipped_contents(main_thread, element)
        && is_visible_for_focus(main_thread, element)
}

/// Whether the viewport of `document` is a focusable area, which it is where the document has a browsing context and is
/// not inert.
fn has_focusable_viewport(document: NodeRef) -> bool {
    document.document_core().has_browsing_context() && !is_inert(document)
}

/// Whether a listener for blur or focusout events can run as they are dispatched at `element`: whether there is one on
/// its flat tree inclusive ancestors, its node document, or its relevant global object.
fn a_handler_may_read_style_during_blur(element: NodeRef) -> bool {
    let listens = |target: EventTargetRef| {
        has_event_listener_of_type_in(target, &[ak::fly_string_raw!("blur"), ak::fly_string_raw!("focusout")])
    };
    core::iter::successors(Some(element), |node| flat_tree_parent(*node)).any(|node| listens(node.into()))
        || listens(element.document().into())
        || element.relevant_window().is_some_and(listens)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#allow-focus-steps
fn allow_focus(target: NodeRef) -> bool {
    // SAFETY: The document is live.
    unsafe { web_html_document_allow_focus(target) }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub(crate) fn is_focusable_area(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> bool {
    // The viewport of a Document that has a non-null browsing context and is not inert.
    if node.is_document() {
        return has_focusable_viewport(node);
    }
    if !node.is_element() {
        return false;
    }

    if is_focusable(main_thread, node) {
        return true;
    }

    // OPTIMIZATION: An element that is not focusable in spite of its tabindex value or its kind is disabled, inert,
    //               not visible or not being rendered, and so is no focusable scrollable region either. This saves
    //               bringing its style up to date again, as for each focus() call on a hidden control.
    // NB: The shapes of an area element are focusable by the rendering of its image, not its own.
    if node.class_id() != NodeClassId::HTMLAreaElement
        && has_tabindex_value_or_is_focusable_by_default(main_thread, node)
    {
        return false;
    }
    is_focusable_scroll_container(main_thread, node)
}

/// Whether the element is focusable only as a scrollable region, with no tabindex value, and holds a suitable
/// sequentially focusable area, which keeps it out of sequential focus navigation.
///
/// NB: Platform conventions decide if a focusable area whose tabindex value is null is sequentially focusable. A
///     scrollable region is, but only where nothing in it is, so the keyboard can reach and scroll it without a stop
///     ahead of its content.
fn is_scroll_container_skipped_by_sequential_navigation(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    if tabindex_value(main_thread, element).is_some() || is_focusable(main_thread, element) {
        return false;
    }
    holds_sequential_stop(main_thread, element, element)
}

/// Whether `root` or anything in it, other than `scroller`, is a suitable sequentially focusable area or a scrollable
/// region. The nodes assigned to a slot count as the slot's contents, since that's where they're navigated, unless
/// `root` holds them anyway.
///
/// NB: A scrollable region inside counts without its own check: It's a stop itself unless something in it is one.
fn holds_sequential_stop(main_thread: &mut MayRunScript<'_>, root: NodeRef, scroller: NodeRef) -> bool {
    shadow_including_inclusive_descendants_until(root, &mut |descendant| {
        if !descendant.is_element() {
            return false;
        }
        if descendant != scroller
            && is_suitable_sequentially_focusable_area_or_scroll_container(main_thread, descendant)
        {
            return true;
        }
        descendant.class_id().is_a(NodeClassId::HTMLSlotElement)
            && (0..slots::assigned_node_count(descendant)).any(|index| {
                let slottable = slots::assigned_node(descendant, index);
                slottable.is_element()
                    && !slottable
                        .parent()
                        .is_some_and(|host| is_shadow_including_inclusive_descendant_of(host, root))
                    && holds_sequential_stop(main_thread, slottable, scroller)
            })
    })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#autofocus-delegate
fn autofocus_delegate(
    main_thread: &mut MayRunScript<'_>,
    focus_target: NodeRef,
    focus_trigger: FocusTrigger,
) -> Option<NodeRef> {
    // 1. For each descendant descendant of focus target, in tree order:
    let mut next = focus_target.first_child();
    while let Some(descendant) = next {
        next = descendant.next_in_subtree(focus_target);

        // 1. If descendant does not have an autofocus content attribute, then continue.
        if !descendant.is_element() || !has_attribute(main_thread, descendant, ak::fly_string_raw!("autofocus")) {
            continue;
        }

        // 2. Let focusable area be descendant, if descendant is a focusable area; otherwise let focusable area be the
        //    result of getting the focusable area for descendant given focus trigger.
        let focusable_area = if is_focusable_area(main_thread, descendant) {
            Some(descendant)
        } else {
            get_the_focusable_area(main_thread, descendant, focus_trigger)
        };

        // 3. If focusable area is null, then continue.
        let Some(focusable_area) = focusable_area else {
            continue;
        };

        // FIXME: 4. If focusable area is not click focusable and focus trigger is "click", then continue.

        // 5. Return focusable area.
        return Some(focusable_area);
    }

    // 2. Return null.
    None
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-delegate
pub(crate) fn focus_delegate(
    main_thread: &mut MayRunScript<'_>,
    focus_target: NodeRef,
    focus_trigger: FocusTrigger,
) -> Option<NodeRef> {
    let mut where_to_look = focus_target;

    // 1. If focusTarget is a shadow host and its shadow root's delegates focus is false, then return null.
    // 2. Let whereToLook be focusTarget.
    // 3. If whereToLook is a shadow host, then set whereToLook to whereToLook's shadow root.
    if let Some(shadow_root) = focus_target.shadow_root() {
        if !slots::delegates_focus(shadow_root) {
            return None;
        }
        where_to_look = shadow_root;
    }

    // 4. Let autofocusDelegate be the autofocus delegate for whereToLook given focusTrigger.
    // 5. If autofocusDelegate is not null, then return autofocusDelegate.
    if let Some(autofocus_delegate) = autofocus_delegate(main_thread, where_to_look, focus_trigger) {
        return Some(autofocus_delegate);
    }

    let focus_target_is_dialog = focus_target.class_id().is_a(NodeClassId::HTMLDialogElement);

    // 6. For each descendant of whereToLook's descendants, in tree order:
    let mut next = where_to_look.first_child();
    while let Some(descendant) = next {
        next = descendant.next_in_subtree(where_to_look);

        // 1. Let focusableArea be null.
        let mut focusable_area = None;

        // 2. If focusTarget is a dialog element and descendant is sequentially focusable, then set focusableArea to
        //    descendant.
        if focus_target_is_dialog {
            if is_sequentially_focusable(main_thread, descendant) {
                focusable_area = Some(descendant);
            }
        }
        // 3. Otherwise, if focusTarget is not a dialog and descendant is a focusable area, set focusableArea to
        //    descendant.
        else if is_focusable_area(main_thread, descendant) {
            focusable_area = Some(descendant);
        }

        // 4. Otherwise, set focusableArea to the result of getting the focusable area for descendant given
        //    focusTrigger.
        if focusable_area.is_none() {
            focusable_area = get_the_focusable_area(main_thread, descendant, focus_trigger);
        }

        // 5. If focusableArea is not null, then return focusableArea.
        if focusable_area.is_some() {
            return focusable_area;
        }
    }

    // 7. Return null.
    None
}

/// https://html.spec.whatwg.org/multipage/interaction.html#get-the-focusable-area
pub(crate) fn get_the_focusable_area(
    main_thread: &mut MayRunScript<'_>,
    focus_target: NodeRef,
    focus_trigger: FocusTrigger,
) -> Option<NodeRef> {
    // FIXME: Implement the rest of the get the focusable area algorithm.
    if !focus_target.is_element() {
        return None;
    }

    // If focus target is the document element of its Document, return the Document's viewport.
    let document = focus_target.document();
    if document_element(document) == Some(focus_target) && has_focusable_viewport(document) {
        return Some(document);
    }

    // If focus target is a navigable container with a non-null content navigable, return the
    // navigable container's content navigable's active document.
    if focus_target.class_id().is_a(NodeClassId::NavigableContainer)
        && !is_inert_for_focus(focus_target)
        && is_being_rendered(main_thread, focus_target)
        && is_visible_for_focus(main_thread, focus_target)
    {
        // NB: The active document of a navigable another process hosts is there; the focusing steps focus it through its
        //     container.
        if let Some(content_navigable) = content_navigable(focus_target) {
            return match content_navigable.as_local() {
                Some(content_navigable) => content_navigable.active_document(),
                None => Some(focus_target),
            };
        }
    }

    // If focus target is a shadow host whose shadow root's delegates focus is true:
    if shadow_root_delegating_focus(focus_target).is_some() {
        if is_inert_for_focus(focus_target) {
            return None;
        }

        // 1. Let focusedElement be the currently focused area of a top-level traversable's DOM anchor.
        // AD-HOC: Without system focus, that's null; take the area it would be with system focus instead, so the
        //         shadow host keeps the delegate that has focus (see the focusing steps' step 5).
        let focused_element = focus_root(document).and_then(NavigableRef::currently_or_otherwise_focused_area);
        if let Some(focused_element) = focused_element {
            // 2. If focus target is a shadow-including inclusive ancestor of focusedElement, then
            //    return focusedElement.
            if is_shadow_including_inclusive_descendant_of(focused_element, focus_target) {
                return Some(focused_element);
            }
        }

        // 3. Return the focus delegate for focus target given focus trigger.
        return focus_delegate(main_thread, focus_target, focus_trigger);
    }

    None
}

/// Steps 7 to 10 of the dialog focusing steps and the popover focusing steps, given `control`.
fn clear_autofocus_candidates_of_top_document(main_thread: &mut MainThread<'_>, control: NodeRef) {
    // 7. Let topDocument be control's node navigable's top-level traversable's active document.
    // 8. If control's node document's origin is not the same as the origin of topDocument, then return.
    // NB: A focus event handler can move control into a document without a navigable.
    let document = control.document();
    let Some(top_document) = top_level_document(document).filter(|top_document| {
        let origin = document.document_core().origin.get();
        origin.is_same_origin(&top_document.document_core().origin.get())
    }) else {
        return;
    };

    let focus = ensure_document_focus(main_thread, top_document);

    // 9. Empty topDocument's autofocus candidates.
    focus.autofocus_candidates.free();

    // 10. Set topDocument's autofocus processed flag to true.
    focus.autofocus_processed_flag.set(true);
}

/// Runs the focusing steps for `new_focus_target`, without a fallback target, focus trigger or options.
/// https://html.spec.whatwg.org/multipage/interaction.html#focusing-steps
pub(crate) fn run_focusing_steps_for(main_thread: &mut MayRunScript<'_>, new_focus_target: NodeRef) {
    run_focusing_steps(
        main_thread,
        Some(new_focus_target),
        None,
        FocusTrigger::Other,
        ScrollIntoViewOnFocus::Yes,
        RequestedFocusVisibility::Unspecified,
    );
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-focusing-steps
pub(crate) fn run_dialog_focusing_steps(main_thread: &mut MayRunScript<'_>, subject: NodeRef) {
    // 1. If the allow focus steps given subject's node document return false, then return.
    if !allow_focus(subject.document()) {
        return;
    }

    // 2. Let control be null
    // 3. If subject has the autofocus attribute, then set control to subject.
    // 4. If control is null, then set control to the focus delegate of subject.
    // 5. If control is null, then set control to subject.
    let control = if has_attribute(main_thread, subject, ak::fly_string_raw!("autofocus")) {
        subject
    } else {
        focus_delegate(main_thread, subject, FocusTrigger::Other).unwrap_or(subject)
    };

    // 6. Run the focusing steps for control.
    run_focusing_steps_for(main_thread, control);

    clear_autofocus_candidates_of_top_document(main_thread, control);
}

/// https://html.spec.whatwg.org/multipage/popover.html#popover-focusing-steps
pub(crate) fn run_popover_focusing_steps(main_thread: &mut MayRunScript<'_>, subject: NodeRef) {
    // 1. If the allow focus steps given subject's node document return false, then return.
    if !allow_focus(subject.document()) {
        return;
    }

    // 2. If subject is a dialog element, then run the dialog focusing steps given subject and return.
    if subject.class_id().is_a(NodeClassId::HTMLDialogElement) {
        run_dialog_focusing_steps(main_thread, subject);
        return;
    }

    // 3. If subject has the autofocus attribute, then let control be subject.
    // 4. Otherwise, let control be the autofocus delegate for subject given "other".
    let control = if has_attribute(main_thread, subject, ak::fly_string_raw!("autofocus")) {
        Some(subject)
    } else {
        autofocus_delegate(main_thread, subject, FocusTrigger::Other)
    };

    // 5. If control is null, then return.
    let Some(control) = control else {
        return;
    };

    // 6. Run the focusing steps given control.
    run_focusing_steps_for(main_thread, control);

    clear_autofocus_candidates_of_top_document(main_thread, control);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-navigation-scope-owner
fn is_focus_navigation_scope_owner(node: NodeRef) -> bool {
    // A node is a focus navigation scope owner if it is a Document, a shadow host, a slot, or an element which is the
    // popover trigger of an element in the popover showing state.
    match node.node_type() {
        NodeType::DOCUMENT_NODE => true,
        NodeType::ELEMENT_NODE => {
            node.shadow_root().is_some()
                || node.class_id().is_a(NodeClassId::HTMLSlotElement)
                || is_trigger_of_showing_popover(node)
        }
        _ => false,
    }
}

fn is_trigger_of_showing_popover(node: NodeRef) -> bool {
    let mut found = false;
    for_each_popover_owned_by_its_trigger(node, &mut |_| found = true);
    found
}

/// The popover trigger that is the associated focus navigation owner of `element`, if element is in the popover showing
/// state, and none of the steps before that one decide its owner.
/// https://html.spec.whatwg.org/multipage/interaction.html#associated-focus-navigation-owner
fn popover_trigger_owning(element: NodeRef) -> Option<NodeRef> {
    let trigger = popover_trigger_owning_ignoring_cycles(element)?;
    // INTEROP: Other engines ignore a trigger that is the popover or inside it, or inside a popover that such a trigger
    //          opened, since the popover would then be in no focus navigation scope reachable from the document.
    let mut current = Some(trigger);
    for _ in 0..top_layer::top_layer_len(element.document()) {
        let Some(node) = current else { break };
        let mut enclosing_popover = None;
        let mut ancestor = Some(node);
        let mut root = node;
        while let Some(candidate) = ancestor {
            if let Some(enclosing_trigger) = popover_trigger_owning_ignoring_cycles(candidate) {
                enclosing_popover = Some((candidate, enclosing_trigger));
                break;
            }
            root = candidate;
            ancestor = flat_tree_parent(candidate);
        }
        let Some((enclosing_popover, enclosing_trigger)) = enclosing_popover else {
            // NB: A trigger outside the flat tree, such as an unassigned child of a shadow host, is in no focus
            //     navigation scope reachable from the document either.
            if root.node_type() != NodeType::DOCUMENT_NODE {
                return None;
            }
            return Some(trigger);
        };
        if enclosing_popover == element {
            return None;
        }
        current = Some(enclosing_trigger);
    }
    // NB: The chain of triggers runs into a cycle that doesn't contain element. The popover stays in the scope of its
    //     tree, where it can still be reached.
    None
}

fn popover_trigger_owning_ignoring_cycles(element: NodeRef) -> Option<NodeRef> {
    let trigger = popover::trigger_of_showing_popover(element)?;
    // 1. If element's parent is null, then return null.
    let parent = element.parent()?;
    // 2. If element's parent is a shadow host, then return element's assigned slot.
    // 3. If element's parent is a shadow root, then return the parent's host.
    // 4. If element's parent is the document element, then return the parent's node document.
    if parent.shadow_root().is_some() || parent.is_shadow_root() || document_element(element.document()) == Some(parent)
    {
        return None;
    }
    // NB: A trigger in another document can't own an element of this one.
    if trigger.document() != element.document() {
        return None;
    }
    // 5. If element is in the popover showing state and has a popover trigger set, then return element's popover
    //    trigger.
    Some(trigger)
}

/// Calls `callback` with each element whose associated focus navigation owner is the popover trigger `trigger`, in the
/// order of the top layer, which holds every element in the popover showing state.
fn for_each_popover_owned_by_its_trigger(trigger: NodeRef, callback: &mut dyn FnMut(NodeRef)) {
    let document = trigger.document();
    for index in 0..top_layer::top_layer_len(document) {
        let element = top_layer::top_layer_element(document, index);
        if popover_trigger_owning(element) == Some(trigger) {
            callback(element);
        }
    }
}

/// NB: Appends the descendants of parent that have the same associated focus navigation owner as parent's children.
fn append_focus_navigation_scope_descendants(parent: NodeRef, scope: &mut RootedNodes<'_>) {
    let mut child = parent.first_child();
    while let Some(element) = child {
        child = element.next_sibling();
        if !element.is_element() {
            continue;
        }
        // NB: A popover whose associated focus navigation owner is its trigger belongs to the focus navigation scope of
        //     the trigger, with its descendants.
        if popover_trigger_owning(element).is_some() {
            continue;
        }
        scope.push(element);

        // NB: The associated focus navigation owner of a shadow host's child is its assigned slot.
        if element.shadow_root().is_some() {
            continue;
        }

        // INTEROP: A slot's fallback content belongs to the slot's own focus navigation scope; see
        //          focus_navigation_scope().
        if element.class_id().is_a(NodeClassId::HTMLSlotElement) {
            continue;
        }

        append_focus_navigation_scope_descendants(element, scope);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-navigation-scope
fn focus_navigation_scope(owner: NodeRef, scope: &mut RootedNodes<'_>) {
    // The contents of a given focus navigation scope owner owner's focus navigation scope are all elements whose
    // associated focus navigation owner is owner.
    // NB: We collect them in tree order by walking down from owner, instead of computing the associated focus
    //     navigation owner of every element.
    if owner.node_type() == NodeType::DOCUMENT_NODE {
        // NB: We treat the document element as being in its document's scope.
        if let Some(document_element) = document_element(owner) {
            scope.push(document_element);
            append_focus_navigation_scope_descendants(document_element, scope);
        }
        return;
    }

    if owner.class_id().is_a(NodeClassId::HTMLSlotElement) {
        // INTEROP: The spec puts a slot's fallback content in the focus navigation scope of the slot's shadow host,
        //          ordered by tabindex among the other elements of the shadow tree. Browsers instead put it in the
        //          slot's own scope, so it is navigated at the position of the slot, where it is rendered. We match
        //          them. The fallback content is only rendered while the slot has no assigned nodes.
        let assigned_node_count = slots::assigned_node_count(owner);
        if assigned_node_count == 0 {
            append_focus_navigation_scope_descendants(owner, scope);
        }

        for index in 0..assigned_node_count {
            let slottable = slots::assigned_node(owner, index);
            if !slottable.is_element() {
                continue;
            }
            scope.push(slottable);
            // NB: A shadow host or a slot owns the focus navigation scope of its own descendants.
            if slottable.shadow_root().is_none() && !slottable.class_id().is_a(NodeClassId::HTMLSlotElement) {
                append_focus_navigation_scope_descendants(slottable, scope);
            }
        }
    } else if let Some(shadow_root) = owner.shadow_root() {
        append_focus_navigation_scope_descendants(shadow_root, scope);
    }

    // NB: The popovers owner triggered are in its focus navigation scope, with their descendants. They come after the
    //     rest of the scope, so they follow their trigger, and in tree order among themselves.
    // NB: The top layer keeps the popovers alive, and nothing here can collect garbage.
    let mut popovers = Vec::new();
    for_each_popover_owned_by_its_trigger(owner, &mut |popover| popovers.push(popover));
    for index in 1..popovers.len() {
        let mut position = index;
        while position > 0 && is_before(popovers[position], popovers[position - 1]) {
            popovers.swap(position, position - 1);
            position -= 1;
        }
    }
    for popover in popovers {
        scope.push(popover);
        if popover.shadow_root().is_none() && !popover.class_id().is_a(NodeClassId::HTMLSlotElement) {
            append_focus_navigation_scope_descendants(popover, scope);
        }
    }
}

/// NB: Whether element is a focusable area, for the purposes of sequential focus navigation.
fn is_sequential_focus_navigation_focusable_area(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // INTEROP: A slot with a tabindex attribute is a focusable area in the spec, but browsers never focus a slot
    //          through sequential focus navigation. We match them.
    if element.class_id().is_a(NodeClassId::HTMLSlotElement) {
        return false;
    }
    is_focusable_area(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#tabindex-value
pub(crate) fn tabindex_value(main_thread: &MainThread<'_>, element: NodeRef) -> Option<i32> {
    let element = as_element(main_thread, element);
    parse_integer_units(attribute(element, ak::fly_string_raw!("tabindex"))?.units())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
fn is_focusable_scroll_container(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // The scrollable regions of elements that are being rendered and are not inert.
    if is_inert(element)
        || shadow_root_delegating_focus(element).is_some()
        || !update_style_for_rendering(main_thread, element)
    {
        return false;
    }

    // NB: An actually disabled element is no focusable area, not even as a scrollable region. Nor is a scroller in a
    //     form control's own shadow tree, since the control takes the focus for it.
    if is_actually_disabled(main_thread, element)
        || containing_shadow_root(element).is_some_and(|shadow_root| shadow_root.is_user_agent_internal_shadow_root())
    {
        return false;
    }

    // NB: Only a box whose overflow is auto or scroll can be scrolled by the user, so no other element needs layout.
    let is_user_scrollable = |value: u8| value == overflow::AUTO || value == overflow::SCROLL;
    if !as_element(main_thread, element).installed_style().is_some_and(|style| {
        let style = style.computed_values();
        is_user_scrollable(style.overflow_x()) || is_user_scrollable(style.overflow_y())
    }) {
        return false;
    }

    if is_in_content_visibility_hidden_skipped_contents(main_thread, element)
        || !is_visible_for_focus(main_thread, element)
    {
        return false;
    }

    update_layout_if_needed_for_node(
        main_thread,
        element,
        UpdateLayoutReason::ElementIsFocusableScrollContainer,
    );
    let Some(host) = host_of(main_thread, element) else {
        return false;
    };
    let Some(slot) = layout_node(main_thread, host, element).filter(|&slot| render_state_has_paintable_row(host, slot))
    else {
        return false;
    };
    let axes = layout_row_paintable_wheel_scrollable_axes(host, slot);
    axes.horizontal || axes.vertical
}

pub(crate) fn is_visible_for_focus(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // NB: Elements whose boxes are not visible cannot be focused.
    if !as_element(main_thread, element)
        .installed_style()
        .is_some_and(|style| style.computed_values().visibility() == visibility::VISIBLE)
    {
        return false;
    }

    // NB: A child navigable can have its own layout even when its container is hidden.
    container_of_node_navigable(element.document()).is_none_or(|container| {
        is_being_rendered(main_thread, container) && is_visible_for_focus(main_thread, container)
    })
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#element-has-the-focus
pub(crate) fn can_have_the_focus(element: NodeRef) -> bool {
    // * it is not itself a navigable container; and
    match element.class_id() {
        NodeClassId::HTMLFrameElement | NodeClassId::HTMLIFrameElement => false,
        NodeClassId::HTMLObjectElement | NodeClassId::HTMLEmbedElement => content_navigable(element).is_none(),
        _ => true,
    }
}

/// A focused object or embed can gain or lose its child navigable without a focus move. Publish the change while
/// it has no child navigable, when the element and its shadow hosts can match :focus.
pub(super) fn publish_container_focus(main_thread: &MainThread<'_>, container: NodeRef, focused: bool) {
    record_focus_of_elements_that_have_the_focus(container, focused);
    record_element_state_changed(
        container,
        StateFact::FocusVisible,
        focused && should_indicate_focus(main_thread, container),
    );
}

/// https://drafts.csswg.org/selectors/#indicate-focus
pub(crate) fn should_indicate_focus(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    if !can_have_the_focus(element) {
        return false;
    }

    let document = element.document();
    let focus = document_focus(document);

    // NB: When focus() moved focus with a focusVisible option, that option decides, ahead of every heuristic below.
    // https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
    if let Some(focus) = focus
        && focus.focus_visibility_request_target.get() == Some(element.pointer())
    {
        return focus.requested_focus_visibility.get();
    }

    // User agents can choose their own heuristics for when to indicate focus; however, the following (non-normative)
    // suggestions can be used as a starting point for when to indicate focus on the currently focused element:

    // FIXME: * If the user has expressed a preference (such as via a system preference or a browser setting) to always
    //   see a visible focus indicator, indicate focus regardless of any other factors. (Another option may be for the
    //   user agent to show its own focus indicator regardless of author styles.)

    // * If the element supports keyboard input (such as an input element, or any other element that would
    //   triggers a virtual keyboard to be shown on focus if a physical keyboard were not present), indicate focus.
    if element.class_id() == NodeClassId::HTMLTextAreaElement
        || editability::is_editable_or_editing_host(main_thread, element)
    {
        return true;
    }
    if element.class_id() == NodeClassId::HTMLInputElement
        && facts(type_state(element)) & (INPUT_FACT_HAS_SELECTABLE_TEXT | INPUT_FACT_HAS_DATE_PICKER) != 0
    {
        return true;
    }
    // INTEROP: A select element takes keyboard input to pick an option, and indicates focus when clicked.
    if element.class_id() == NodeClassId::HTMLSelectElement {
        return true;
    }

    let last_user_focus_was_by_pointer = focus.is_some_and(|focus| focus.last_user_focus_was_by_pointer.get());
    match last_focus_trigger(document) {
        // * If the user interacts with the page via keyboard or some other non-pointing device, indicate focus. (This
        //   means keyboard usage may change whether this pseudo-class matches even if it doesn’t affect :focus).
        FocusTrigger::Key => true,

        // * If the user interacts with the page via a pointing device (mouse, touchscreen, etc.) and the focused element
        //   does not support keyboard input, don’t indicate focus.
        // NB: Keyboard use while the element stays focused brings the indication back, per the suggestion above.
        FocusTrigger::Click => !last_user_focus_was_by_pointer,

        // * If the previously-focused element indicated focus, and a script causes focus to move elsewhere, indicate
        //   focus on the newly focused element.
        //   Conversely, if the previously-focused element did not indicate focus, and a script causes focus to move
        //   elsewhere, don’t indicate focus on the newly focused element.
        // AD-HOC: Focus that a script moves follows how the user last moved focus, rather than whether the previously-
        //         focused element indicated it: It isn't indicated if the user last moved focus with a pointing device
        //         and hasn't used the keyboard since, even when the element clicked was a text control that indicated
        //         focus. But focus that a script moves before the user has moved focus at all (while a page loads) is
        //         indicated. Focus that a closed dialog or a hidden popover gives back follows the same rule.
        FocusTrigger::Script => !last_user_focus_was_by_pointer,

        // FIXME: * If a newly-displayed element automatically gains focus (such as an action button in a freshly opened
        //   dialog), that element should indicate focus.
        FocusTrigger::Other => false,
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub(crate) fn tab_index(main_thread: &MainThread<'_>, element: NodeRef) -> i32 {
    // The tabIndex getter steps are:
    // 1. Let attribute be this's tabindex attribute.
    // 2. If attribute is not null:
    //    1. Let parsedValue be the result of integer parsing attribute's value.
    //    2. If parsedValue is not an error and is within the long range, then return parsedValue.
    if let Some(parsed_value) = tabindex_value(main_thread, element) {
        return parsed_value;
    }

    // 3. Return 0 if this is an a, area, button, frame, iframe, input, object, select, textarea, or SVG a element, or
    //    MathML a element, or is a summary element that is a summary for its parent details; otherwise −1.
    let class = element.class_id();
    let is_one_of = [
        NodeClassId::HTMLAnchorElement,
        NodeClassId::HTMLAreaElement,
        NodeClassId::HTMLButtonElement,
        NodeClassId::HTMLFrameElement,
        NodeClassId::HTMLIFrameElement,
        NodeClassId::HTMLInputElement,
        NodeClassId::HTMLObjectElement,
        NodeClassId::HTMLSelectElement,
        NodeClassId::HTMLTextAreaElement,
        NodeClassId::SVGAElement,
        NodeClassId::MathMLAnchorElement,
    ]
    .into_iter()
    .any(|id| class.is_a(id))
        || (class == NodeClassId::HTMLSummaryElement && summary::is_summary_for_its_parent_details(element));
    if is_one_of { 0 } else { -1 }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequentially-focusable
fn is_sequentially_focusable(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> bool {
    // NB: A focusable area is sequentially focusable unless its tabindex value is a negative integer.
    if !node.is_element() || !is_focusable_area(main_thread, node) {
        return false;
    }
    tabindex_value(main_thread, node).unwrap_or(0) >= 0
        && !is_scroll_container_skipped_by_sequential_navigation(main_thread, node)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#tabindex-ordered-focus-navigation-scope
fn tabindex_ordered_focus_navigation_scope(
    main_thread: &mut MayRunScript<'_>,
    owner: NodeRef,
    ordered: &mut RootedNodes<'_>,
) {
    // A tabindex-ordered focus navigation scope is a list of focusable areas and focus navigation scope owners.
    // Every focus navigation scope owner owner has tabindex-ordered focus navigation scope, whose contents are
    // determined as follows:
    // - It contains all elements in owner's focus navigation scope that are themselves focus navigation scope owners,
    //   except the elements whose tabindex value is a negative integer.
    // - It contains all of the focusable areas whose DOM anchor is an element in owner's focus navigation scope,
    //   except the focusable areas whose tabindex value is a negative integer.
    // The order within a tabindex-ordered focus navigation scope is determined by each element's tabindex value.
    // NB: Elements with a positive tabindex value come first, in increasing order of that value and then in tree
    //     order. The elements with a tabindex value of zero or null follow in tree order.
    with_rooted_nodes(main_thread, |main_thread, scope| {
        focus_navigation_scope(owner, scope);

        // NB: The items are the indices of the elements in the scope, which roots them.
        let mut positive_items: Vec<(i32, usize)> = Vec::new();
        let mut result: Vec<usize> = Vec::new();
        for index in 0..scope.len() {
            let element = scope.get(index);
            if !is_focus_navigation_scope_owner(element)
                && !is_sequential_focus_navigation_focusable_area(main_thread, element)
            {
                continue;
            }

            let tabindex = tabindex_value(main_thread, element).unwrap_or(0);
            if tabindex < 0 {
                continue;
            }

            if tabindex > 0 {
                positive_items.push((tabindex, index));
            } else {
                result.push(index);
            }
        }

        // NB: Elements with the same tabindex value stay in tree order.
        positive_items.sort_unstable();

        for (_, index) in positive_items {
            ordered.push(scope.get(index));
        }
        for index in result {
            ordered.push(scope.get(index));
        }
    });
}

/// https://html.spec.whatwg.org/multipage/interaction.html#flattened-tabindex-ordered-focus-navigation-scope
fn append_flattened_tabindex_ordered_focus_navigation_scope(
    main_thread: &mut MayRunScript<'_>,
    owner: NodeRef,
    result: &mut RootedNodes<'_>,
) {
    with_rooted_nodes(main_thread, |main_thread, ordered| {
        // 1. Let result be a clone of owner's tabindex-ordered focus navigation scope.
        tabindex_ordered_focus_navigation_scope(main_thread, owner, ordered);

        // 2. For each item of result:
        for index in 0..ordered.len() {
            let item = ordered.get(index);

            // 1. If item is not a focus navigation scope owner, then continue.
            if !is_focus_navigation_scope_owner(item) {
                result.push(item);
                continue;
            }

            // 2. If item is not a focusable area, then replace item with all of the items in item's flattened
            //    tabindex-ordered focus navigation scope.
            if !is_sequential_focus_navigation_focusable_area(main_thread, item) {
                append_flattened_tabindex_ordered_focus_navigation_scope(main_thread, item, result);
                continue;
            }

            // 3. Otherwise, insert the contents of item's flattened tabindex-ordered focus navigation scope after
            //    item.
            result.push(item);
            append_flattened_tabindex_ordered_focus_navigation_scope(main_thread, item, result);
        }
    });
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-order
fn sequential_focus_navigation_order(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    order: &mut RootedNodes<'_>,
) {
    // Each Document has a sequential focus navigation order, which orders some or all of the focusable areas in the
    // Document relative to each other. Its contents and ordering are given by the flattened tabindex-ordered focus
    // navigation scope of the Document.
    append_flattened_tabindex_ordered_focus_navigation_scope(main_thread, document, order);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#suitable-sequentially-focusable-area
fn is_suitable_sequentially_focusable_area(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    is_suitable_sequentially_focusable_area_or_scroll_container(main_thread, element)
        && !is_scroll_container_skipped_by_sequential_navigation(main_thread, element)
}

/// Whether `element` is a suitable sequentially focusable area, or a scrollable region that sequential focus
/// navigation passes over for what it holds.
fn is_suitable_sequentially_focusable_area_or_scroll_container(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
) -> bool {
    // A suitable sequentially focusable area is a focusable area whose DOM anchor is not inert and is sequentially
    // focusable.
    if is_inert(element) || !is_sequential_focus_navigation_focusable_area(main_thread, element) {
        return false;
    }
    tabindex_value(main_thread, element).unwrap_or(0) >= 0 && !is_passed_over_radio_button(main_thread, element)
}

/// Whether `element` is a radio button whose group sequential focus navigation stops at another member of.
/// AD-HOC: The spec makes every radio button its own stop. Instead, a group is one stop, as pages expect: its checked
///         member, or its first sequentially focusable member while none is checked.
fn is_passed_over_radio_button(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    if element.class_id() != NodeClassId::HTMLInputElement || type_state(element) != INPUT_TYPE_STATE_RADIO_BUTTON {
        return false;
    }
    if let Some(checked) = checked_element_in_group(main_thread, element)
        && is_sequentially_focusable(main_thread, checked)
    {
        return checked != element;
    }
    with_rooted_nodes(main_thread, |main_thread, members| {
        push_radio_button_group_members_in_any_order(main_thread, element, members);
        (0..members.len()).map(|index| members.get(index)).any(|member| {
            member != element
                && member.read(main_thread).is_preceding(element.read(main_thread))
                && is_sequentially_focusable(main_thread, member)
        })
    })
}

/// The member of the radio button group of `input`, a radio button, that the arrow keys move the focus to: the next
/// focusable member in tree order if `forward`, else the previous one, wrapping around at either end.
pub(crate) fn radio_button_group_neighbor(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    forward: bool,
) -> Option<NodeRef> {
    with_rooted_nodes(main_thread, |main_thread, members| {
        push_radio_button_group_members(main_thread, input, members);
        let count = members.len();
        let index = members.as_slice().iter().position(|member| *member == input)?;
        (1..count)
            .map(|step| {
                if forward {
                    (index + step) % count
                } else {
                    (index + count - step) % count
                }
            })
            .map(|index| members.get(index))
            .find(|member| is_focusable_area(main_thread, *member))
    })
}

/// Calls `callback` with each shadow-including inclusive descendant of `node`, in shadow-including tree order, until it
/// answers true, and answers whether it did.
pub(crate) fn shadow_including_inclusive_descendants_until(
    node: NodeRef,
    callback: &mut impl FnMut(NodeRef) -> bool,
) -> bool {
    if callback(node) {
        return true;
    }
    if let Some(shadow_root) = node.shadow_root()
        && shadow_including_inclusive_descendants_until(shadow_root, callback)
    {
        return true;
    }
    let mut child = node.first_child();
    while let Some(current) = child {
        if shadow_including_inclusive_descendants_until(current, callback) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-navigation-search-algorithm
///
/// NB: A starting point that is a navigable is given as its active document, with `starting_point_is_navigable` set.
pub(crate) fn sequential_navigation_search(
    main_thread: &mut MayRunScript<'_>,
    starting_point: NodeRef,
    starting_point_is_navigable: bool,
    direction: SequentialFocusDirection,
    selection_mechanism: SelectionMechanism,
) -> Option<NodeRef> {
    // 1. Pick the appropriate cell from the following table, and follow the instructions in that cell.
    //    The appropriate cell is the one that is from the column whose header describes direction and from the first
    //    row whose header describes starting point and selection mechanism.
    let mut candidate = None;

    if starting_point_is_navigable {
        // -> starting point is a navigable
        //    forward: Let candidate be the first suitable sequentially focusable area in starting point's active
        //             document, if any; or else null.
        //    backward: Let candidate be the last suitable sequentially focusable area in starting point's active
        //              document, if any; or else null.
        candidate = with_rooted_nodes(main_thread, |main_thread, order| {
            sequential_focus_navigation_order(main_thread, starting_point, order);
            match direction {
                SequentialFocusDirection::Forward => (0..order.len())
                    .map(|index| order.get(index))
                    .find(|element| is_suitable_sequentially_focusable_area(main_thread, *element)),
                SequentialFocusDirection::Backward => (0..order.len())
                    .rev()
                    .map(|index| order.get(index))
                    .find(|element| is_suitable_sequentially_focusable_area(main_thread, *element)),
            }
        });
    } else if selection_mechanism == SelectionMechanism::Dom {
        // -> selection mechanism is "DOM"
        //    forward: Let candidate be the suitable sequentially focusable area, that appears nearest after
        //             starting point in starting point's Document, in shadow-including tree order, if any; or
        //             else null.
        //    backward: Let candidate be the suitable sequentially focusable area, that appears nearest before
        //              starting point in starting point's Document, in shadow-including tree order, if any; or
        //              else null.
        let mut passed_starting_point = false;
        shadow_including_inclusive_descendants_until(starting_point.document(), &mut |descendant| {
            if descendant == starting_point {
                passed_starting_point = true;
                return direction == SequentialFocusDirection::Backward;
            }
            if !descendant.is_element() || !is_suitable_sequentially_focusable_area(main_thread, descendant) {
                return false;
            }
            if direction == SequentialFocusDirection::Backward {
                candidate = Some(descendant);
                return false;
            }
            if passed_starting_point {
                candidate = Some(descendant);
                return true;
            }
            false
        });
    } else {
        // -> selection mechanism is "sequential"
        //    forward: Let candidate be the first suitable sequentially focusable area after starting point, in
        //             starting point's Document's sequential focus navigation order, if any; or else null.
        //    backward: Let candidate be the last suitable sequentially focusable area before starting point, in
        //              starting point's Document's sequential focus navigation order, if any; or else null.
        candidate = with_rooted_nodes(main_thread, |main_thread, order| {
            sequential_focus_navigation_order(main_thread, starting_point.document(), order);
            let index = order
                .as_slice()
                .iter()
                .position(|element| *element == starting_point)
                .expect("the starting point is in its document's sequential focus navigation order");
            match direction {
                SequentialFocusDirection::Forward => (index + 1..order.len())
                    .map(|index| order.get(index))
                    .find(|element| is_suitable_sequentially_focusable_area(main_thread, *element)),
                SequentialFocusDirection::Backward => (0..index)
                    .rev()
                    .map(|index| order.get(index))
                    .find(|element| is_suitable_sequentially_focusable_area(main_thread, *element)),
            }
        });
    }

    // 2. If candidate is a navigable container with a non-null content navigable:
    // NB: The active document of a content navigable another process hosts is there. Focusing the container has that
    //     process carry on the search.
    if let Some(container) = candidate
        && container.class_id().is_a(NodeClassId::NavigableContainer)
        && let Some(active_document) = active_document_of_content_navigable(container)
    {
        // 1. Let recursive candidate be the result of running the sequential navigation search algorithm with
        //    candidate's content navigable, direction, and "sequential".
        let recursive_candidate = sequential_navigation_search(
            main_thread,
            active_document,
            true,
            direction,
            SelectionMechanism::Sequential,
        );

        // 2. If recursive candidate is null, then return the result of running the sequential navigation search
        //    algorithm with candidate, direction, and selection mechanism.
        // AD-HOC: We return candidate instead, so a content navigable with nothing to focus is a stop of its own: Its
        //         viewport gets the focus, so the user can still reach it from the keyboard, e.g. to scroll it.

        // 3. Otherwise, set candidate to recursive candidate.
        if recursive_candidate.is_some() {
            candidate = recursive_candidate;
        }
    }

    // 3. Return candidate.
    candidate
}

/// Whether `node` is in its node document's sequential focus navigation order.
pub(crate) fn is_in_sequential_focus_navigation_order(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> bool {
    with_rooted_nodes(main_thread, |main_thread, order| {
        sequential_focus_navigation_order(main_thread, node.document(), order);
        order.as_slice().contains(&node)
    })
}

/// The focused area of `document`, or none where its viewport is focused.
/// https://html.spec.whatwg.org/multipage/interaction.html#focused-area-of-the-document
#[inline(always)]
pub(crate) fn focused_area(document: NodeRef) -> Option<NodeRef> {
    document.document_core().focused_area()
}

/// The active element of `document_or_shadow_root`.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-documentorshadowroot-activeelement
pub(crate) fn active_element(document_or_shadow_root: NodeRef) -> Option<NodeRef> {
    let document = document_or_shadow_root.document();

    // 1. Let candidate be this's node document's focused area's DOM anchor.
    // AD-HOC: null focused_area indicates "viewport focus".
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // If the focusable area is the viewport of a Document that has a non-null browsing context and is not inert then
    // the DOM anchor is the document for which the viewport was created.
    // AD-HOC: The document stays the candidate where it has no browsing context or is inert, so that its activeElement
    //         is its body element then as well.
    let candidate = focused_area(document).unwrap_or(document);

    // 2. Set candidate to the result of retargeting candidate against this.
    let candidate = retarget_node(candidate, document_or_shadow_root);

    // 3. If candidate's root is not this, then return null.
    if candidate.root() != document_or_shadow_root {
        return None;
    }

    // 4. If candidate is not a Document object, then return candidate.
    if candidate.node_type() != NodeType::DOCUMENT_NODE {
        return Some(candidate);
    }

    // 5. If candidate has a body element, then return that body element.
    // 6. If candidate's document element is non-null, then return that document element.
    // 7. Return null.
    // INTEROP: Other browsers return null for an HTML document without a body element, rather than its document
    //          element, and most of them do so for every other document too.
    body_element(candidate)
}

/// What a document keeps of focus besides its focused area.
#[derive(SnapshotInParts)]
struct DocumentFocus {
    /// Whether the focused area of the document is a navigable container that was focused itself rather than through
    /// focus in its contents.
    #[snapshot(refused = "an element that had the focus")]
    focused_container_has_explicit_focus: Cell<bool>,
    #[snapshot(waits_for = "an element that loses the focus")]
    blurring_for_navigable_change: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/interaction.html#autofocus-processed-flag
    #[snapshot(refused = "an element that got the focus as the page loaded")]
    autofocus_processed_flag: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/interaction.html#autofocus-candidates
    #[snapshot(waits_for = "an element that gets the focus as the page loads")]
    autofocus_candidates: NodeListField,
    /// What last moved focus in the document.
    #[snapshot(refused = "an element that had the focus")]
    last_focus_trigger: Cell<FocusTrigger>,
    /// Whether the user last moved focus with a pointing device and hasn't used the keyboard since.
    #[snapshot(refused = "an element that had the focus")]
    last_user_focus_was_by_pointer: Cell<bool>,
    /// The element that the last focus move focused, if that was a focus() call with a focusVisible option.
    #[snapshot(refused = "an element that had the focus")]
    focus_visibility_request_target: NodeMember,
    /// The focusVisible option of that focus() call.
    #[snapshot(refused = "an element that had the focus")]
    requested_focus_visibility: Cell<bool>,
}

impl Default for DocumentFocus {
    fn default() -> Self {
        Self {
            focused_container_has_explicit_focus: Cell::new(false),
            blurring_for_navigable_change: Cell::new(false),
            autofocus_processed_flag: Cell::new(false),
            autofocus_candidates: NodeListField::new(),
            last_focus_trigger: Cell::new(FocusTrigger::Other),
            last_user_focus_was_by_pointer: Cell::new(false),
            focus_visibility_request_target: NodeMember::null(),
            requested_focus_visibility: Cell::new(false),
        }
    }
}

impl Drop for DocumentFocus {
    fn drop(&mut self) {
        self.autofocus_candidates.free();
    }
}

/// The field of the rare extras of a document that holds its DocumentFocus, once it has one.
#[derive(Default, SnapshotInParts)]
pub(crate) struct DocumentFocusField(#[snapshot(in_parts)] OnceCell<Box<DocumentFocus>>);

// SAFETY: Visits the elements of the list and the element of the request in place, in memory that the document owns,
//         which only the algorithms here grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for DocumentFocusField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(focus) = self.0.get() {
            focus.autofocus_candidates.trace(visitor);
            // SAFETY: See above.
            unsafe { visitor.visit_owned_slots(&focus.focus_visibility_request_target) };
        }
    }
}

fn document_focus<'a>(document: NodeRef) -> Option<&'a DocumentFocus> {
    rare_extras(document)?
        .rarer()?
        .document_focus
        .0
        .get()
        .map(|focus| &**focus)
}

fn ensure_document_focus<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DocumentFocus {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .document_focus
        .0
        .get_or_init(Box::default)
}

/// Whether the focused area of `document` is a navigable container that was focused itself rather than through focus in
/// its contents.
fn focused_container_has_explicit_focus(document: NodeRef) -> bool {
    document_focus(document).is_some_and(|focus| focus.focused_container_has_explicit_focus.get())
}

fn set_focused_container_has_explicit_focus(main_thread: &mut MainThread<'_>, document: NodeRef, value: bool) {
    if value || focused_container_has_explicit_focus(document) {
        ensure_document_focus(main_thread, document)
            .focused_container_has_explicit_focus
            .set(value);
    }
}

/// What last moved focus in `document`.
pub(super) fn last_focus_trigger(document: NodeRef) -> FocusTrigger {
    document_focus(document).map_or(FocusTrigger::Other, |focus| focus.last_focus_trigger.get())
}

/// Remembers how focus moves to `new_focus_target`, which decides whether its document indicates focus.
fn record_focus_trigger(
    main_thread: &mut MainThread<'_>,
    new_focus_target: NodeRef,
    focus_trigger: FocusTrigger,
    focus_visible: RequestedFocusVisibility,
) {
    let focus = ensure_document_focus(main_thread, new_focus_target.document());
    focus.last_focus_trigger.set(focus_trigger);
    focus
        .focus_visibility_request_target
        .set((focus_visible != RequestedFocusVisibility::Unspecified).then(|| new_focus_target.pointer()));
    focus
        .requested_focus_visibility
        .set(focus_visible == RequestedFocusVisibility::Visible);
    if matches!(focus_trigger, FocusTrigger::Click | FocusTrigger::Key) {
        focus
            .last_user_focus_was_by_pointer
            .set(focus_trigger == FocusTrigger::Click);
    }
}

/// Notes keyboard use in `document`, which can change whether the focused element matches :focus-visible.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_note_keyboard_interaction(document: EntryNode<'_>) {
    let (main_thread, document) = document.enter();
    let Some(focus) = document_focus(document).filter(|focus| focus.last_user_focus_was_by_pointer.get()) else {
        return;
    };
    let focused_element = focused_area(document).filter(|area| area.is_element());
    let indicated_focus = focused_element.is_some_and(|element| should_indicate_focus(&main_thread, element));
    focus.last_user_focus_was_by_pointer.set(false);
    if let Some(focused_element) = focused_element
        && should_indicate_focus(&main_thread, focused_element) != indicated_focus
    {
        record_element_state_changed(focused_element, StateFact::FocusVisible, !indicated_focus);
    }
}

/// What a change of the focused area of a document is for an element.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusChange {
    Received,
    Lost,
}

/// Runs the steps for `element` as it becomes the focused area of its document, or stops being it.
fn run_focus_change_steps(main_thread: &mut MayRunScript<'_>, element: NodeRef, change: FocusChange) {
    match element_steps(element.class_id()).focus_change_steps {
        Some(focus_change_steps) => focus_change_steps(main_thread, element, change),
        None => editing_host_focus_changed(main_thread, element, change),
    }
}

/// Publishes whether the nodes of the shadow tree of `area`, where that is a text control, sit in the focused text
/// control. Both sides of a change of the focused area republish it.
fn publish_focused_text_control_nodes(main_thread: &MainThread<'_>, area: Option<NodeRef>, is_focused: bool) {
    let Some(shadow_root) = area
        .filter(|area| {
            matches!(
                area.class_id(),
                NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
            )
        })
        .and_then(NodeRef::shadow_root)
        .filter(|shadow_root| shadow_root.is_user_agent_internal_shadow_root())
    else {
        return;
    };
    let mut current = Some(shadow_root);
    while let Some(node) = current {
        publish_is_in_focused_text_control(main_thread, node, is_focused);
        current = next_in_pre_order(node, shadow_root);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#has-focus-steps
pub(crate) fn has_focus(target: NodeRef) -> bool {
    // 1. If target's node navigable is null, then return false.
    let Some(navigable) = node_navigable(target) else {
        return false;
    };

    // 2. If target's node navigable's top-level traversable does not have system focus, then return false.
    if !page_has_system_focus(target) {
        return false;
    }

    // NB: The active document of a navigable another process hosts is there, and so is its focused area. The currently
    //     focused area this page holds below that navigable stands for the rest of the walk: target is on it if the
    //     area is in target, or in a document below target's node navigable.
    let walk_reaches_target_below = |remote_navigable: NavigableRef| {
        let Some(focused_area) = remote_navigable.currently_focused_area_shown_by_focused_navigable() else {
            return false;
        };
        let focused_document = focused_area.document();
        focused_document == target
            || node_navigable(focused_document)
                .is_some_and(|focused_navigable| navigable.is_ancestor_of(*focused_navigable))
    };

    // 3. Let candidate be target's node navigable's top-level traversable's active document.
    let top_level_traversable = navigable.top_level_traversable();
    let Some(local_top_level_traversable) = top_level_traversable.as_local() else {
        return walk_reaches_target_below(top_level_traversable);
    };
    let mut candidate = local_top_level_traversable.active_document();

    // 4. While true:
    while let Some(document) = candidate {
        // 1. If candidate is target, then return true.
        if document == target {
            return true;
        }

        // 2. If the focused area of candidate is a navigable container with a non-null content navigable, then set
        //    candidate to the active document of that navigable container's content navigable.
        if let Some(content_navigable) = focused_area(document)
            .filter(|area| area.class_id().is_a(NodeClassId::NavigableContainer))
            .and_then(content_navigable)
        {
            let Some(local_navigable) = content_navigable.as_local() else {
                return walk_reaches_target_below(content_navigable);
            };
            candidate = local_navigable.active_document();
            continue;
        }

        // 3. Otherwise, return false.
        return false;
    }

    false
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_document_has_focus(document: EntryNode<'_>) -> bool {
    let (_main_thread, document) = document.enter();
    has_focus(document)
}

/// The top-level traversable whose currently focused area the focus algorithms compare against for `document`.
fn focus_root(document: NodeRef) -> Option<NavigableRef> {
    if !document.document_core().has_browsing_context() {
        return None;
    }
    Some(node_navigable(document)?.top_level_traversable())
}

/// Unsets the focused area of `document`, which has just left its tree. The steps for its loss of the focus are owed.
pub(crate) fn unset_focused_area_as_it_is_removed(tree: &mut TreeChange<'_, '_>, document: NodeRef) {
    let Some(removed_area) = focused_area(document) else {
        return;
    };
    if removed_area.is_element() {
        // NB: Removal discards what the user changed. Script can insert the element again before the owed steps run, so
        //     they can't tell that it was removed.
        match removed_area.class_id() {
            NodeClassId::HTMLInputElement => {
                crate::html::input_interaction::set_has_uncommitted_changes(removed_area, false);
            }
            NodeClassId::HTMLTextAreaElement => crate::html::html_text_area_element::discard_user_edit(removed_area),
            _ => {}
        }
        tree.owe(
            |main_thread, element| {
                // NB: Script can have given the element the focus again, once it was back in a tree.
                if focused_area(element.document()) != Some(element) {
                    run_focus_change_steps(main_thread, element, FocusChange::Lost);
                }
            },
            removed_area,
        );
    }
    change_focused_area(tree, document, Some(removed_area), None, true);
    tree.owe(
        |main_thread, document| {
            // SAFETY: The document is live.
            unsafe { web_dom_document_will_change_focused_area(main_thread, document.cell().into()) };
            focused_area_changed(main_thread, document);
        },
        document,
    );
}

fn change_focused_area(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    old_focused_area: Option<NodeRef>,
    focused_area: Option<NodeRef>,
    invalidate_focus_pseudo_classes: bool,
) {
    invalidate_keyboard_scroll_state(document);
    if invalidate_focus_pseudo_classes {
        for fact in [StateFact::Focus, StateFact::FocusWithin, StateFact::FocusVisible] {
            invalidate_after_pseudo_class_state_change(main_thread, fact, old_focused_area, focused_area);
        }
    }

    document.document_core().set_focused_area(focused_area);
    crate::dom::element_visibility::update_relevance_to_the_user_around(
        main_thread,
        document,
        old_focused_area.into_iter().chain(focused_area),
    );
    if let Some(editing) = crate::editing::document_editing::editing_of(&document) {
        editing.focused_control_selection_set_by_script.set(false);
    }
    set_focused_container_has_explicit_focus(main_thread, document, false);
    publish_focused_text_control_nodes(main_thread, old_focused_area, false);
    publish_focused_text_control_nodes(main_thread, focused_area, true);

    // NB: The selection of the text control that has the focus is highlighted.
    document
        .document_core()
        .add_highlight_flags(DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE);
}

/// Designates `focused_area`, or the viewport where it is none, as the focused area of `document`.
pub(crate) fn set_focused_area(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    focused_area: Option<NodeRef>,
    invalidate_focus_pseudo_classes: bool,
) {
    let old_focused_area = self::focused_area(document);
    if old_focused_area == focused_area {
        return;
    }

    // SAFETY: The document is live.
    unsafe { web_dom_document_will_change_focused_area(main_thread, document.cell().into()) };
    if focused_area.is_some() {
        document
            .document_core()
            .set_sequential_focus_navigation_starting_point(None);
    }

    if let Some(old_focused_area) = old_focused_area.filter(|area| area.is_element()) {
        run_focus_change_steps(main_thread, old_focused_area, FocusChange::Lost);
    }

    change_focused_area(
        main_thread,
        document,
        old_focused_area,
        focused_area,
        invalidate_focus_pseudo_classes,
    );
    if let Some(focused_element) = focused_area.filter(|area| area.is_element()) {
        run_focus_change_steps(main_thread, focused_element, FocusChange::Received);
    }
    focused_area_changed(main_thread, document);
}

/// Runs the steps for the focused area of `document` once it changed.
fn focused_area_changed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    document.document_core().reset_cursor_blink_cycle();
    request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
    report_accessibility_focus(main_thread, document);
    document_editing::did_focus(main_thread, document, focused_area(document));
    if node_navigable(document).is_some() {
        input_method_context_changed(document);
    }
}

fn report_accessibility_focus(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // Tell the accessibility tree which node has the focus — once an assistive technology reads the tree. The first
    // tree it gets already marks the focused node (AccessibilityNodeData::is_focused), so staying quiet until then
    // loses nothing. Gecko, WebKit, and Blink also skip this until an assistive technology turns accessibility on:
    // nsFocusManager::FireFocusOrBlurEvent() checks GetAccService(), Document::setFocusedElement() checks
    // existingAXObjectCache(), and Document::NotifyFocusedElementChanged() checks ExistingAXObjectCache().
    if !document.document_core().accessibility_interested() {
        return;
    }

    // The node with the focus is the focused element while an element has it (or the host of a user agent shadow root
    // it's in, since the tree leaves those out), and the document element — the tree's root — once nothing does.
    // activeElement falls back to body then, but body isn't focused; Gecko, WebKit, and Blink all put the focus on the
    // document instead (FocusManager::FocusedDOMNode(), AXObjectCache::focusedObjectForPage(), AXObjectCacheImpl::
    // FocusedNode()), and the bridges hand the AT the document root when no node is focused.
    let focused_node = match focused_area(document).filter(|area| area.is_element()) {
        Some(area) => Some(host_outside_user_agent_shadow_trees(area)),
        None => document_element(document),
    };
    // Only the top-level traversable's active document reports: the accessibility tree is built from that document
    // alone (it doesn't descend into iframes yet), so a same-process iframe document's focused element — or its
    // root, once nothing in it is focused — would name a node the tree doesn't have, and the bridges would drop the
    // focus altogether. Focus moving into an iframe reports the iframe element instead, which the focus update steps
    // focus in the top-level document in the same pass. Gecko (FocusManager::FocusedDOMNode()) and WebKit
    // (AXObjectCache::focusedObjectForPage() asks the focused frame) report the innermost focused node, since their
    // trees include the child documents; Blink gives each document its own AXObjectCacheImpl, and the browser
    // stitches the iframe's tree under the iframe element.
    if let Some(focused_node) = focused_node
        && is_top_level_document(document)
        && is_active(document)
    {
        let node_id = unique_id(main_thread, focused_node);
        // SAFETY: The document is live.
        unsafe { web_dom_document_accessibility_focus_changed(document.cell().into(), node_id) };
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#register-an-autofocus-candidate
pub(super) fn register_an_autofocus_candidate(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // FIXME: 1. If the user has indicated (for example, by starting to type in a form control) that they do not
    //           wish focus to be changed, then optionally return.

    // 2. Let target be element's node document.
    let target = element.document();

    // 3. If target is not fully active, then return.
    if !is_fully_active(target) {
        return;
    }

    // 4. If target's active sandboxing flag set has the sandboxed automatic features browsing context flag, then
    //    return.
    if target
        .document_core()
        .active_sandboxing_flag_set()
        .contains(SandboxingFlagSet::SANDBOXED_AUTOMATIC_FEATURES)
    {
        return;
    }

    // 5. If the allow focus steps given target return false, then return.
    if !allow_focus(target) {
        return;
    }

    // AD-HOC: An element in a document with a cross-origin ancestor does not become an autofocus candidate.
    if has_cross_origin_ancestor(target) {
        return;
    }

    // 6. Let topDocument be target's node navigable's top-level traversable's active document.
    // FIXME: The candidates of a top-level document hosted by another process are kept there. Only an element same
    //        origin with that document is flushed, which a document isolated from it never is, save for a
    //        same-origin document under a cross-site one.
    let Some(top_document) = top_level_document(target) else {
        return;
    };

    // 7. If topDocument's autofocus processed flag is false, then remove element from topDocument's autofocus
    //    candidates, and append element to topDocument's autofocus candidates.
    let focus = ensure_document_focus(main_thread, top_document);
    if !focus.autofocus_processed_flag.get() {
        let candidates = &focus.autofocus_candidates;
        if let Some(index) = candidates.position(element) {
            candidates.remove(index);
        }
        candidates.push(element);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#flush-autofocus-candidates
pub(crate) fn flush_autofocus_candidates(main_thread: &mut MayRunScript<'_>, top_document: NodeRef) {
    // NB: A document that never had an autofocus candidate has an empty list of them.
    let Some(focus) = document_focus(top_document) else {
        return;
    };

    // 1. If topDocument's autofocus processed flag is true, then return.
    if focus.autofocus_processed_flag.get() {
        return;
    }

    // 2. Let candidates be topDocument's autofocus candidates.
    let candidates = &focus.autofocus_candidates;

    // 3. If candidates is empty, then return.
    if candidates.is_empty() {
        return;
    }

    // 4. If topDocument's focused area is not topDocument itself, or topDocument has non-null target element, then:
    if focused_area(top_document).is_some_and(|area| area != top_document)
        || top_document.document_core().target_element().is_some()
    {
        // 1. Empty candidates.
        candidates.free();

        // 2. Set topDocument's autofocus processed flag to true.
        focus.autofocus_processed_flag.set(true);

        // 3. Return.
        return;
    }

    // 5. While candidates is not empty:
    while !candidates.is_empty() {
        // 1. Let element be candidates[0].
        let element = candidates.get(0);

        // 2. Let doc be element's node document.
        let doc = element.document();

        // 3. If doc is not fully active, then remove element from candidates, and continue.
        if !is_fully_active(doc) {
            candidates.remove(0);
            continue;
        }

        // 4. If doc's node navigable's top-level traversable is not the same as topDocument's node navigable, then
        //    remove element from candidates, and continue.
        let navigable = node_navigable(doc).expect("a fully active document has a node navigable");
        if Some(navigable.top_level_traversable()) != node_navigable(top_document).map(|navigable| *navigable) {
            candidates.remove(0);
            continue;
        }

        // 5. If doc's script-blocking style sheet set is not empty, then return.
        if !script_blocking_style_sheet_set_is_empty(doc) {
            return;
        }

        // 6. Remove element from candidates.
        candidates.remove(0);

        // 7. Let inclusiveAncestorDocuments be a list consisting of the active document of doc's inclusive ancestor
        //    navigables.
        // 8. If any Document in inclusiveAncestorDocuments has non-null target element, then continue.
        // FIXME: This process does not know whether a document that another process hosts has a target element.
        if navigable
            .inclusive_ancestors()
            .filter_map(|navigable| navigable.as_local()?.active_document())
            .any(|document| document.document_core().target_element().is_some())
        {
            continue;
        }

        // 9. Let target be element.
        // FIXME: 10. If target is not a focusable area, then set target to the result of getting the
        //            focusable area for target.
        // AD-HOC: We don't implement "get the focusable area" so for now, treat unconnected and non-focusable elements
        //         as having no focusable area.
        let target = (element.is_connected() && is_focusable(main_thread, element)).then_some(element);

        // 11. If target is not null, then:
        if let Some(target) = target {
            // 1. Empty candidates.
            candidates.free();

            // 2. Set topDocument's autofocus processed flag to true.
            focus.autofocus_processed_flag.set(true);

            // 3. Run the focusing steps for target.
            run_focusing_steps_for(main_thread, target);
        }
    }
}

pub(crate) fn set_focus_changed_during_ongoing_navigation(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    value: bool,
) {
    (navigation_hooks::hooks(main_thread).set_focus_changed_during_ongoing_navigation)(node.cell(), value);
}

/// An element or a Window object, which focus events are fired at.
#[derive(Clone, Copy)]
enum FocusEventTarget {
    Element(NodeRef),
    /// The relevant global object of the document.
    WindowOf(NodeRef),
}

/// https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
fn fire_a_focus_event(
    main_thread: &mut MayRunScript<'_>,
    target: FocusEventTarget,
    related_target: Option<NodeRef>,
    event: FocusEventType,
) {
    // To fire a focus event named e at an element or a Window object target given a related target relatedTarget:
    // 1. Let view be target if target is a Window object; otherwise target's node document's relevant global object.
    // 2. Fire an event named e at target, using FocusEvent, with the relatedTarget attribute initialized to
    //    relatedTarget, the view attribute initialized to view, and the composed flag set.
    // NB: The Rust bindings create the event in the realm of view.
    let (node, at) = match target {
        FocusEventTarget::Element(element) => (element, FocusEventAt::Node),
        FocusEventTarget::WindowOf(document) => (document, FocusEventAt::RelevantGlobalObject),
    };
    dispatch::fire_focus_event(main_thread, node, at, event, related_target);
}

/// Fires the focus and focusin events, or the blur and focusout events, at the focused element of `document`, and at
/// its relevant global object, as the page of `document` gains or loses system focus.
pub(crate) fn dispatch_system_focus_events(main_thread: &mut MayRunScript<'_>, document: NodeRef, has_focus: bool) {
    let (event_type, bubbling_event_type) = match has_focus {
        true => (FocusEventType::Focus, FocusEventType::Focusin),
        false => (FocusEventType::Blur, FocusEventType::Focusout),
    };

    with_rooted_nodes(main_thread, |main_thread, pins| {
        let element = focused_area(document).filter(|area| area.is_element());
        if let Some(element) = element {
            pins.push(element);
        }

        let dispatch_element_events = |main_thread: &mut MayRunScript<'_>| {
            let Some(element) = element else {
                return;
            };
            if focused_area(document) != Some(element) {
                return;
            }

            fire_a_focus_event(main_thread, FocusEventTarget::Element(element), None, event_type);

            if focused_area(document) == Some(element) && page_has_system_focus(document) == has_focus {
                fire_a_focus_event(
                    main_thread,
                    FocusEventTarget::Element(element),
                    None,
                    bubbling_event_type,
                );
            }
        };

        if !has_focus {
            dispatch_element_events(main_thread);
        }

        if page_has_system_focus(document) != has_focus {
            return;
        }

        fire_a_focus_event(main_thread, FocusEventTarget::WindowOf(document), None, event_type);

        if has_focus
            && page_has_system_focus(document)
            && node_navigable(document)
                .is_some_and(|navigable| navigable.is_focused_navigable_with_active_document(document))
        {
            dispatch_element_events(main_thread);
        }
    });
}

fn designate_document_viewport_as_focused_area(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if focused_area(document).is_none() {
        return;
    }

    set_focus_changed_during_ongoing_navigation(main_thread, document, true);

    // AD-HOC: null focused_area indicates "viewport focus".
    set_focused_area(main_thread, document, None, true);
}

fn container_has_explicit_focus(container: Option<NodeRef>) -> bool {
    let Some(container) = container else {
        return false;
    };
    let document = container.document();
    focused_area(document) == Some(container) && focused_container_has_explicit_focus(document)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-chain
pub(crate) fn focus_chain(subject: Option<NodeRef>, output: &mut RootedNodes<'_>) {
    // FIXME: Move this somewhere more spec-friendly.
    let Some(subject) = subject else {
        return;
    };

    // 1. Let output be an empty list.
    // NB: The caller gives an empty list.

    // 2. Let currentObject be subject.
    let mut current_object = subject;

    // 3. While true:
    loop {
        // 1. Append currentObject to output.
        output.push(current_object);

        // FIXME: 2. If currentObject is an area element's shape, then append that area element to output.

        // FIXME:    Otherwise, if currentObject's DOM anchor is an element that is not currentObject itself, then append currentObject's DOM anchor to output.

        // FIXME: Everything below needs work. The conditions are not entirely right.
        if current_object.node_type() != NodeType::DOCUMENT_NODE {
            // 3. If currentObject is a focusable area, then set currentObject to currentObject's DOM anchor's node document.
            current_object = current_object.document();
            continue;
        }

        // Otherwise, if currentObject is a Document whose node navigable's parent is non-null, then set currentObject to currentObject's node navigable's parent.
        // Otherwise, break.
        // NB: A container in another process ends the part of the chain this process holds.
        let Some(container) = container_of_node_navigable(current_object) else {
            break;
        };
        current_object = container;
    }

    // 4. Return output.
}

/// The CSS focus state of the old focused area that the focus update steps keep pending, see run_focus_update_steps().
struct FocusTransition<'list, 'nodes> {
    source: Option<NodeRef>,
    source_indicated_focus: bool,
    state_published_for_blur_handlers: bool,
    /// The elements whose :focus-within the focus of the source held on, which the list roots, as a blur handler can
    /// detach the source.
    old_focus_within_chain: &'list mut RootedNodes<'nodes>,
}

/// Has the style engine hear that each of `elements` matches :focus-within where `matches` is true, and not otherwise.
fn record_focus_within_state(elements: &[NodeRef], matches: bool) {
    for &element in elements {
        record_element_state_changed(element, StateFact::FocusWithin, matches);
    }
}

impl FocusTransition<'_, '_> {
    fn publish_focus_state_of_transition_source(&self, focused: bool) {
        let Some(source) = self.source.filter(|source| source.is_element()) else {
            return;
        };
        record_focus_of_elements_that_have_the_focus(source, focused);
        if self.source_indicated_focus && can_have_the_focus(source) {
            record_element_state_changed(source, StateFact::FocusVisible, focused);
        }
        record_focus_within_state(self.old_focus_within_chain.as_slice(), focused);
    }

    fn restore_focus_state_for_focusability_check(&mut self) {
        if core::mem::replace(&mut self.state_published_for_blur_handlers, false) {
            self.publish_focus_state_of_transition_source(true);
        }
    }

    fn finish_focus_transition(&mut self, main_thread: &mut MainThread<'_>, destination: Option<NodeRef>) {
        let Some(source) = self.source else {
            return;
        };
        self.restore_focus_state_for_focusability_check();

        invalidate_after_pseudo_class_state_change(main_thread, StateFact::Focus, Some(source), destination);
        invalidate_after_pseudo_class_state_change(main_thread, StateFact::FocusVisible, Some(source), destination);

        let old_focus_within_chain = &*self.old_focus_within_chain;
        with_rooted_nodes(main_thread, |main_thread, new_focus_within_chain| {
            push_focus_within_chain(destination, new_focus_within_chain);
            with_rooted_nodes(main_thread, |_, changed| {
                for &element in old_focus_within_chain.as_slice() {
                    if !new_focus_within_chain.as_slice().contains(&element) {
                        changed.push(element);
                    }
                }
                record_focus_within_state(changed.as_slice(), false);
                changed.truncate(0);
                for &element in new_focus_within_chain.as_slice() {
                    if !old_focus_within_chain.as_slice().contains(&element) {
                        changed.push(element);
                    }
                }
                record_focus_within_state(changed.as_slice(), true);
            });
        });

        self.source = None;
        self.old_focus_within_chain.truncate(0);
    }
}

/// The currently focused area of the top-level traversable of the first entry of `old_chain` or `new_chain` that has
/// one, which the focus update steps compare to find whether an event handler moved focus.
/// Whether document, or a document whose navigable it's nested in, is dispatching blur while focus leaves it for
/// another navigable.
fn is_within_document_blurring_for_navigable_change(document: NodeRef) -> bool {
    let mut current = document;
    loop {
        if document_focus(current).is_some_and(|focus| focus.blurring_for_navigable_change.get()) {
            return true;
        }
        let Some(container) = container_of_node_navigable(current) else {
            return false;
        };
        current = container.document();
    }
}

/// Whether area's node document is document, or the active document of a navigable nested in document.
fn is_in_document_or_its_child_navigables(area: NodeRef, document: NodeRef) -> bool {
    let mut current = area.document();
    while current != document {
        let Some(container) = container_of_node_navigable(current) else {
            return false;
        };
        current = container.document();
    }
    true
}

fn currently_focused_area_of_chains(old_chain: &RootedNodes<'_>, new_chain: &RootedNodes<'_>) -> Option<NodeRef> {
    [old_chain, new_chain]
        .into_iter()
        .flat_map(RootedNodes::as_slice)
        .find_map(|entry| focus_root(entry.document()))?
        .currently_focused_area()
}

/// AD-HOC: Chromium and WebKit fire element focus/blur events on a navigable container only when it was itself
///         focused. The specification does not distinguish this from focus in the container's contents:
///         https://github.com/whatwg/html/issues/11873
fn dispatch_explicit_container_focus_events(
    main_thread: &mut MayRunScript<'_>,
    explicitly_focused_container: Option<NodeRef>,
    old_chain: &RootedNodes<'_>,
    new_chain: &RootedNodes<'_>,
) {
    let Some(container) = explicitly_focused_container else {
        return;
    };
    let can_dispatch = || container_has_explicit_focus(Some(container)) && page_has_system_focus(container);
    if !can_dispatch() {
        return;
    }

    let related_focus_target = (!new_chain.is_empty()
        && new_chain.last() == container
        && !old_chain.is_empty()
        && old_chain.last().is_element())
    .then(|| old_chain.last());

    fire_a_focus_event(
        main_thread,
        FocusEventTarget::Element(container),
        related_focus_target,
        FocusEventType::Focus,
    );

    if !can_dispatch() {
        return;
    }

    fire_a_focus_event(
        main_thread,
        FocusEventTarget::Element(container),
        related_focus_target,
        FocusEventType::Focusin,
    );
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-update-steps
///
/// NB: The new focus target and the explicitly focused container must be rooted by the caller.
pub(crate) fn run_focus_update_steps(
    main_thread: &mut MayRunScript<'_>,
    old_chain: &mut RootedNodes<'_>,
    new_chain: &mut RootedNodes<'_>,
    new_focus_target: Option<NodeRef>,
    explicitly_focused_container: Option<NodeRef>,
) {
    // The focus update steps, given an old chain, a new chain, and a new focus target respectively, are as follows:

    // 1. If the last entry in old chain and the last entry in new chain are the same, pop the last entry from old chain
    //    and the last entry from new chain and redo this step.
    while !old_chain.is_empty() && !new_chain.is_empty() && old_chain.last() == new_chain.last() {
        old_chain.truncate(old_chain.len() - 1);
        new_chain.truncate(new_chain.len() - 1);
    }

    let new_focus_target_is_document_viewport =
        new_focus_target.is_some_and(|target| target.node_type() == NodeType::DOCUMENT_NODE);

    with_rooted_nodes(main_thread, |main_thread, old_focus_within_chain| {
        with_rooted_nodes(main_thread, |main_thread, pins| {
            // AD-HOC: What a blur handler reads of the old area's style is what it matches now, while the focusability
            //         check of the new area runs over the state the old area left, so that a selector keeping the new
            //         area rendered does not hide it first.
            let mut transition = FocusTransition {
                source: None,
                source_indicated_focus: false,
                state_published_for_blur_handlers: false,
                old_focus_within_chain,
            };

            // AD-HOC: A blur or focus handler can move focus, re-entering these steps. The spec algorithm
            //         has no answer for that: the old area stays designated while its blur fires, so a
            //         handler that calls focus() derives its old chain from the same designated area and
            //         blurs it again, without bound. Like other engines, clear each entry's designation
            //         before its blur event fires, and stop this update when a handler moved focus: the
            //         nested update has already designated and fired events for the new area.

            // 2. For each entry entry in old chain, in order, run these substeps:
            for index in 0..old_chain.len() {
                let entry = old_chain.get(index);

                // 1. If entry is an input element
                // FIXME: Spec issue: It doesn't make sense to check if the element has a defined activation behavior,
                //        as that is always true. Instead, we check if it has an *input* activation behavior.
                //        https://github.com/whatwg/html/issues/9973
                // and the change event applies to the element, and the element does not have a defined activation
                // behavior, and the user has changed the element's value or its list of selected files while the
                // control was focused without committing that change (such that it is different to what it was when
                // the control was first focused), then:
                //     1. Set entry's user validity to true.
                //     2. Fire an event named change at the element, with the bubbles attribute initialized to true.
                if entry.class_id() == NodeClassId::HTMLInputElement {
                    crate::html::input_interaction::focus_update_steps_commit_changes(main_thread, entry);
                }

                // 2. If entry is an element, let blur event target be entry.
                //    If entry is a Document object, let blur event target be that Document object's relevant global
                //    object.
                //    Otherwise, let blur event target be null.
                let blur_event_target = if entry.class_id().is_a(NodeClassId::NavigableContainer)
                    && !focused_container_has_explicit_focus(entry.document())
                {
                    // AD-HOC: Suppress events for containers designated only by descendant focus.
                    //         https://github.com/whatwg/html/issues/11873
                    None
                } else if entry.is_element() {
                    Some(FocusEventTarget::Element(entry))
                } else if entry.node_type() == NodeType::DOCUMENT_NODE {
                    Some(FocusEventTarget::WindowOf(entry))
                } else {
                    None
                };

                // 3. If entry is the last entry in old chain, and entry is an Element, and the last entry in new chain
                //    is also an Element, then let related blur target be the last entry in new chain. Otherwise, let
                //    related blur target be null.
                let related_blur_target = (index == old_chain.len() - 1
                    && entry.is_element()
                    && !new_chain.is_empty()
                    && new_chain.last().is_element())
                .then(|| new_chain.last());

                // AD-HOC: Clear the entry's designation before its blur event fires; see above. Keep the CSS
                //         focus-state transition pending until the new entry has passed its focusability
                //         check. The specification leaves the old entry designated during this check, so
                //         publishing a transition through null here could make the new entry stop rendering.
                //         Snapshot the :focus-within chain because a blur handler can detach the old entry.
                let document = entry.document();
                if entry.is_element() && focused_area(document) == Some(entry) {
                    let preserve_focus_state = new_focus_target.is_some_and(|target| {
                        target.node_type() != NodeType::DOCUMENT_NODE && target.document() == document
                    });
                    if preserve_focus_state {
                        transition.source = Some(entry);
                        transition.old_focus_within_chain.truncate(0);
                        push_focus_within_chain(Some(entry), transition.old_focus_within_chain);
                        transition.source_indicated_focus = should_indicate_focus(main_thread, entry);
                    }
                    set_focused_area(main_thread, document, None, !preserve_focus_state);
                    if preserve_focus_state && a_handler_may_read_style_during_blur(entry) {
                        transition.publish_focus_state_of_transition_source(false);
                        transition.state_published_for_blur_handlers = true;
                    }
                }

                // 4. If blur event target is not null, fire a focus event named blur at blur event target, with related
                //    blur target as the related target.
                // FIXME: NOTE: In some cases, e.g., if entry is an area element's shape, a scrollable region, or a
                //              viewport, no event is fired.
                if let Some(blur_event_target) = blur_event_target {
                    let focused_before_dispatch = currently_focused_area_of_chains(old_chain, new_chain);
                    if let Some(focused_before_dispatch) = focused_before_dispatch {
                        pins.push(focused_before_dispatch);
                    }
                    // AD-HOC: The spec runs the full focus chain even from a blur handler. When focus leaves a
                    //         navigable, let the handler change its document's focused area without taking focus
                    //         back from the destination navigable.
                    //         https://github.com/whatwg/html/issues/12329
                    let leaving_navigable = old_chain.as_slice().contains(&document)
                        || (!new_chain.is_empty()
                            && new_chain.last().class_id().is_a(NodeClassId::NavigableContainer)
                            && content_navigable(new_chain.last()).is_some());
                    let blur_scope = leaving_navigable.then(|| {
                        pins.push(document);
                        let flag = &ensure_document_focus(main_thread, document).blurring_for_navigable_change;
                        (flag, flag.replace(true))
                    });
                    fire_a_focus_event(
                        main_thread,
                        blur_event_target,
                        related_blur_target,
                        FocusEventType::Blur,
                    );

                    // AD-HOC: dispatch focusout
                    fire_a_focus_event(
                        main_thread,
                        blur_event_target,
                        related_blur_target,
                        FocusEventType::Focusout,
                    );

                    if let Some((flag, previous)) = blur_scope {
                        flag.set(previous);
                    }
                    let focused_after_dispatch = currently_focused_area_of_chains(old_chain, new_chain);
                    let stayed_in_left_document = leaving_navigable
                        && focused_after_dispatch
                            .is_some_and(|area| is_in_document_or_its_child_navigables(area, document));
                    if focused_after_dispatch != focused_before_dispatch && !stayed_in_left_document {
                        let destination = transition.source.and_then(|source| focused_area(source.document()));
                        if let Some(destination) = destination {
                            pins.push(destination);
                        }
                        transition.finish_focus_transition(main_thread, destination);
                        return;
                    }
                }
            }

            // FIXME: 3. Apply any relevant platform-specific conventions for focusing new focus target. (For example,
            //           some platforms select the contents of a text control when that control is focused.)
            //
            // If new focus target is the Document's viewport, its surrogate Document entry might have
            // already been popped from new chain as the common focus-chain tail. Still designate the
            // viewport as focused so focusing documentElement clears any previously focused element.
            if new_focus_target_is_document_viewport && let Some(new_focus_target) = new_focus_target {
                designate_document_viewport_as_focused_area(main_thread, new_focus_target);
            }

            // NB: The container may have been removed with the common chain tail, e.g. after contentWindow.focus().
            //     Record explicit focus before content Window handlers run, and dispatch its events after them.
            if let Some(container) = explicitly_focused_container
                && focused_area(container.document()) == Some(container)
            {
                set_focused_container_has_explicit_focus(main_thread, container.document(), true);
            }

            // 4. For each entry entry in new chain, in reverse order, run these substeps:
            for index in (0..new_chain.len()).rev() {
                let entry = new_chain.get(index);
                let document = entry.document();

                // 1. If entry is a focusable area, and the focused area of the document is not entry:
                if entry.node_type() == NodeType::DOCUMENT_NODE {
                    designate_document_viewport_as_focused_area(main_thread, entry);
                } else if focused_area(document) != Some(entry) {
                    transition.restore_focus_state_for_focusability_check();
                    // INTEROP: A container that has focus somewhere in its content navigable is the focused area of its
                    //          document in other engines even if it is inert, and so no focusable area. Its content
                    //          navigable's active document isn't inert then.
                    let is_inert_container_with_focus_inside = |main_thread: &mut MayRunScript<'_>| {
                        index > 0
                            && entry.class_id().is_a(NodeClassId::NavigableContainer)
                            && is_inert(entry)
                            && is_being_rendered(main_thread, entry)
                    };
                    if is_focusable_area(main_thread, entry) || is_inert_container_with_focus_inside(main_thread) {
                        set_focus_changed_during_ongoing_navigation(main_thread, entry, true);

                        // 2. Designate entry as the focused area of the document.
                        let had_focus_transition = transition.source.is_some();
                        transition.finish_focus_transition(main_thread, new_focus_target);
                        set_focused_area(main_thread, document, Some(entry), !had_focus_transition);
                    } else {
                        transition.finish_focus_transition(main_thread, None);
                    }
                }

                if explicitly_focused_container == Some(entry) && focused_area(document) == Some(entry) {
                    set_focused_container_has_explicit_focus(main_thread, document, true);
                }

                // 2. If entry is an element, let focus event target be entry.
                //    If entry is a Document object, let focus event target be that Document object's relevant global
                //    object.
                //    Otherwise, let focus event target be null.
                let focus_event_target = if new_focus_target == Some(entry)
                    && entry.node_type() == NodeType::DOCUMENT_NODE
                    && is_top_level_document(entry)
                {
                    // NB: The viewport does not fire a focus event. The Document object is only its surrogate.
                    None
                } else if entry.node_type() == NodeType::DOCUMENT_NODE {
                    Some(FocusEventTarget::WindowOf(entry))
                } else if entry.class_id().is_a(NodeClassId::NavigableContainer) {
                    // NB: Container element events are dispatched after this loop.
                    None
                } else if entry.is_element() {
                    Some(FocusEventTarget::Element(entry))
                } else {
                    None
                };

                // 3. If entry is the last entry in new chain, and entry is an Element, and the last entry in old chain
                //    is also an Element, then let related focus target be the last entry in old chain. Otherwise, let
                //    related focus target be null.
                let related_focus_target = (index == new_chain.len() - 1
                    && entry.is_element()
                    && !old_chain.is_empty()
                    && old_chain.last().is_element())
                .then(|| old_chain.last());

                // 4. If focus event target is not null, fire a focus event named focus at focus event target, with
                //    related focus target as the related target.
                // FIXME: NOTE: In some cases, e.g. if entry is an area element's shape, a scrollable region, or a
                //              viewport, no event is fired.
                // AD-HOC: Script can change the designated focus chain without system focus. Match other browsers by
                //         deferring focus events until system focus returns:
                //         https://w3c.github.io/uievents/#events-focusevent-doc-focus
                let Some(focus_event_target) = focus_event_target else {
                    continue;
                };
                if !page_has_system_focus(entry) {
                    continue;
                }

                let focused_before_dispatch = currently_focused_area_of_chains(old_chain, new_chain);
                if let Some(focused_before_dispatch) = focused_before_dispatch {
                    pins.push(focused_before_dispatch);
                }
                fire_a_focus_event(
                    main_thread,
                    focus_event_target,
                    related_focus_target,
                    FocusEventType::Focus,
                );

                // AD-HOC: A focus handler moved focus; the nested update owns the designation and has fired the
                //         events for the new area. See above. Stop before the focusin too: a focusin at the entry
                //         focus just left, with the newly focused element as its relatedTarget, tells a focusin
                //         listener that focus arrived here from there, when it went the other way. The spec's steps
                //         don't account for a handler moving focus at all:
                //         https://github.com/whatwg/html/issues/12329
                if currently_focused_area_of_chains(old_chain, new_chain) != focused_before_dispatch {
                    dispatch_explicit_container_focus_events(
                        main_thread,
                        explicitly_focused_container,
                        old_chain,
                        new_chain,
                    );
                    return;
                }

                // AD-HOC: dispatch focusin
                fire_a_focus_event(
                    main_thread,
                    focus_event_target,
                    related_focus_target,
                    FocusEventType::Focusin,
                );

                // AD-HOC: A handler moved focus; the nested update owns the designation. See above.
                if currently_focused_area_of_chains(old_chain, new_chain) != focused_before_dispatch {
                    dispatch_explicit_container_focus_events(
                        main_thread,
                        explicitly_focused_container,
                        old_chain,
                        new_chain,
                    );
                    return;
                }
            }

            transition.finish_focus_transition(main_thread, new_focus_target);
            dispatch_explicit_container_focus_events(main_thread, explicitly_focused_container, old_chain, new_chain);
        });
    });
}

/// Moves the focused navigable of a page with the top-level traversable `root` to `navigable`, as focus moved in
/// another page of the tab.
///
/// # Safety
///
/// The navigables must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_focused_navigable_changed_in_another_page(
    root: RawNavigableRef,
    navigable: RawNullableNavigableRef,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { may_run_script() };
    // NB: The focus update steps ran in the page that moved focus, for the documents it hosts. The documents this page
    //     hosts go from the focus chain they held to the one the tab's focused navigable shows here.
    let old_focused_area = root.currently_focused_area();
    // SAFETY: The navigables are live.
    unsafe { web_html_update_focused_navigable_of_page(root, navigable) };
    let new_focused_area = root.currently_focused_area_shown_by_focused_navigable();
    if old_focused_area == new_focused_area {
        return;
    }
    with_rooted_nodes(&mut main_thread, |main_thread, old_chain| {
        with_rooted_nodes(main_thread, |main_thread, new_chain| {
            focus_chain(old_focused_area, old_chain);
            focus_chain(new_focused_area, new_chain);
            run_focus_update_steps(main_thread, old_chain, new_chain, new_focused_area, None);
        });
    });
}

/// Whether the document whose focused area is `focused_area` has one that the focus fixup rule may find not focusable.
/// NB: The viewport is focusable, and a container stands for its child navigable's viewport in the parent's focus
///     chain. The child document handles its own focused area; an inert container does not make that document inert.
pub(crate) fn focus_fixup_rule_may_apply(focused_area: Option<NodeRef>) -> bool {
    let Some(focused_area) = focused_area else {
        return false;
    };
    !focused_area.class_id().is_a(NodeClassId::NavigableContainer) || content_navigable(focused_area).is_none()
}

/// Whether the focus fixup rule may still find `focused_area` not focusable once a rendering update has laid out its
/// document, whose style the update has already taken in.
/// NB: Only layout tells whether a scroll container can be scrolled, or an area element's image is rendered, so those
///     may still turn out not to be focusable. Every other element is focusable by its attributes and its style.
pub(crate) fn focus_fixup_rule_may_apply_after_layout(
    main_thread: &mut MayRunScript<'_>,
    focused_area: Option<NodeRef>,
) -> bool {
    if !focus_fixup_rule_may_apply(focused_area) {
        return false;
    }
    focused_area.is_some_and(|focused_area| {
        !focused_area.is_element()
            || focused_area.class_id().is_a(NodeClassId::HTMLAreaElement)
            || !is_focusable(main_thread, focused_area)
    })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-fixup-rule
pub(crate) fn focus_fixup_rule_applies(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> bool {
    let focused_area = focused_area(document);
    focus_fixup_rule_may_apply(focused_area)
        && focused_area.is_some_and(|focused_area| !is_focusable_area(main_thread, focused_area))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focus-fixup-rule
///
/// NB: For a document the focus fixup rule applies to.
pub(crate) fn run_focus_fixup_rule(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    run_focusing_steps(
        main_thread,
        Some(document),
        None,
        FocusTrigger::Other,
        ScrollIntoViewOnFocus::Yes,
        RequestedFocusVisibility::Unspecified,
    );
    set_focus_changed_during_ongoing_navigation(main_thread, document, false);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusing-steps
// FIXME: This should accept more types.
pub(crate) fn run_focusing_steps(
    main_thread: &mut MayRunScript<'_>,
    new_focus_target: Option<NodeRef>,
    fallback_target: Option<NodeRef>,
    focus_trigger: FocusTrigger,
    scroll_into_view: ScrollIntoViewOnFocus,
    focus_visible: RequestedFocusVisibility,
) {
    with_rooted_nodes(main_thread, |main_thread, pins| {
        let mut new_focus_target = new_focus_target;

        // 1. If new focus target is not a focusable area, then set new focus target to the result of getting the
        //    focusable area for new focus target, given focus trigger if it was passed.
        if let Some(target) = new_focus_target
            && !is_focusable_area(main_thread, target)
        {
            new_focus_target = get_the_focusable_area(main_thread, target, focus_trigger);
        }

        // 2. If new focus target is null, then:
        //    1. If no fallback target was specified, then return.
        //    2. Otherwise, set new focus target to the fallback target.
        let Some(mut new_focus_target) = new_focus_target.or(fallback_target) else {
            return;
        };

        if !is_focusable_area(main_thread, new_focus_target) {
            let Some(fallback_target) = fallback_target else {
                return;
            };
            new_focus_target = fallback_target;
            if !is_focusable_area(main_thread, new_focus_target) {
                return;
            }
        }
        pins.push(new_focus_target);

        let explicitly_focused_container =
            Some(new_focus_target).filter(|target| target.class_id().is_a(NodeClassId::NavigableContainer));

        // 3. If new focus target is a navigable container with non-null content navigable, then set new focus target
        //    to the content navigable's active document.
        // NB: The active document of a navigable another process hosts is there, and that process runs these steps for
        //     it. The container stands for it in the rest of these steps, as the focused area of its node document.
        let mut remote_container = None;
        if let Some(container) = explicitly_focused_container
            && let Some(content_navigable) = content_navigable(container)
        {
            if let Some(content_navigable) = content_navigable.as_local() {
                let Some(active_document) = content_navigable.active_document() else {
                    return;
                };
                new_focus_target = active_document;
                pins.push(new_focus_target);
            } else {
                remote_container = Some(container);
            }
        }

        // 4. If new focus target is a focusable area and its DOM anchor is inert, then return.
        if is_inert_for_focus(new_focus_target) {
            return;
        }

        // AD-HOC: Match Chromium and WebKit: refocusing the container preserves descendant focus.
        //         https://github.com/whatwg/html/issues/11873
        if container_has_explicit_focus(explicitly_focused_container) {
            return;
        }

        // NB: A container focused in a document that focus is leaving becomes that document's focused area, and its
        //     content navigable's active document doesn't get focus, wherever that document is hosted.
        if let Some(container) = explicitly_focused_container
            && is_within_document_blurring_for_navigable_change(container.document())
        {
            new_focus_target = container;
        }

        // 5. If new focus target is the currently focused area of a top-level browsing context, then return.
        let document = new_focus_target.document();
        pins.push(document);
        if is_within_document_blurring_for_navigable_change(document) {
            let old_area = focused_area(document).unwrap_or(document);
            let explicitly_focused_container =
                explicitly_focused_container.filter(|container| *container == new_focus_target);
            if old_area != new_focus_target || explicitly_focused_container.is_some() {
                record_focus_trigger(main_thread, new_focus_target, focus_trigger, focus_visible);
                with_rooted_nodes(main_thread, |main_thread, old_chain| {
                    with_rooted_nodes(main_thread, |main_thread, new_chain| {
                        focus_chain(Some(old_area), old_chain);
                        focus_chain(Some(new_focus_target), new_chain);
                        run_focus_update_steps(
                            main_thread,
                            old_chain,
                            new_chain,
                            Some(new_focus_target),
                            explicitly_focused_container,
                        );
                    });
                });
            }
            return;
        }
        if let Some(container) = remote_container {
            hooks::focus_action(
                main_thread,
                container,
                FocusAction::RequestFocusingStepsForRemoteNavigable,
                focus_trigger as u8,
            );
        }
        let Some(root) = focus_root(document) else {
            return;
        };
        let currently_focused_area = root.currently_focused_area();
        // AD-HOC: Without system focus, the currently focused area of the top-level traversable is null, so the spec's
        //         check never matches. Focusing the area that keeps focus then fires the focus events again, and a page
        //         whose focus handler focuses its own target again recurses until the stack runs out. Compare against
        //         the area that would be focused with system focus.
        if root.currently_or_otherwise_focused_area() == Some(new_focus_target)
            && explicitly_focused_container.is_none()
        {
            return;
        }

        with_rooted_nodes(main_thread, |main_thread, old_chain| {
            with_rooted_nodes(main_thread, |main_thread, new_chain| {
                // 6. Let old chain be the current focus chain of the top-level browsing context in which
                //    new focus target finds itself.
                focus_chain(currently_focused_area, old_chain);

                // 7. Let new chain be the focus chain of new focus target.
                focus_chain(Some(new_focus_target), new_chain);

                // AD-HOC: Remember last focus trigger for :focus-visible / focus indication.
                record_focus_trigger(main_thread, new_focus_target, focus_trigger, focus_visible);

                // NB: The tab's focused navigable shows the walk below a top-level traversable another process hosts,
                //     and the other pages of the tab follow it, so it moves to the navigable of new focus target before
                //     any focus event fires.
                focus_navigable_of(new_focus_target);

                // 8. Run the focus update steps with old chain, new chain, and new focus target respectively.
                run_focus_update_steps(
                    main_thread,
                    old_chain,
                    new_chain,
                    Some(new_focus_target),
                    explicitly_focused_container,
                );
            });
        });

        // INTEROP: Keyboard input follows the deepest focused navigable. Focus event handlers can move focus
        //          reentrantly, so derive the input target from the final focused area instead of the target which
        //          began this update.
        // NB: The walk from root stops at a container another process hosts, so focus in or below a local root below
        //     such a container is found from the tab's focused navigable, unless a focus event handler has moved the
        //     tab's focused navigable out of that local root.
        let focused_area_below_local_root = node_navigable(new_focus_target.document())
            .map(LocalNavigableRef::local_root)
            .filter(|local_root| !local_root.is_top_level_traversable())
            .and_then(|local_root| local_root.currently_focused_area_shown_by_focused_navigable());
        let Some(focused_area) = focused_area_below_local_root
            .or_else(|| focus_root(document).and_then(NavigableRef::currently_focused_area))
        else {
            return;
        };
        pins.push(focused_area);
        focus_navigable_of(focused_area);

        // AD-HOC: An element focused by clicking it is already under the pointer, so other engines do not scroll it
        //         into view. Scrolling would also move the element out from under the pointer between mousedown and
        //         mouseup, leaving the two with different hit-test targets and suppressing the click.
        if focus_trigger == FocusTrigger::Click || scroll_into_view == ScrollIntoViewOnFocus::No {
            return;
        }

        // NB: A focus event handler may have moved focus on to something else. That nested run of these steps is
        //     responsible for revealing whatever it focused, and may have been asked not to reveal it at all, so this
        //     run only reveals the target it focused itself.
        if focused_area != new_focus_target {
            return;
        }

        // AD-HOC: Scroll the newly focused element into view. The focus update steps do not do this, so an element
        //         focused any way other than by focus() would never be revealed.
        // NB: Not if the focused element is a navigable container: focus moving into a frame lands on its container
        //     element in this document, and other engines do not scroll embedded content into view on focus. Ad
        //     scripts commonly pull focus into an offscreen iframe during page load, and scrolling to it would hijack
        //     the viewport.
        if !focused_area.is_element() || focused_area.class_id().is_a(NodeClassId::NavigableContainer) {
            return;
        }

        // https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
        // 4. If focusUpdated is true and options["preventScroll"] is false, then scroll a target into view given this,
        //    "auto", "center", and "center".
        // AD-HOC: Use the same alignment for sequential keyboard focus, for interoperability. Any other focus scrolls
        //         the element to the nearest edge.
        let (alignment, scroll_mode) = if matches!(focus_trigger, FocusTrigger::Script | FocusTrigger::Key) {
            (ScrollIntoViewAlignment::Center, ScrollIntoViewMode::IfNeeded)
        } else {
            (ScrollIntoViewAlignment::Nearest, ScrollIntoViewMode::Always)
        };
        scroll_element_into_view(main_thread, focused_area, alignment, alignment, scroll_mode);
    });
}

/// https://html.spec.whatwg.org/multipage/interaction.html#unfocusing-steps
pub(crate) fn run_unfocusing_steps(main_thread: &mut MayRunScript<'_>, old_focus_target: NodeRef) {
    // NOTE: The unfocusing steps do not always result in the focus changing, even when applied to the currently focused
    // area of a top-level browsing context. For example, if the currently focused area of a top-level browsing context
    // is a viewport, then it will usually keep its focus regardless until another focusable area is explicitly focused
    // with the focusing steps.

    let mut old_focus_target = old_focus_target;

    // 1. If old focus target is a shadow host whose shadow root's delegates focus is true, and old focus target's
    //    shadow root is a shadow-including inclusive ancestor of the currently focused area of a top-level browsing
    //    context's DOM anchor, then set old focus target to that currently focused area of a top-level browsing
    //    context.
    if old_focus_target.is_element()
        && let Some(shadow_root) = shadow_root_delegating_focus(old_focus_target)
    {
        let Some(root) = focus_root(old_focus_target.document()) else {
            return;
        };
        if let Some(currently_focused_area) = root.currently_focused_area()
            && is_shadow_including_inclusive_descendant_of(currently_focused_area, shadow_root)
        {
            old_focus_target = currently_focused_area;
        }
    }

    // 2. If old focus target is inert, then return.
    if is_inert(old_focus_target) {
        return;
    }

    // FIXME: 3. If old focus target is an area element and one of its shapes is the currently focused area of a
    //    top-level browsing context, or, if old focus target is an element with one or more scrollable regions, and one
    //    of them is the currently focused area of a top-level browsing context, then let old focus target be that
    //    currently focused area of a top-level browsing context.

    // NOTE: HTMLAreaElement is currently missing the shapes property

    // 4. Let old chain be the current focus chain of the top-level browsing context in which old focus target finds itself.
    let document = old_focus_target.document();
    let Some(root) = focus_root(document) else {
        return;
    };
    let currently_focused_area = root.currently_focused_area();

    with_rooted_nodes(main_thread, |main_thread, pins| {
        pins.push(document);
        pins.push(old_focus_target);
        with_rooted_nodes(main_thread, |main_thread, old_chain| {
            focus_chain(currently_focused_area, old_chain);

            // 5. If old focus target is not one of the entries in old chain, then return.
            if !old_chain.as_slice().contains(&old_focus_target) {
                return;
            }

            // 6. Let topDocument be old chain's last entry.
            let top_document = old_chain.last();
            pins.push(top_document);

            with_rooted_nodes(main_thread, |main_thread, new_chain| {
                // 7. If topDocument's node navigable has system focus, then run the focusing steps for topDocument's
                //    viewport.
                if node_navigable(top_document).is_some_and(LocalNavigableRef::has_system_focus) {
                    // AD-HOC: Remove top_document from old_chain so step 1 in run_focus_update_steps doesn't cancel the
                    //         blur.
                    old_chain.truncate(old_chain.len() - 1);
                    focus_chain(Some(top_document), new_chain);
                    run_focus_update_steps(main_thread, old_chain, new_chain, Some(top_document), None);
                } else {
                    // FIXME: Otherwise, apply any relevant platform-specific conventions for removing system focus
                    //        from topDocument's browsing context, and run the focus update steps with old chain, an
                    //        empty list, and null respectively.
                    run_focus_update_steps(main_thread, old_chain, new_chain, None, None);
                }
            });

            // NB: The tab's focused navigable follows the focused area, as in the focusing steps: focus that left a
            //     container another process hosts has left that process.
            let focused_area = focus_root(document).and_then(NavigableRef::currently_focused_area);
            focus_navigable_of(focused_area.unwrap_or(top_document));
        });
    });

    // NOTE: The unfocusing steps do not always result in the focus changing, even when applied to the currently focused
    //       area of a top-level traversable. For example, if the currently focused area of a top-level traversable is a
    //       viewport, then it will usually keep its focus regardless until another focusable area is explicitly focused
    //       with the focusing steps.
}

/// The node a press at `node` focuses: the first of its shadow-including inclusive ancestors that is focusable, or that
/// is a shadow host whose focusing steps would find a focusable area.
pub(crate) fn focus_candidate_inclusive_ancestor(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> Option<NodeRef> {
    // NB: A shadow host whose shadow root delegates focus is no focusable area, but the focusing steps find one for it,
    //     its focus delegate, or leave the focus where it is while the host contains it. A host for which they find
    //     neither is passed over like any other element.
    //     https://html.spec.whatwg.org/multipage/interaction.html#get-the-focusable-area
    let delegates_focus = |main_thread: &mut MayRunScript<'_>, element: NodeRef| {
        if !element.shadow_root().is_some_and(slots::delegates_focus) {
            return false;
        }
        if focused_area(element.document())
            .is_some_and(|focused_area| is_shadow_including_inclusive_descendant_of(focused_area, element))
        {
            return true;
        }
        get_the_focusable_area(main_thread, element, FocusTrigger::Click).is_some()
    };
    let mut candidate = Some(node);
    while let Some(node) = candidate {
        if node.is_element() && (is_focusable(main_thread, node) || delegates_focus(main_thread, node)) {
            return Some(node);
        }
        candidate = node.parent_or_shadow_host();
    }
    None
}

/// The element that a press of Space, or of Enter where `key_is_space` is false, activates as its key events are
/// dispatched at `target`, or none.
pub(crate) fn keyboard_activation_target(
    main_thread: &mut MayRunScript<'_>,
    target: NodeRef,
    key_is_space: bool,
) -> Option<NodeRef> {
    // INTEROP: Like WebKit and Gecko, only activate controls that remain focused after their key event handlers run.
    if !target.is_element()
        || focused_area(target.document()) != Some(target)
        || !target.is_connected()
        || !is_focusable(main_thread, target)
    {
        return None;
    }

    let class_id = target.class_id();
    if class_id.is_a(NodeClassId::HTMLButtonElement) {
        return (!is_disabled_form_control(main_thread, target)).then_some(target);
    }

    if class_id.is_a(NodeClassId::HTMLInputElement) {
        if is_disabled_form_control(main_thread, target) {
            return None;
        }
        return match type_state(target) {
            INPUT_TYPE_STATE_BUTTON
            | INPUT_TYPE_STATE_SUBMIT_BUTTON
            | INPUT_TYPE_STATE_RESET_BUTTON
            | INPUT_TYPE_STATE_IMAGE_BUTTON
            | INPUT_TYPE_STATE_FILE_UPLOAD
            | INPUT_TYPE_STATE_COLOR => Some(target),
            INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON => key_is_space.then_some(target),
            _ => None,
        };
    }

    if class_id.is_a(NodeClassId::HTMLSummaryElement) {
        return summary::is_summary_for_its_parent_details(target).then_some(target);
    }

    if !key_is_space && hyperlink::creates_a_hyperlink(main_thread, target) {
        return Some(target);
    }

    None
}

/// Moves the focus sequentially, as the user requests the next control, or the previous one where `direction` is
/// Backward, from the currently focused area of `document`, the active document of the focused navigable. Answers
/// whether a control was focused, or another process asked to carry on.
/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation
pub(crate) fn navigate_focus_sequentially(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    direction: SequentialFocusDirection,
) -> bool {
    with_rooted_nodes(main_thread, |main_thread, pins| {
        // 1. Let starting point be the currently focused area of a top-level traversable, if the user requested to
        //    move focus sequentially from there, or else the top-level traversable itself, if the user instead
        //    requested to move focus from outside the top-level traversable.
        // NB: Without a focused element, we start from the navigable, which makes us start at the beginning (or end)
        //     of the sequential focus navigation order. A navigable starting point is given to the search as its
        //     active document.
        let mut starting_point = document;
        let mut starting_point_is_navigable = true;
        if let Some(focused_area) = focused_area(document)
            && !focused_area.class_id().is_a(NodeClassId::Document)
        {
            starting_point = focused_area;
            starting_point_is_navigable = false;
        }

        // 2. If there is a sequential focus navigation starting point defined and it is inside starting point, then
        //    let starting point be the sequential focus navigation starting point instead.
        if let Some(sequential_starting_point) = document.document_core().sequential_focus_navigation_starting_point()
            && sequential_starting_point.document() == document
            && (starting_point_is_navigable
                || is_shadow_including_inclusive_descendant_of(sequential_starting_point, starting_point))
        {
            starting_point = sequential_starting_point;
            starting_point_is_navigable = false;
        }
        pins.push(starting_point);

        // 3. Let direction be "forward" if the user requested the next control, and "backward" if the user requested
        //    the previous control.

        navigate_focus_sequentially_from(main_thread, starting_point, starting_point_is_navigable, direction)
    })
}

/// Takes the steps of sequential focus navigation from the step labeled loop, given `starting_point`, a focusable area,
/// or a document standing for its navigable where `starting_point_is_navigable` is true. Answers whether a control was
/// focused, or another process asked to carry on.
/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation
fn navigate_focus_sequentially_from(
    main_thread: &mut MayRunScript<'_>,
    starting_point: NodeRef,
    starting_point_is_navigable: bool,
    direction: SequentialFocusDirection,
) -> bool {
    with_rooted_nodes(main_thread, |main_thread, pins| {
        let mut starting_point = starting_point;
        let mut starting_point_is_navigable = starting_point_is_navigable;
        loop {
            // 4. Loop: Let selection mechanism be "sequential" if starting point is a navigable or if starting point is
            //    in its Document's sequential focus navigation order.
            //    Otherwise, starting point is not in its Document's sequential focus navigation order; let selection
            //    mechanism be "DOM".
            let selection_mechanism = if starting_point_is_navigable
                || is_in_sequential_focus_navigation_order(main_thread, starting_point)
            {
                SelectionMechanism::Sequential
            } else {
                SelectionMechanism::Dom
            };

            // 5. Let candidate be the result of running the sequential navigation search algorithm with starting
            //    point, direction, and selection mechanism.
            let candidate = sequential_navigation_search(
                main_thread,
                starting_point,
                starting_point_is_navigable,
                direction,
                selection_mechanism,
            );

            // 6. If candidate is not null, then run the focusing steps for candidate and return.
            if let Some(candidate) = candidate {
                pins.push(candidate);
                focus_sequential_navigation_candidate(main_thread, candidate, direction);
                return true;
            }

            let starting_point_document = if starting_point_is_navigable {
                starting_point
            } else {
                starting_point.document()
            };

            // 7. Otherwise, unset the sequential focus navigation starting point.
            starting_point_document
                .document_core()
                .set_sequential_focus_navigation_starting_point(None);

            // 8. If starting point is a top-level traversable, or a focusable area in the top-level traversable, the
            //    user agent should transfer focus to its own controls appropriately (if any), honouring direction, and
            //    then return.
            // NB: We do not move focus to the browser's own controls. We restart these steps with the navigable itself
            //     as the starting point instead, which the spec allows a user agent without sequentially focusable
            //     controls to do.
            if is_top_level_document(starting_point_document) {
                if starting_point_is_navigable {
                    return false;
                }
                let Some(candidate) = sequential_navigation_search(
                    main_thread,
                    starting_point_document,
                    true,
                    direction,
                    SelectionMechanism::Sequential,
                ) else {
                    return false;
                };
                pins.push(candidate);
                focus_sequential_navigation_candidate(main_thread, candidate, direction);
                return true;
            }

            // 9. Otherwise, starting point is a focusable area in a child navigable. Set starting point to that child
            //    navigable's parent and return to the step labeled loop.
            // AD-HOC: Starting from the parent navigable would start over at the beginning (or end) of its document. We
            //         start from the child navigable's container instead, so the focus moves on past it.
            let Some(navigable) = node_navigable(starting_point_document) else {
                return false;
            };
            let Some(container) = navigable.container() else {
                hooks::focus_action(
                    main_thread,
                    starting_point_document,
                    FocusAction::RequestSequentialFocusNavigationInRemoteParent,
                    (direction == SequentialFocusDirection::Forward) as u8,
                );
                return true;
            };
            pins.push(container);
            starting_point = container;
            starting_point_is_navigable = false;
        }
    })
}

/// Runs the focusing steps for `candidate`, the result of a sequential navigation search in `direction`. A navigable
/// container whose content navigable another process hosts has that process carry on the search.
fn focus_sequential_navigation_candidate(
    main_thread: &mut MayRunScript<'_>,
    candidate: NodeRef,
    direction: SequentialFocusDirection,
) {
    run_focusing_steps(
        main_thread,
        Some(candidate),
        None,
        FocusTrigger::Key,
        ScrollIntoViewOnFocus::Yes,
        RequestedFocusVisibility::Unspecified,
    );
    if focused_area(candidate.document()) != Some(candidate) {
        return;
    }
    if candidate.class_id().is_a(NodeClassId::NavigableContainer) {
        if content_navigable(candidate).is_some_and(|navigable| navigable.as_local().is_none()) {
            hooks::focus_action(
                main_thread,
                candidate,
                FocusAction::RequestSequentialFocusNavigationInRemoteNavigable,
                (direction == SequentialFocusDirection::Forward) as u8,
            );
        }
        return;
    }
    if direction == SequentialFocusDirection::Backward && candidate.class_id().is_a(NodeClassId::HTMLInputElement) {
        date_time_fields::activate_last_field(main_thread, candidate);
    }
}

/// Carries on sequential focus navigation, forward or backward, from `container`, whose content navigable the focus
/// moved out of in another process.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigate_focus_sequentially_from_container(
    container: EntryNode<'_>,
    forward: bool,
) -> bool {
    let direction = if forward {
        SequentialFocusDirection::Forward
    } else {
        SequentialFocusDirection::Backward
    };
    let (mut main_thread, container) = container.enter_to_run_script();
    let mut document = container.document();
    // NB: Where the focus has already moved on from the container, as for a second key the user pressed before the
    //     focus left the content navigable, the navigation goes on from where the focus is now, in the deepest focused
    //     navigable this process holds.
    if focused_area(document) != Some(container) {
        while let Some(focused_container) = focused_area(document)
            && focused_container.class_id().is_a(NodeClassId::NavigableContainer)
            && let Some(active_document) = active_document_of_content_navigable(focused_container)
        {
            document = active_document;
        }
        return navigate_focus_sequentially(&mut main_thread, document, direction);
    }
    navigate_focus_sequentially_from(&mut main_thread, container, false, direction)
}

/// Focuses the first sequentially focusable area in `document`, or the last one where `forward` is false, as
/// sequential focus navigation moves into the document's navigable from its container in another process. Where it has
/// none, the document's viewport gets the focus, since the navigable is a stop of its own.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigate_focus_sequentially_into(document: EntryNode<'_>, forward: bool) {
    let direction = if forward {
        SequentialFocusDirection::Forward
    } else {
        SequentialFocusDirection::Backward
    };
    let (mut main_thread, document) = document.enter_to_run_script();
    with_rooted_nodes(&mut main_thread, |main_thread, pins| {
        let Some(candidate) =
            sequential_navigation_search(main_thread, document, true, direction, SelectionMechanism::Sequential)
        else {
            run_focusing_steps(
                main_thread,
                Some(document),
                None,
                FocusTrigger::Key,
                ScrollIntoViewOnFocus::Yes,
                RequestedFocusVisibility::Unspecified,
            );
            return;
        };
        pins.push(candidate);
        focus_sequential_navigation_candidate(main_thread, candidate, direction);
    });
}

/// The focus() method steps for `element`, an HTML, SVG or MathML element, with the preventScroll option of the options
/// as `scroll_into_view` says and their focusVisible option as `focus_visible` says.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
///
/// Can run script, allocate and change the tree.
pub(crate) fn focus(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    scroll_into_view: ScrollIntoViewOnFocus,
    focus_visible: RequestedFocusVisibility,
) {
    // 1. If the allow focus steps given this's node document return false, then return.
    if !allow_focus(element.document()) {
        return;
    }

    for dialog in modal_dialogs(element.document()) {
        if content_blocker_may_change_visibility(dialog) {
            update_style_for_rendering(main_thread, dialog);
        }
    }

    // AD-HOC: Focusing a label that is not itself focusable focuses its labeled control instead, whether or not the
    //         label is inert, matching other engines.
    if element.class_id() == NodeClassId::HTMLLabelElement && !is_focusable_area(main_thread, element) {
        if let Some(control) = label::control(main_thread, element)
            && control != element
        {
            // NB: The focusing steps run for the control directly rather than through its focus(), so labels that
            //     label each other can't forward focus in a cycle.
            run_focusing_steps(
                main_thread,
                Some(control),
                None,
                FocusTrigger::Script,
                scroll_into_view,
                focus_visible,
            );
        }
        return;
    }

    // OPTIMIZATION: Checking whether an element is focusable may update its style. WebKit and Blink
    // also return before that check when focus() is called on the already-focused element.
    if focus_root(element.document()).and_then(NavigableRef::currently_focused_area) == Some(element) {
        return;
    }

    // 2. Let focusUpdated be the result of running the focusing steps for this.
    // 3. If focusUpdated is true, and options["focusVisible"] is true or does not exist but in an
    //    implementation-defined way the user agent determines it would be best to do so, then indicate focus.
    // NB: The focusing steps record the option when they move focus, and should_indicate_focus() answers with
    //     it while the element stays focused.
    // 4. If focusUpdated is true and options["preventScroll"] is false, then scroll a target into view given this,
    //    "auto", "center", and "center".
    // NB: The focusing steps scroll the newly focused element into view themselves, for every way of focusing it.
    run_focusing_steps(
        main_thread,
        Some(element),
        None,
        FocusTrigger::Script,
        scroll_into_view,
        focus_visible,
    );
}

/// Runs the focusing steps for `new_focus_target`, or for `fallback_target` where it gives no focusable area.
/// https://html.spec.whatwg.org/multipage/interaction.html#focusing-steps
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_focusing_steps(
    new_focus_target: Option<&NodeCell>,
    fallback_target: Option<&NodeCell>,
    focus_trigger: FocusTrigger,
    scroll_into_view: ScrollIntoViewOnFocus,
    focus_visible: RequestedFocusVisibility,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { may_run_script() };
    let new_focus_target = new_focus_target.map(|node| NodeRef::from_cell(node, &main_thread));
    let fallback_target = fallback_target.map(|node| NodeRef::from_cell(node, &main_thread));
    run_focusing_steps(
        &mut main_thread,
        new_focus_target,
        fallback_target,
        focus_trigger,
        scroll_into_view,
        focus_visible,
    );
}

/// Fires the focus events, or the blur events, at the focused element of `document` and at its relevant global object,
/// as its page gains system focus where `has_focus` is true, and loses it otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_dispatch_system_focus_events(document: EntryNode<'_>, has_focus: bool) {
    let (mut main_thread, document) = document.enter_to_run_script();
    dispatch_system_focus_events(&mut main_thread, document, has_focus);
}

/// Publishes whether the rows built for `node`, a node of the user agent shadow tree of a text control, sit in the
/// focused text control, which is what a caret is painted inside. The overflow pass reserves a pixel for the caret, so
/// it reads the published answer rather than asking the document who has focus.
///
/// The answer moves only when the focused area does, or when a node arrives in the focused control's shadow tree, and a
/// node in no user agent shadow tree never holds it, so the published set holds one control's shadow tree at a time.
pub(crate) fn publish_is_in_focused_text_control(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    is_in_focused_text_control: bool,
) {
    let read = node.read(main_thread);
    let (Some(style_node), Some(host)) = (read.core().style_node_id(), read.document_core().style_engine_host()) else {
        return;
    };
    crate::layout::layout_changes::set_identity_in_focused_text_control(host, style_node, is_in_focused_text_control);
}
