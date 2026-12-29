/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The details element, https://html.spec.whatwg.org/multipage/interactive-elements.html#the-details-element
//!
//! A details element keeps the slots of its internal shadow tree and its details toggle task tracker in its payload.
//! C++ builds that shadow tree, styles it, and queues and fires the toggle events, which the steps here reach through
//! hooks.

use crate::css::selector::PseudoElementType;
use crate::css::style::arrival_walk::note_awaiting_preparation_for_style_computation;
use crate::dom::entry_node::EntryNode;
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, set_needs_layout_tree_update};
use crate::dom::pseudo_element::set_associated_shadow_host_pseudo_element;
use crate::dom::shadow_root::create_user_agent_shadow_root;
use core::cell::Cell;

use libgc_api::Trace;

use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::element::as_element;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps::ChildrenChangeKind;
use crate::dom::hooks;
use crate::dom::hooks::ToggleTaskTracker;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_core::NodeType;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::slots;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal;
use crate::html::html_element::set_attribute_value;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::html::select_rendering::append;
use crate::stage::MainThread;

/// The raw word of the interned string of the open attribute of details elements.
const OPEN: BorrowedString<'static> = BorrowedString::constant("open");

/// The state of a details element.
#[derive(Trace)]
#[repr(C)]
pub struct DetailsCore {
    /// The slot of the internal shadow tree that takes the first summary element child of the element, from the first
    /// time the element is inserted.
    summary_slot: NodeMember,
    /// The slot of the internal shadow tree that takes the other children of the element.
    descendants_slot: NodeMember,
    /// The task of the details toggle task tracker, as the id of the task in its task queue, or 0 where the tracker is
    /// null.
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#details-toggle-task-tracker
    #[gc(untraced = "a task id holds no cells")]
    toggle_task_id: Cell<u64>,
    /// Whether the old state of the details toggle task tracker is "open", rather than "closed".
    /// https://html.spec.whatwg.org/multipage/interaction.html#toggle-task-old-state
    #[gc(untraced = "a flag holds no cells")]
    toggle_old_state_is_open: Cell<bool>,
}

impl RustPayload for DetailsCore {
    const NAME: &'static str = "HTMLDetailsElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            summary_slot: NodeMember::null(),
            descendants_slot: NodeMember::null(),
            // Every details element has a details toggle task tracker, which is a toggle task tracker or null,
            // initially null.
            toggle_task_id: Cell::new(0),
            toggle_old_state_is_open: Cell::new(false),
        }
    }
}

/// The class of the details elements, whose state is a DetailsCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<DetailsCore>();

/// The core of `details`, a details element.
#[inline(always)]
fn details_core(details: &NodeRef) -> &DetailsCore {
    assert!(details.class_id() == NodeClassId::HTMLDetailsElement);
    // SAFETY: The payload of a details element is a DetailsCore.
    unsafe { details.payload::<DetailsCore>() }
}

fn has_open_attribute(main_thread: &MainThread<'_>, details: NodeRef) -> bool {
    has_attribute(as_element(main_thread, details), ak::fly_string_raw!("open"))
}

/// The value of the name attribute of `details`, where it has one and it is not the empty string.
fn non_empty_name(main_thread: &MainThread<'_>, details: NodeRef) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, details), ak::fly_string_raw!("name"))
        .filter(|name| !name.is_empty())
        .map(|name| name.to_utf16_string())
}

/// Removes the open attribute on `details`.
fn remove_open_attribute(main_thread: &mut MainThread<'_>, details: NodeRef) {
    remove_an_attribute_by_name(main_thread, details, OPEN);
}

/// The first element, in tree order, of the details name group that contains `details`, but for `details` itself,
/// whose name is `name`, that has the open attribute set.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#details-name-group
fn open_member_of_details_name_group(
    main_thread: &MainThread<'_>,
    details: NodeRef,
    name: &ak::Utf16String,
) -> Option<NodeRef> {
    // The details name group that contains a details element a also contains all the other details elements b that
    // fulfill all of the following conditions:
    // - Both a and b are in the same tree.
    // - They both have a name attribute, their name attributes are not the empty string, and the value of a's name
    //   attribute equals the value of b's name attribute.
    let root = details.root();
    core::iter::successors(Some(root), |node| node.next_in_subtree(root))
        .filter(|candidate| *candidate != details && candidate.class_id() == NodeClassId::HTMLDetailsElement)
        .find(|candidate| {
            let element = as_element(main_thread, *candidate);
            attribute(element, ak::fly_string_raw!("name"))
                .is_some_and(|candidate_name| units_equal(candidate_name.units(), name.as_units()))
                && has_attribute(element, ak::fly_string_raw!("open"))
        })
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#ensure-details-exclusivity-by-closing-other-elements-if-needed
fn ensure_details_exclusivity_by_closing_other_elements_if_needed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Assert: element has an open attribute.
    assert!(has_open_attribute(main_thread, element));

    // 2. If element does not have a name attribute, or its name attribute is the empty string, then return.
    let Some(name) = non_empty_name(main_thread, element) else {
        return;
    };

    // 3. Let groupMembers be a list of elements, containing all elements in element's details name group except for
    //    element, in tree order.
    // 4. For each element otherElement of groupMembers:
    //     1. If the open attribute is set on otherElement:
    if let Some(other_element) = open_member_of_details_name_group(main_thread, element, &name) {
        // 1. Assert: otherElement is the only element in groupMembers that has the open attribute set.

        // 2. Remove the open attribute on otherElement.
        remove_open_attribute(main_thread, other_element);

        // 3. Break.
    }
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#ensure-details-exclusivity-by-closing-the-given-element-if-needed
fn ensure_details_exclusivity_by_closing_the_given_element_if_needed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) {
    // 1. If element does not have an open attribute, then return.
    if !has_open_attribute(main_thread, element) {
        return;
    }

    // 2. If element does not have a name attribute, or its name attribute is the empty string, then return.
    let Some(name) = non_empty_name(main_thread, element) else {
        return;
    };

    // 3. Let groupMembers be a list of elements, containing all elements in element's details name group except for
    //    element, in tree order.
    // 4. For each element otherElement of groupMembers:
    //     1. If the open attribute is set on otherElement:
    if open_member_of_details_name_group(main_thread, element, &name).is_some() {
        // 1. Remove the open attribute on element.
        remove_open_attribute(main_thread, element);

        // 2. Break.
    }
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-details-toggle-event-task
fn queue_a_details_toggle_event_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    mut old_state_is_open: bool,
    new_state_is_open: bool,
) {
    let core = details_core(&element);

    // 1. If element's details toggle task tracker is not null, then:
    let task_id = core.toggle_task_id.get();
    if task_id != 0 {
        // 1. Set oldState to element's details toggle task tracker's old state.
        old_state_is_open = core.toggle_old_state_is_open.get();

        // 2. Remove element's details toggle task tracker's task from its task queue.
        hooks::remove_task(main_thread, task_id);

        // 3. Set element's details toggle task tracker to null.
        core.toggle_task_id.set(0);
    }

    // 2. Queue an element task given the DOM manipulation task source and element to run the following steps:
    //     1. Fire an event named toggle at element, using ToggleEvent, with the oldState attribute initialized to
    //        oldState and the newState attribute initialized to newState.
    //     2. Set element's details toggle task tracker to null.
    // NB: C++ runs the task, whose second step calls rust_html_toggle_task_ran().
    let task_id = hooks::queue_toggle_event_task(
        main_thread,
        element,
        ToggleTaskTracker::Details,
        old_state_is_open,
        new_state_is_open,
        None,
    );

    // 3. Set element's details toggle task tracker to a struct with task set to the just-queued task and old state set
    //    to oldState.
    let core = details_core(&element);
    core.toggle_task_id.set(task_id);
    core.toggle_old_state_is_open.set(old_state_is_open);
}

/// The attribute change steps of details elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-details-element:concept-element-attributes-change-ext
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    // The following attribute change steps, given element, localName, oldValue, value, and namespace, are used for all
    // details elements:

    // 1. If namespace is not null, then return.
    if name.namespace().is_some() {
        return;
    }
    let ak::Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };

    // 2. If localName is name, then ensure details exclusivity by closing the given element if needed given element.
    if local_name == b"name" {
        ensure_details_exclusivity_by_closing_the_given_element_if_needed(main_thread, element);
        update_shadow_tree_style(main_thread, element);
    }
    // 3. If localName is open:
    else if local_name == b"open" {
        let has_old_value = old_value.is_some();
        let has_value = has_open_attribute(main_thread, element);
        record_element_state_changed(element, FfiStateFact::Open, has_value);

        // 1. If one of oldValue or value is null and the other is not null, run the following steps, which are known
        //    as the details notification task steps, for this details element:
        // NOTE: When the open attribute is toggled several times in succession, the resulting tasks essentially get
        //       coalesced so that only one event is fired.
        if has_old_value != has_value {
            // 1. If oldValue is null, queue a details toggle event task given the details element, "closed", and
            //    "open".
            // 2. Otherwise, queue a details toggle event task given the details element, "open", and "closed".
            queue_a_details_toggle_event_task(main_thread, element, has_old_value, !has_old_value);
        }

        // 2. If oldValue is null and value is not null, then ensure details exclusivity by closing other elements if
        //    needed given element.
        if !has_old_value && has_value {
            ensure_details_exclusivity_by_closing_other_elements_if_needed(main_thread, element);
        }

        update_shadow_tree_style(main_thread, element);
    }
}

/// The insertion steps of details elements.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#the-details-element:html-element-insertion-steps
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    // The details HTML element insertion steps, given insertedNode, are:

    // 1. Ensure details exclusivity by closing the given element if needed given insertedNode.
    ensure_details_exclusivity_by_closing_the_given_element_if_needed(main_thread, inserted_node);

    // https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements
    // The details element is expected to have an internal shadow tree with three child elements:
    // OPTIMIZATION: Only a connected element is rendered, so the tree is made as the element connects, which runs these
    //               steps again. An element in the contents of a template, or in a fragment it never left, has none.
    if inserted_node.shadow_root().is_none() && inserted_node.is_connected() {
        let document = inserted_node.document();
        let shadow_root = create_user_agent_shadow_root(main_thread, inserted_node, true);

        // - The first child element is a slot that is expected to take the details element's first summary
        //   element child, if any. This element has a single child summary element called the default summary
        //   which has text content that is implementation-defined (and probably locale-specific).
        // OPTIMIZATION: Nearly every details element has a summary element child, which takes the place of the
        //               default summary. So the default summary and the style element that styles it are made
        //               only for an element that has no summary element child as it is prepared for style
        //               computation, see rust_html_details_create_default_summary_if_needed().
        let summary_slot = element_factory::create_html_element(main_thread, document, CreatedElementName::Slot);
        append(main_thread, shadow_root, summary_slot);

        // - The second child element is a slot that is expected to take the details element's remaining
        //   descendants, if any. This element has no contents.
        //   This element is expected to match the '::details-content' pseudo-element.
        let descendants_slot = element_factory::create_html_element(main_thread, document, CreatedElementName::Slot);
        append(main_thread, shadow_root, descendants_slot);
        set_associated_shadow_host_pseudo_element(main_thread, descendants_slot, PseudoElementType::DetailsContent);

        let core = details_core(&inserted_node);
        core.summary_slot.set(Some(summary_slot.pointer()));
        core.descendants_slot.set(Some(descendants_slot.pointer()));
    }
    update_shadow_tree_slots(main_thread, inserted_node);
}

/// The children changed steps of details elements.
pub(crate) fn children_changed_steps(
    main_thread: &mut MainThread<'_>,
    details: NodeRef,
    _: ChildrenChangeKind,
    _: Option<NodeRef>,
    _: Option<NodeRef>,
) {
    update_shadow_tree_slots(main_thread, details);
}

/// Whether `node` is slotted into the second slot of `details`, a details element.
pub(super) fn is_slotted_into_second_slot(node: NodeRef, details: NodeRef) -> bool {
    // SAFETY: The element keeps its slot alive.
    let descendants_slot = unsafe { NodeRef::from_member(&details_core(&details).descendants_slot) };
    descendants_slot.is_some() && node.assigned_slot() == descendants_slot
}

/// Assigns the first summary element child of `details` to the summary slot of its internal shadow tree, and its other
/// children to the descendants slot.
fn update_shadow_tree_slots(main_thread: &mut MainThread<'_>, details: NodeRef) {
    if details.shadow_root().is_none() {
        return;
    }
    let core = details_core(&details);
    // SAFETY: The element keeps its slots alive.
    let (summary_slot, descendants_slot) = unsafe {
        (
            NodeRef::from_member(&core.summary_slot),
            NodeRef::from_member(&core.descendants_slot),
        )
    };
    let (Some(summary_slot), Some(descendants_slot)) = (summary_slot, descendants_slot) else {
        return;
    };

    let children = || details.children();
    let summary = children().find(|child| child.class_id() == NodeClassId::HTMLSummaryElement);
    let summary_assignment: Vec<NodeRef> = summary.into_iter().collect();

    // OPTIMIZATION: The default summary only shows where the element has no summary element child, so it is made only
    //               then, as the element is prepared for style computation. That waits for the parser, which inserts
    //               the element before its children. Once made, the default summary is kept.
    if summary.is_none() && summary_slot.first_child().is_none() && details.is_connected() {
        note_awaiting_preparation_for_style_computation(main_thread, details);
    }

    // NB: Only the details element's children can be assigned to its slots.
    let descendants_assignment: Vec<NodeRef> = children()
        .filter(|child| Some(*child) != summary)
        .filter(|child| {
            matches!(
                child.node_type(),
                NodeType::ELEMENT_NODE | NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE
            )
        })
        .collect();

    slots::assign(main_thread, summary_slot, &summary_assignment);
    slots::assign(main_thread, descendants_slot, &descendants_assignment);

    update_shadow_tree_style(main_thread, details);
}

/// Whether `details` has its internal shadow tree but no default summary in it, and no summary element child that takes
/// the place of the default summary.
fn needs_default_summary(details: NodeRef) -> bool {
    // SAFETY: The element keeps its slots alive.
    let Some(summary_slot) = (unsafe { NodeRef::from_member(&details_core(&details).summary_slot) }) else {
        return false;
    };
    if summary_slot.first_child().is_some() {
        return false;
    }
    !details
        .children()
        .any(|child| child.class_id() == NodeClassId::HTMLSummaryElement)
}

/// Gives the internal shadow tree of `details`, a details element, its default summary, where it needs one and has
/// none yet. C++ calls this as it prepares the element for style computation.
///
/// # Safety
///
/// The element must be a live details element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_details_create_default_summary_if_needed(details: EntryNode<'_>) {
    let (mut main_thread, details) = details.enter();
    if !needs_default_summary(details) {
        return;
    }
    let main_thread = &mut main_thread;
    let document = details.document();
    let shadow_root = details
        .shadow_root()
        .expect("a details element with a summary slot has its shadow tree");
    // SAFETY: The element keeps its slots alive.
    let summary_slot = unsafe { NodeRef::from_member(&details_core(&details).summary_slot) }
        .expect("a details element that needs a default summary has a summary slot");

    // NB: The default summary is the child of the first child element of the internal shadow tree, the slot that takes
    //     the summary.
    let default_summary = element_factory::create_html_element(main_thread, document, CreatedElementName::Summary);
    let default_summary_text = create_text(main_thread, details, ak::Utf16String::from_ascii(b"Details"));
    append(main_thread, default_summary, default_summary_text);
    append(main_thread, summary_slot, default_summary);

    // - The third child element is either a link or style element with the following styles for the default
    //   summary:
    let style = element_factory::create_html_element(main_thread, document, CreatedElementName::Style);
    let style_text = create_text(
        main_thread,
        details,
        ak::Utf16String::from_ascii(DEFAULT_SUMMARY_STYLE.as_bytes()),
    );
    append(main_thread, style, style_text);
    append(main_thread, shadow_root, style);
}

/// The styles of the default summary of the internal shadow tree of a details element.
const DEFAULT_SUMMARY_STYLE: &str = r#"
        :host summary {
            display: list-item;
            counter-increment: list-item 0;
            list-style: disclosure-closed inside;
        }
        :host([open]) summary {
            list-style-type: disclosure-open;
        }
    "#;

/// Has the descendants slot of the internal shadow tree of `details` show or hide the content of the element as it is
/// open or closed.
/// https://html.spec.whatwg.org/multipage/rendering.html#the-details-and-summary-elements:the-details-element-6
fn update_shadow_tree_style(main_thread: &mut MainThread<'_>, details: NodeRef) {
    let Some(shadow_root) = details.shadow_root() else {
        return;
    };
    let is_open = has_open_attribute(main_thread, details);
    // SAFETY: The element keeps its slots alive.
    let descendants_slot = unsafe { NodeRef::from_member(&details_core(&details).descendants_slot) }
        .expect("a details element with its shadow tree has a descendants slot");

    // This element is expected to have its style attribute set to "display: block; content-visibility: hidden;"
    // when the details element does not have an open attribute. When it does have the open attribute, the style
    // attribute is expected to be set to "display: block;".
    let style = if is_open {
        "\n            display: block;\n        "
    } else {
        "\n            display: block;\n            content-visibility: hidden;\n        "
    };
    set_attribute_value(
        main_thread,
        descendants_slot,
        const { BorrowedString::constant("style") },
        ak::Utf16String::from_ascii(style.as_bytes()),
    );
    set_needs_layout_tree_update(
        main_thread,
        shadow_root,
        LayoutTreeUpdateReason::DetailsElementOpenedOrClosed,
    );
}

/// The second step of the task that a details toggle event task queued, which sets the details toggle task tracker of
/// `details` to null.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-details-toggle-event-task
pub(crate) fn toggle_task_ran(details: NodeRef) {
    // 2. Set element's details toggle task tracker to null.
    details_core(&details).toggle_task_id.set(0);
}
