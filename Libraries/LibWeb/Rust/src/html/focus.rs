/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Focusable areas, focus delegates, the dialog and popover focusing steps, and sequential focus navigation.
//! https://html.spec.whatwg.org/multipage/interaction.html#focus
//!
//! Whether an element is focusable at all depends on its rendering, which C++ works out, as it runs the focusing steps
//! and the focus update steps, which reach navigables and their pages. Both are reached through hooks.

use crate::dom::element_core::ELEMENT_IS_INERT;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::hooks;
use crate::dom::hooks::FocusStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::queries::is_before;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::slots;
use crate::dom::top_layer;
use crate::html::dialog;
use crate::html::input_state::type_state;
use crate::html::microsyntaxes::parse_integer_units;
use crate::html::popover;
use crate::html::presentational_hints::attribute;
use crate::html::radio_button_group::checked_element_in_group;
use crate::html::radio_button_group::push_radio_button_group_members;
use crate::html::radio_button_group::push_radio_button_group_members_in_any_order;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// What causes a focus, as HTML::FocusTrigger numbers them.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum FocusTrigger {
    Click,
    Key,
    Script,
    Other,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-direction
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum SequentialFocusDirection {
    Forward,
    Backward,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#selection-mechanism
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum SelectionMechanism {
    Dom,
    Sequential,
}

/// Whether `element`, an element, has an attribute whose qualified name is `name`.
fn has_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: &str) -> bool {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    attribute(element, name).is_some()
}

/// Whether `node` is an HTML element whose inert flag is set.
fn is_inert_html_element(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
        && node
            .element_core()
            .is_some_and(|core| core.flags() & ELEMENT_IS_INERT != 0)
}

/// Whether `node` is inert, as DOM::Node::is_inert() works it out: an HTML element is inert where its inert flag is set,
/// which takes the inert attributes of its ancestors and a modal dialog that blocks the document into account. Any other
/// node is inert where its nearest flat tree ancestor that is an HTML element is, or, with none, where it is connected to
/// a document blocked by a modal dialog, as an unassigned slottable whose flat tree ends short of the document is.
fn is_inert(node: NodeRef) -> bool {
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
    // NB: The shapes of area elements in an image map have their associated img element as their DOM anchor, so
    //     inertness applies to the image rather than the area element. HTMLElement::is_focusable() accounts for the
    //     inertness of the associated image.
    if node.class_id().is_a(NodeClassId::HTMLAreaElement) {
        return false;
    }

    is_inert(node)
}

/// Whether `node` is a focusable area.
/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub(crate) fn is_focusable_area(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return hooks::focus_step(main_thread, node, FocusStep::HasFocusableViewport).0;
    }

    // NB: Only elements are focusable, so no other node needs to ask C++.
    if !node.is_element() {
        return false;
    }

    if is_inert_for_focus(node) {
        return false;
    }

    if shadow_root_delegating_focus(node).is_some() {
        return false;
    }

    hooks::focus_step(main_thread, node, FocusStep::IsFocusable).0
}

/// https://html.spec.whatwg.org/multipage/interaction.html#autofocus-delegate
fn autofocus_delegate(
    main_thread: &mut MainThread<'_>,
    focus_target: NodeRef,
    focus_trigger: FocusTrigger,
) -> Option<NodeRef> {
    // 1. For each descendant descendant of focus target, in tree order:
    let mut next = focus_target.first_child();
    while let Some(descendant) = next {
        next = descendant.next_in_subtree(focus_target);

        // 1. If descendant does not have an autofocus content attribute, then continue.
        if !descendant.is_element() || !has_attribute(main_thread, descendant, "autofocus") {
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
    main_thread: &mut MainThread<'_>,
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

/// The document element of `document`.
fn document_element(document: NodeRef) -> Option<NodeRef> {
    core::iter::successors(document.first_child(), |child| child.next_sibling()).find(|child| child.is_element())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#get-the-focusable-area
pub(crate) fn get_the_focusable_area(
    main_thread: &mut MainThread<'_>,
    focus_target: NodeRef,
    focus_trigger: FocusTrigger,
) -> Option<NodeRef> {
    // FIXME: Implement the rest of the get the focusable area algorithm.
    if !focus_target.is_element() {
        return None;
    }

    // If focus target is the document element of its Document, return the Document's viewport.
    let document = focus_target.document();
    if document_element(document) == Some(focus_target)
        && hooks::focus_step(main_thread, document, FocusStep::HasFocusableViewport).0
    {
        return Some(document);
    }

    // If focus target is a navigable container with a non-null content navigable, return the
    // navigable container's content navigable's active document.
    if focus_target.class_id().is_a(NodeClassId::NavigableContainer) && !is_inert_for_focus(focus_target) {
        // NB: C++ checks that the container meets the rendering requirements of a focusable area. The active document of
        //     a navigable another process hosts is there; the focusing steps focus it through its container.
        let (has_content_navigable, focusable_area) =
            hooks::focus_step(main_thread, focus_target, FocusStep::ContentNavigableFocusableArea);
        if has_content_navigable {
            return focusable_area;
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
        let (_, focused_element) = hooks::focus_step(main_thread, document, FocusStep::CurrentlyFocusedAreaOfFocusRoot);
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
    // 9. Empty topDocument's autofocus candidates.
    // 10. Set topDocument's autofocus processed flag to true.
    // NB: C++ takes these steps, as it keeps the navigables.
    hooks::focus_step(main_thread, control, FocusStep::ClearAutofocusCandidatesOfTopDocument);
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dialog-focusing-steps
pub(crate) fn run_dialog_focusing_steps(main_thread: &mut MainThread<'_>, subject: NodeRef) {
    // 1. If the allow focus steps given subject's node document return false, then return.
    if !hooks::focus_step(main_thread, subject.document(), FocusStep::AllowFocus).0 {
        return;
    }

    // 2. Let control be null
    // 3. If subject has the autofocus attribute, then set control to subject.
    // 4. If control is null, then set control to the focus delegate of subject.
    // 5. If control is null, then set control to subject.
    let control = if has_attribute(main_thread, subject, "autofocus") {
        subject
    } else {
        focus_delegate(main_thread, subject, FocusTrigger::Other).unwrap_or(subject)
    };

    // 6. Run the focusing steps for control.
    hooks::run_focusing_steps(main_thread, control);

    clear_autofocus_candidates_of_top_document(main_thread, control);
}

/// https://html.spec.whatwg.org/multipage/popover.html#popover-focusing-steps
pub(crate) fn run_popover_focusing_steps(main_thread: &mut MainThread<'_>, subject: NodeRef) {
    // 1. If the allow focus steps given subject's node document return false, then return.
    if !hooks::focus_step(main_thread, subject.document(), FocusStep::AllowFocus).0 {
        return;
    }

    // 2. If subject is a dialog element, then run the dialog focusing steps given subject and return.
    if subject.class_id().is_a(NodeClassId::HTMLDialogElement) {
        run_dialog_focusing_steps(main_thread, subject);
        return;
    }

    // 3. If subject has the autofocus attribute, then let control be subject.
    // 4. Otherwise, let control be the autofocus delegate for subject given "other".
    let control = if has_attribute(main_thread, subject, "autofocus") {
        Some(subject)
    } else {
        autofocus_delegate(main_thread, subject, FocusTrigger::Other)
    };

    // 5. If control is null, then return.
    let Some(control) = control else {
        return;
    };

    // 6. Run the focusing steps given control.
    hooks::run_focusing_steps(main_thread, control);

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
fn is_sequential_focus_navigation_focusable_area(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // INTEROP: A slot with a tabindex attribute is a focusable area in the spec, but browsers never focus a slot
    //          through sequential focus navigation. We match them.
    if element.class_id().is_a(NodeClassId::HTMLSlotElement) {
        return false;
    }
    is_focusable_area(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#tabindex-value
fn tabindex_value(main_thread: &MainThread<'_>, element: NodeRef) -> Option<i32> {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    parse_integer_units(attribute(element, "tabindex")?.units())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequentially-focusable
fn is_sequentially_focusable(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // NB: A focusable area is sequentially focusable unless its tabindex value is a negative integer.
    if !node.is_element() || !is_focusable_area(main_thread, node) {
        return false;
    }
    tabindex_value(main_thread, node).unwrap_or(0) >= 0
}

/// https://html.spec.whatwg.org/multipage/interaction.html#tabindex-ordered-focus-navigation-scope
fn tabindex_ordered_focus_navigation_scope(
    main_thread: &mut MainThread<'_>,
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
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|scope| {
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
}

/// https://html.spec.whatwg.org/multipage/interaction.html#flattened-tabindex-ordered-focus-navigation-scope
fn append_flattened_tabindex_ordered_focus_navigation_scope(
    main_thread: &mut MainThread<'_>,
    owner: NodeRef,
    result: &mut RootedNodes<'_>,
) {
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|ordered| {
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
}

/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-order
fn sequential_focus_navigation_order(main_thread: &mut MainThread<'_>, document: NodeRef, order: &mut RootedNodes<'_>) {
    // Each Document has a sequential focus navigation order, which orders some or all of the focusable areas in the
    // Document relative to each other. Its contents and ordering are given by the flattened tabindex-ordered focus
    // navigation scope of the Document.
    append_flattened_tabindex_ordered_focus_navigation_scope(main_thread, document, order);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#suitable-sequentially-focusable-area
fn is_suitable_sequentially_focusable_area(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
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
fn is_passed_over_radio_button(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    if element.class_id() != NodeClassId::HTMLInputElement || type_state(element) != INPUT_TYPE_STATE_RADIO_BUTTON {
        return false;
    }
    if let Some(checked) = checked_element_in_group(main_thread, element)
        && is_sequentially_focusable(main_thread, checked)
    {
        return checked != element;
    }
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|members| {
            push_radio_button_group_members_in_any_order(main_thread, element, members);
            (0..members.len()).map(|index| members.get(index)).any(|member| {
                member != element
                    && member.read(main_thread).is_preceding(element.read(main_thread))
                    && is_sequentially_focusable(main_thread, member)
            })
        })
    }
}

/// The member of the radio button group of `input`, a radio button, that the arrow keys move the focus to: the next
/// focusable member in tree order if `forward`, else the previous one, wrapping around at either end.
pub(crate) fn radio_button_group_neighbor(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    forward: bool,
) -> Option<NodeRef> {
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|members| {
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
}

/// Calls `callback` with each shadow-including inclusive descendant of `node`, in shadow-including tree order, until it
/// answers true, and answers whether it did.
fn shadow_including_inclusive_descendants_until(node: NodeRef, callback: &mut impl FnMut(NodeRef) -> bool) -> bool {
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
    main_thread: &mut MainThread<'_>,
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
        // SAFETY: The call is made on the main thread.
        candidate = unsafe {
            with_rooted_node_list(|order| {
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
            })
        };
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
        // SAFETY: The call is made on the main thread.
        candidate = unsafe {
            with_rooted_node_list(|order| {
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
            })
        };
    }

    // FIXME: 2. If candidate is a navigable container with a non-null content navigable:
    //           1. Let recursive candidate be the result of running the sequential navigation search algorithm with
    //              candidate's content navigable, direction, and "sequential".
    //           2. If recursive candidate is null, then return the result of running the sequential navigation search
    //              algorithm with candidate, direction, and selection mechanism.
    //           3. Otherwise, set candidate to recursive candidate.

    // 3. Return candidate.
    candidate
}

/// Whether `node` is in its node document's sequential focus navigation order.
pub(crate) fn is_in_sequential_focus_navigation_order(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|order| {
            sequential_focus_navigation_order(main_thread, node.document(), order);
            order.as_slice().contains(&node)
        })
    }
}

/// Whether `node` is a focusable area.
/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_focusable_area(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    is_focusable_area(&mut main_thread, node)
}

/// Whether the DOM anchor of `node` is inert, as the focusing steps need it.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_inert_for_focus(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    is_inert_for_focus(node)
}

/// The result of getting the focusable area for `focus_target` given `focus_trigger`, or null.
/// https://html.spec.whatwg.org/multipage/interaction.html#get-the-focusable-area
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_get_the_focusable_area(
    focus_target: &NodeCell,
    focus_trigger: FocusTrigger,
) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let focus_target = unsafe { NodeRef::from_cell(focus_target, &main_thread) };
    get_the_focusable_area(&mut main_thread, focus_target, focus_trigger).map_or(core::ptr::null(), |focusable_area| {
        core::ptr::from_ref(focusable_area.cell())
    })
}

/// The result of running the sequential navigation search algorithm with `starting_point`, or the navigable whose
/// active document it is where `starting_point_is_navigable` says so, `direction` and `selection_mechanism`, or null.
/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-navigation-search-algorithm
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_sequential_navigation_search(
    starting_point: &NodeCell,
    starting_point_is_navigable: bool,
    direction: SequentialFocusDirection,
    selection_mechanism: SelectionMechanism,
) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let starting_point = unsafe { NodeRef::from_cell(starting_point, &main_thread) };
    sequential_navigation_search(
        &mut main_thread,
        starting_point,
        starting_point_is_navigable,
        direction,
        selection_mechanism,
    )
    .map_or(core::ptr::null(), |candidate| core::ptr::from_ref(candidate.cell()))
}

/// Whether `node` is in its node document's sequential focus navigation order.
/// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-order
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_in_sequential_focus_navigation_order(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    is_in_sequential_focus_navigation_order(&mut main_thread, node)
}

/// The member of the radio button group of `input` that the arrow keys move the focus to, or null, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_radio_button_group_neighbor(input: &NodeCell, forward: bool) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    radio_button_group_neighbor(&mut main_thread, input, forward)
        .map_or(core::ptr::null(), |neighbor| neighbor.cell() as *const NodeCell)
}
