/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which nodes the insertion steps, the removing steps and the moving steps have nothing to do for, read from the cores,
//! so that the DOM algorithms in Rust do not call into C++ to run them.
//!
//! Most nodes that join, leave or move within a tree that is not connected are text, comments and elements of classes
//! whose steps only keep state that is about connected trees: the style engine's records, the document's registries,
//! focus, fullscreen, animations, custom element reactions. What is left for them is inherited state, which a node
//! takes from its parent wherever its tree is: whether it is editable, inert, or inside a blocking wheel event handler.
//! When none of that changes either, the steps are skipped. The editable flag, which the cores keep, is written here
//! instead.
//!
//! The steps are those of DOM::Node, DOM::Element and html/html_element.rs. The steps a class adds of its own, or that a
//! form-associated, body or frameset element has, its NODE_CLASS_HAS_* bits say (see node_class.rs), which
//! DOM/NodeClassSteps.cpp works out from the class's overrides, and where it also makes sure that character data and
//! doctypes add none. A form-associated custom element has ELEMENT_IS_FORM_ASSOCIATED_CUSTOM. What the steps do for a
//! node that is not connected, and why that is nothing under the conditions below:
//!
//! - Node::inserted() sets the node's connected flag from its parent's, which is false, and it is already false. What
//!   it records for the style engine and the page, and the paint facts it publishes, are for a connected node or a node
//!   with an identity in the style engine, which is only ever given to a connected node. The editable flag is
//!   inherited from the parent unless the element has a contenteditable state of its own, and the blocking wheel event
//!   handler state is only worked out in a document that may have such a handler.
//! - Node::removed_from() clears the connected flag, which is clear, and the editable flag, and does the rest for a
//!   connected parent, a shadow root, or the focused area of the document, which is connected.
//! - Element::inserted() does its work for a connected element, besides settling the counter style scope of a shadow
//!   host. Element::removed_from() does its work for an element whose old root is connected, besides taking an element
//!   with an ID out of the shadow root it left, settling the counter style scope of a shadow host, and clearing the
//!   styles of the element and its synthetic pseudo-elements. An element only takes a style while it has an identity in
//!   the style engine, and drops it in the removing steps that run as it disconnects. Fullscreen elements and the
//!   animations it plays or cancels are connected.
//! - The insertion steps of an HTML element also make it inert if the nearest HTML element of the parent is inert. Its
//!   removing steps only recompute inertness for an inert element. A popover that shows is connected.
//! - Node::moved_from() recomputes the editable flag and the blocking wheel event handler state as Node::inserted()
//!   does, and publishes the paint facts of a node with an identity in the style engine. Element::moved_from() does
//!   its work for a connected element, a shadow host, and the element a move starts from, whose subtree's
//!   form-associated elements it repositions in their forms. The moving steps of an HTML element make it inert, or no
//!   longer inert, where it is not inert and the nearest HTML element of its new parent is, or the other way around.
//! - What runs the steps also enqueues custom element reactions for connected elements, see insert.rs and remove.rs, and
//!   cancels the animations of elements the style engine tracked, which are connected.

use core::ptr::NonNull;

use super::element_core::ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION;
use super::element_core::ELEMENT_HAS_CONTENT_EDITABLE_STATE;
use super::element_core::ELEMENT_IS_CUSTOM;
use super::element_core::ELEMENT_IS_FORM_ASSOCIATED_CUSTOM;
use super::element_core::ELEMENT_IS_INERT;
use super::element_core::ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS;
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::hooks::IsSubtreeRoot;
use super::hooks::RemovalFacts;
use super::node::NodeCell;
use super::node_class::NODE_CLASS_HAS_ADOPTING_STEPS;
use super::node_class::NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS;
use super::node_class::NODE_CLASS_HAS_INSERTION_STEPS;
use super::node_class::NODE_CLASS_HAS_MOVING_STEPS;
use super::node_class::NODE_CLASS_HAS_POST_CONNECTION_STEPS;
use super::node_class::NODE_CLASS_HAS_REMOVING_STEPS;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::prefix::CONTENT_EDITABLE_STATE_INHERIT;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::qualified_name::LOCAL_NAME_IS_READ_BY_CONNECTING_ELEMENT;
use super::remove::DescendantRemoval;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::directionality::has_auto_directionality;
use crate::html::inertness::nearest_html_element_is_inert;
use crate::html::radio_button_group;
use crate::html::text_control::INPUT_PICKER_IS_OPEN;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;

/// Whether the node's class has no insertion or removing steps beyond those of every node, which is so for the nodes
/// that are no element, document, DocumentFragment or Attr.
#[inline(always)]
fn is_character_data_or_doctype(node: NodeRef) -> bool {
    matches!(
        node.node_type(),
        NodeType::TEXT_NODE
            | NodeType::CDATA_SECTION_NODE
            | NodeType::PROCESSING_INSTRUCTION_NODE
            | NodeType::COMMENT_NODE
            | NodeType::DOCUMENT_TYPE_NODE
    )
}

/// Whether, while disconnected, `element` has none of the steps `class_steps` beyond those of every element and
/// every HTML element, and those have nothing to do for it besides what they would do to the editable flag.
/// An insertion or move can make an HTML element inert if it inherits inertness from `new_parent`.
#[inline(always)]
fn element_steps_do_nothing(element: NodeRef, new_parent: Option<NodeRef>, class_steps: u16, extra_flags: u8) -> bool {
    let Some(core) = element.element_core() else {
        return false;
    };
    if element.class_id().steps() & class_steps != 0 {
        return false;
    }
    let flags = core.flags();
    if flags & (ELEMENT_IS_FORM_ASSOCIATED_CUSTOM | ELEMENT_HAS_CONTENT_EDITABLE_STATE | extra_flags) != 0
        || core.shadow_root().is_some()
    {
        return false;
    }
    !element.class_id().is_a(NodeClassId::HTMLElement) || !new_parent.is_some_and(nearest_html_element_is_inert)
}

/// Whether the children of `parent` may be transferred, and if so, what
/// remains to be done when removing them. The caller excludes top layer
/// elements, and a shadow host fails before we would have to visit its tree.
pub(super) fn check_for_transfer(parent: NodeRef) -> Option<DescendantRemoval> {
    let document = parent.document_core();
    let mut only_disconnect =
        !document.has_form_or_fieldset_element() && !document.has_element_with_auto_directionality();
    let focused_area = document.focused_area();
    for node in parent.descendants() {
        if !can_skip_temporary_fragment(node) {
            return None;
        }
        // NB: Keep these checks in sync with try_finish_element_removing_steps()
        //     and character_data_removing_steps_do_nothing().
        if only_disconnect {
            only_disconnect = Some(node) != focused_area
                && node.rare_data().is_null()
                && node.element_core().is_none_or(|element| element.id().is_none());
        }
    }
    Some(if only_disconnect {
        DescendantRemoval::DisconnectOnly
    } else {
        DescendantRemoval::RunSteps
    })
}

/// Whether a node can pass through an unobservable DocumentFragment without running
/// script or changing state there. Called before removal, while the node is still
/// connected. The caller handles removal, adoption and final insertion.
/// https://dom.spec.whatwg.org/#convert-nodes-into-a-node
fn can_skip_temporary_fragment(node: NodeRef) -> bool {
    if node.core().is_in_editable_subtree() || node.core().style_node_id().is_some() {
        return false;
    }
    if matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::COMMENT_NODE) {
        return true;
    }
    let Some(prefix) = node.html_element_prefix() else {
        return false;
    };
    let class = node.class_id();
    if matches!(class, NodeClassId::HTMLSlotElement | NodeClassId::HTMLFormElement)
        || prefix.element.custom_element_state.get() != CUSTOM_ELEMENT_STATE_UNCUSTOMIZED
        || !element_steps_do_nothing(
            node,
            None,
            NODE_CLASS_HAS_POST_CONNECTION_STEPS,
            ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS | ELEMENT_IS_INERT,
        )
    {
        return false;
    }
    // SAFETY: The caller holds the node alive and nothing changes it during this walk.
    if prefix.popover_is_showing()
        || unsafe { prefix.element.has_animations() || prefix.element.installed_style().is_some() }
    {
        return false;
    }

    if class.steps() & (NODE_CLASS_HAS_INSERTION_STEPS | NODE_CLASS_HAS_REMOVING_STEPS | NODE_CLASS_HAS_ADOPTING_STEPS)
        == 0
    {
        return true;
    }
    // NB: A control cannot gain a form owner in the fragment, since the
    //     checks above exclude forms. A radio group would need updating there.
    is_unowned_control_with_no_removing_steps(node)
}

/// Whether the insertion steps with `node`, which is in a subtree that has just joined its parent's children, and the
/// steps of inserting nodes that come with them, have nothing to do. If so, does what they would do to the editable
/// flag, which is to clear it. See the module documentation.
/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub(super) fn insertion_steps_do_nothing(node: NodeRef) -> bool {
    // NB: A shadow root, which has no parent, takes its connectedness from its host and has steps of its own.
    let Some(parent) = node.parent() else {
        return false;
    };
    if node.is_connected() || parent.is_connected() || parent.core().is_in_editable_subtree() {
        return false;
    }
    if node.core().style_node_id().is_some() || node.document_core().may_have_blocking_wheel_event_listener() {
        return false;
    }
    if !is_character_data_or_doctype(node) {
        // A detached button or input resets its form owner to its nearest form ancestor, even with a form
        // attribute. With neither an owner nor a form ancestor there is no change. Neither the control nor
        // its fieldsets can publish validity or placeholder state while detached. A radio button still has to
        // join its group. See the insertion steps in html_element.rs and html_input_element.rs.
        if node.class_id().steps() & NODE_CLASS_HAS_INSERTION_STEPS != 0
            && (!is_unowned_control_outside_radio_group(node)
                || has_ancestor_of_class(node, &[NodeClassId::HTMLFormElement]))
        {
            return false;
        }
        // NB: The post-connection steps of a node are only collected where its insertion steps run.
        if !element_steps_do_nothing(node, Some(parent), NODE_CLASS_HAS_POST_CONNECTION_STEPS, 0) {
            return false;
        }
    }
    node.core().set_in_editable_subtree(false);
    true
}

/// What the tests for the nodes of a subtree that has just connected inside the scope of the callback for the DOM's
/// insertions into a connected parent (see RustDOMHooks::inserted_into_connected_children() in DOM/Node.cpp) read that
/// is the same for every node of the subtree: what the content blocker has, facts of
/// the node document, which every node of the subtree shares, and whether the arrival of the subtree's root is
/// recorded.
///
/// NB: Only C++ changes the facts of the document, so the walk over the subtree works them out again after each call it
///     makes into C++, see run_insertion_steps_for_subtree() in insert.rs.
#[derive(Clone, Copy)]
pub(super) struct ConnectingSubtreeFacts {
    /// Whether the content blocker has cosmetic rules.
    content_blocker_has_cosmetic_rules: bool,
    /// Whether the document may have no blocking wheel event handler, and a connecting node that waits to arrive with
    /// its parent element needs no arrival of its own recorded.
    document_lets_nodes_arrive_with_parent_elements: bool,
    /// Whether an element with auto directionality has ever been connected in the document.
    document_has_element_with_auto_directionality: bool,
    /// Whether the document has no style engine or the subtree root was already recorded as waiting to arrive.
    /// See RustDOMHooks::inserted_into_connected_children() in DOM/Node.cpp.
    subtree_root_needs_no_arrival: bool,
}

impl ConnectingSubtreeFacts {
    /// The facts for the subtree that `node`, which has just connected, heads, where the content blocker has cosmetic
    /// rules if `content_blocker_has_cosmetic_rules` says so, and `node` was recorded as waiting to arrive as it
    /// connected if `subtree_root_waits_to_arrive` says so.
    pub(super) fn of(
        node: NodeRef,
        content_blocker_has_cosmetic_rules: bool,
        subtree_root_waits_to_arrive: bool,
    ) -> Self {
        let document = node.document_core();
        // NB: In a document without a style engine even the root has no arrival to record.
        //     See tracking_host() in css/style/arrivals.rs.
        let no_arrivals = document.style_engine_host().is_none();
        Self {
            content_blocker_has_cosmetic_rules,
            document_lets_nodes_arrive_with_parent_elements: !document.may_have_blocking_wheel_event_listener()
                && (no_arrivals || document.arrivals_wait_with_parent_elements()),
            document_has_element_with_auto_directionality: document.has_element_with_auto_directionality(),
            subtree_root_needs_no_arrival: no_arrivals || subtree_root_waits_to_arrive,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ConnectionMode {
    /// Check the parent directly, including after insertion steps that can change the tree.
    General,
    /// The first walk visits parents first. Each parent inside the subtree has already passed
    /// the checks for a non-inert, non-editable HTML element without a style identity or shadow root.
    PlainPrefix,
}

/// Whether the insertion steps with `node`, which is in a subtree that has just connected and whose
/// insertion steps the callback for the DOM's insertions into a connected parent serves (see
/// RustDOMHooks::inserted_into_connected_children() in DOM/Node.cpp), have nothing to do for a text or comment node.
/// `facts` are those of the subtree.
///
/// Both have the steps of Node::inserted() in DOM/Node.cpp. What the callback that runs them does besides is for
/// elements and shadow roots.
///
/// - The callback already told the page about the root, even where this node is the root.
/// - The editable flag is recomputed where the node or its parent is in an editable subtree, and the blocking wheel
///   event handler state is only worked out in a document that may have such a handler.
/// - In a document with a style engine, text without an identity records its arrival unless it waits with its parent, an
///   element without an identity, while the style engine notes arrivals, has no deferred geometry transaction, and has
///   no children waiting in a display:none subtree, which the document's core tells.
/// - Only text can affect whether the parent matches :empty or change the direction of a dir=auto ancestor.
/// - It publishes paint facts, including the focused text control state in a shadow tree, only for a node with an
///   identity in the style engine. See publish_is_in_focused_text_control() in html/focus.rs.
///
/// https://dom.spec.whatwg.org/#concept-node-insert-ext
#[inline]
pub(super) fn connecting_character_data_insertion_steps_do_nothing(
    node: NodeRef,
    facts: &ConnectingSubtreeFacts,
    mode: ConnectionMode,
) -> bool {
    if !matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::COMMENT_NODE) {
        return false;
    }
    if !facts.document_lets_nodes_arrive_with_parent_elements || node.core().style_node_id().is_some() {
        return false;
    }
    if node.node_type() == NodeType::TEXT_NODE && facts.document_has_element_with_auto_directionality {
        return false;
    }
    // NB: Text and comment roots are handled before the first walk.
    if mode == ConnectionMode::PlainPrefix {
        return !node.core().is_in_editable_subtree();
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    if node.node_type() == NodeType::TEXT_NODE
        && (parent.element_core().is_none() || parent.core().style_node_id().is_some())
    {
        return false;
    }
    !node.core().is_in_editable_subtree() && !parent.core().is_in_editable_subtree()
}

/// Has the document of `node`, which has just connected, note that an element with auto directionality was connected
/// where it is one.
pub(super) fn note_connected_auto_directionality(main_thread: &MainThread<'_>, node: NodeRef) {
    let Some(core) = node.element_core() else {
        return;
    };
    // OPTIMIZATION: Only a bdi element or an element with a dir attribute can have auto directionality.
    if !core.has_bdi_local_name() && !core.may_have_dir_attribute() {
        return;
    }
    if has_auto_directionality(main_thread, node) {
        node.document_core().set_has_element_with_auto_directionality();
    }
}

unsafe extern "C" {
    fn web_dom_element_run_pointer_lock_removing_steps(element: NonNull<NodeCell>);

    /// Whether the subtree joined a parent with no inclusive form or fieldset ancestor.
    fn web_dom_subtree_is_outside_forms_and_fieldsets(subtree_root: &NodeCell) -> bool;
}

/// Whether `node` is a button or input with no previous form owner or radio group to update.
/// A control keeps its previous form owner and parser-inserted flag in rare data.
#[inline]
fn is_unowned_control_outside_radio_group(node: NodeRef) -> bool {
    let class = node.class_id();
    matches!(class, NodeClassId::HTMLInputElement | NodeClassId::HTMLButtonElement)
        && node.rare_data().is_null()
        && (class != NodeClassId::HTMLInputElement || !radio_button_group::needs_registration_update(node))
}

fn can_skip_form_control_insertion_steps(node: NodeRef, subtree_root: NodeRef) -> bool {
    if !is_unowned_control_outside_radio_group(node) {
        return false;
    }
    if !node.document_core().has_form_or_fieldset_element() {
        return true;
    }

    // OPTIMIZATION: Before the first insertion step that needs C++, the walk in insert.rs
    //               checks each node before marking it connected. No form, fieldset or
    //               shadow host can precede this control in that prefix, since those
    //               have insertion steps. Only the ancestors above the subtree can
    //               matter, which the insertion scope remembers across sibling subtrees.
    if node.is_connected() {
        return false;
    }
    // SAFETY: The subtree root is live for the walk. The scope only reads the tree.
    unsafe { web_dom_subtree_is_outside_forms_and_fieldsets(subtree_root.cell()) }
}

// HTMLInputElement::removed_from() also closes any open data list suggestions.
#[inline]
fn is_unowned_control_with_no_removing_steps(node: NodeRef) -> bool {
    is_unowned_control_outside_radio_group(node)
        && (node.class_id() != NodeClassId::HTMLInputElement || !text_control_core(&node).has(INPUT_PICKER_IS_OPEN))
}

/// Whether the insertion steps with `node`, which is in a subtree that has just connected and whose insertion steps the
/// callback for the DOM's insertions into a connected parent serves (see
/// RustDOMHooks::inserted_into_connected_children() in DOM/Node.cpp), have nothing to do because it is a plain HTML
/// element. `facts` are those of the subtree rooted at `subtree_root`, see ConnectingSubtreeFacts.
///
/// The insertion steps of an HTML element whose class has none of its own are those of DOM::Node, DOM::Element,
/// HTML::HTMLOrSVGOrMathMLElement and HTML::HTMLElement, after which insert.rs does the steps of custom
/// elements. They do the same for the root of such a subtree as for an element below it, but for the page and
/// the arrival, as said below. For a connected HTML element in such a subtree:
///
/// - The page hears of the change from the callback, for the root alone, before the insertion steps would run.
/// - The editable flag is recomputed where the element or its parent is in an editable subtree, or the element's
///   contenteditable attribute is in a state other than "inherit", and the blocking wheel event handler state is only
///   worked out in a document that may have such a handler.
/// - In a document with a style engine, an element without an identity records its arrival unless it waits with its parent,
///   an element without an identity, or it is the root and was recorded as waiting to arrive as it connected, while the
///   style engine notes arrivals, has no deferred geometry transaction, and has no children waiting in a display:none
///   subtree, which the document's core tells. A slot also has its parent's style invalidated.
/// - It publishes paint facts, including the focused text control state in a shadow tree, only for an element with
///   an identity in the style engine. See publish_is_in_focused_text_control() in html/focus.rs.
/// - It checks the declarations of a style attribute that awaits its Content Security Policy check, which only an
///   element with a style attribute has, notes a dirty style attribute, and brings in the user agent style sheet for
///   an SVG or MathML element. It notes auto directionality, which only a bdi element or an
///   element with a dir attribute can have, registers an ID or a name attribute, and has the content blocker look at an
///   ID or classes where it has cosmetic rules.
/// - It plays or cancels the CSS animations and transitions of an element that has animations.
/// - It settles the counter style scope of a shadow host.
/// - It acts on the nonce and autofocus attributes.
/// - It makes the subtree inert where the nearest HTML element of the parent is inert, and runs the insertion steps of a
///   form-associated element, whose class has the bits of them, or of a form-associated custom element.
/// - An uncustomized element tries no upgrade. If it has no registry or uses its document's effective global
///   custom element registry, it has no scoped document set to update either.
///
/// https://dom.spec.whatwg.org/#concept-node-insert-ext
#[inline]
pub(super) fn connecting_element_insertion_steps_do_nothing(
    node: NodeRef,
    facts: &ConnectingSubtreeFacts,
    mode: ConnectionMode,
    subtree_root: NodeRef,
) -> bool {
    if !facts.document_lets_nodes_arrive_with_parent_elements {
        return false;
    }
    let Some(prefix) = node.html_element_prefix() else {
        return false;
    };
    let class_id = node.class_id();
    let steps = class_id.steps();
    if steps & NODE_CLASS_HAS_POST_CONNECTION_STEPS != 0 || class_id.is_a(NodeClassId::HTMLSlotElement) {
        return false;
    }
    // OPTIMIZATION: Only a form owner or an ancestor fieldset needs to hear about the validity
    //               of a control whose initial states (including :placeholder-shown) have yet
    //               to be published. A form or fieldset records its presence before the steps
    //               reach the controls inside it. The attribute check below rules out a form
    //               attribute. Keep this in sync with HTMLInputElement::inserted().
    if steps & NODE_CLASS_HAS_INSERTION_STEPS != 0 && !can_skip_form_control_insertion_steps(node, subtree_root) {
        return false;
    }
    let core = &prefix.element.core;
    let element_flags = core.flags();
    if (element_flags & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY == 0
        && look_up_a_custom_element_registry(node).is_some())
        || element_flags & ELEMENT_IS_FORM_ASSOCIATED_CUSTOM != 0
        // Its children would need to inherit its inertness, even if its own parent is not inert.
        || (mode == ConnectionMode::PlainPrefix && element_flags & ELEMENT_IS_INERT != 0)
        || prefix.element.custom_element_state.get() != CUSTOM_ELEMENT_STATE_UNCUSTOMIZED
        || prefix.content_editable_state() != CONTENT_EDITABLE_STATE_INHERIT
    {
        return false;
    }
    if node.core().style_node_id().is_some() || node.core().is_in_editable_subtree() {
        return false;
    }
    if core.shadow_root().is_some() || core.style_attribute_is_dirty() || core.id().is_some() {
        return false;
    }
    if facts.content_blocker_has_cosmetic_rules && !core.classes().is_empty() {
        return false;
    }
    if core.has_bdi_local_name() || core.data().attribute_name_facts() & LOCAL_NAME_IS_READ_BY_CONNECTING_ELEMENT != 0 {
        return false;
    }
    // SAFETY: The prefix is that of a live element, and nothing calls into C++ while it is read.
    if unsafe { prefix.element.has_animations() } {
        return false;
    }
    if mode == ConnectionMode::PlainPrefix && node != subtree_root {
        return true;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    let needs_no_arrival = match node == subtree_root {
        true => facts.subtree_root_needs_no_arrival,
        false => parent.element_core().is_some() && parent.core().style_node_id().is_none(),
    };
    if !needs_no_arrival || parent.core().is_in_editable_subtree() {
        return false;
    }
    !nearest_html_element_is_inert(parent)
}

/// Whether removing `node` from `parent` in the tree rooted at `parent_root` only needs to clear the
/// editable flag. If the style engine never tracked the subtree and we can do so here, clear the flag.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub(super) fn removing_steps_do_nothing(node: NodeRef, parent: NodeRef, parent_root: NodeRef) -> bool {
    if node.is_connected() || parent.is_connected() || parent_root.is_connected() {
        return false;
    }
    if node.core().style_node_id().is_some() {
        return false;
    }
    if !is_character_data_or_doctype(node)
        && !element_steps_do_nothing(
            node,
            None,
            NODE_CLASS_HAS_REMOVING_STEPS,
            // NB: The removing steps of an inert HTML element work out its inertness again where it might have taken
            //     it from where it was.
            ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS | ELEMENT_IS_INERT,
        )
    {
        return false;
    }
    node.core().set_in_editable_subtree(false);
    true
}

/// Finish removing an HTML element where we can account for all its steps.
/// The node has already been disconnected. A subtree root arrives here only from a connected tree.
/// Keep in sync with Node::removed_from(), Element::removed_from() and removing_steps() in html_element.rs.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
#[inline]
pub(super) fn try_finish_element_removing_steps(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    old_parent: NodeRef,
    is_subtree_root: IsSubtreeRoot,
) -> bool {
    // Slots affect dir=auto. Of the HTML elements that can block rendering, link and style
    // have removing steps of their own and script has post-connection steps.
    let class = node.class_id();
    let steps = class.steps();
    if steps & NODE_CLASS_HAS_POST_CONNECTION_STEPS != 0 || class == NodeClassId::HTMLSlotElement {
        return false;
    }
    let is_control = steps & NODE_CLASS_HAS_REMOVING_STEPS != 0;
    if is_control && !is_unowned_control_with_no_removing_steps(node) {
        return false;
    }
    let Some(html) = node.html_element_prefix() else {
        return false;
    };
    let element = &html.element;
    if element.core.flags()
        & (ELEMENT_IS_FORM_ASSOCIATED_CUSTOM
            | ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS
            | ELEMENT_IS_INERT
            | ELEMENT_IS_CUSTOM)
        != 0
        || element.core.shadow_root().is_some()
        || node.is_connected()
    {
        return false;
    }
    // A name registered with the document and any custom highlight styles live in rare data.
    // Anchor names come from the installed style. Leave animation cancellation to the callback.
    // SAFETY: The prefix belongs to a live HTML element, unchanged during the checks.
    if element.core.id().is_some()
        || unsafe { element.has_rare_data() || element.has_animations() || element.installed_style().is_some() }
    {
        return false;
    }
    let document = node.document_core();
    if document.focused_area() == Some(node) || document.has_top_layer_elements() || html.popover_is_showing() {
        return false;
    }
    node.core().set_in_editable_subtree(false);
    if is_subtree_root == IsSubtreeRoot::Yes {
        // The pointer lock target may have left with this element. Check after disconnecting
        // the whole subtree, before invalidating an ancestor's form control state.
        // SAFETY: The subtree root is a live HTML element.
        unsafe { web_dom_element_run_pointer_lock_removing_steps(node.cell().into()) };
    }
    // Even an unowned control can have contributed to an ancestor fieldset's validity.
    if is_control && document.has_form_or_fieldset_element() {
        super::hooks::invalidate_style_after_form_control_left(main_thread, old_parent);
    }
    true
}

/// Whether removing a character data node or doctype from `parent` only needs to clear the editable flag.
/// If so, clear it here. The style engine may have tracked the subtree in this case.
///
/// The removing steps of such a node are those of every node, Node::removed_from() in DOM/Node.cpp, which clears the
/// connected flag, which is clear, and the editable flag. It has the dir=auto ancestors of the connected parent a Text
/// node left resolve their directionality again, which a document where no element with auto directionality has ever
/// been connected has none of. It moves the focus off the node where it is the focused area of the document, which only
/// an element ever is. What the callback that runs the steps does besides is for elements.
/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub(super) fn character_data_removing_steps_do_nothing(node: NodeRef, parent: NodeRef) -> bool {
    if !is_character_data_or_doctype(node) || node.is_connected() {
        return false;
    }
    if matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE)
        && parent.document_core().has_element_with_auto_directionality()
    {
        return false;
    }
    node.core().set_in_editable_subtree(false);
    true
}

/// Whether the moving steps with `node`, which is in a subtree that has just been moved, and isSubtreeRoot
/// `is_subtree_root`, and the custom element reaction that comes with them, have nothing to do. If so, does what the
/// steps would do to the editable flag, which is to clear it. See the module documentation.
/// https://dom.spec.whatwg.org/#move
pub(super) fn moving_steps_do_nothing(node: NodeRef, is_subtree_root: IsSubtreeRoot) -> bool {
    // NB: A shadow root, which has no parent, takes its editability from its host.
    let Some(parent) = node.parent() else {
        return false;
    };
    if node.is_connected() || parent.is_connected() || parent.core().is_in_editable_subtree() {
        return false;
    }
    if node.core().style_node_id().is_some() || node.document_core().may_have_blocking_wheel_event_listener() {
        return false;
    }
    if !is_character_data_or_doctype(node) {
        // NB: The moving steps of the element a move starts from reposition the form-associated elements of its
        //     subtree in the lists of their forms.
        if is_subtree_root == IsSubtreeRoot::Yes {
            return false;
        }
        // NB: An inert HTML element stops being inert when its new parent is not.
        if !element_steps_do_nothing(node, Some(parent), NODE_CLASS_HAS_MOVING_STEPS, ELEMENT_IS_INERT) {
            return false;
        }
    }
    node.core().set_in_editable_subtree(false);
    true
}

/// Whether `node` or a shadow-including descendant of it has an identity in the style engine.
#[inline]
fn shadow_including_subtree_has_style_node(node: NodeRef) -> bool {
    if node.core().style_node_id().is_some() {
        return true;
    }
    if node.shadow_root().is_some_and(shadow_including_subtree_has_style_node) {
        return true;
    }
    let mut child = node.first_child();
    while let Some(current) = child {
        if shadow_including_subtree_has_style_node(current) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

/// Whether the steps of removing `node`, which has just left its parent, that hooks::after_removal_unlink() runs with
/// `facts` have nothing to do:
///
/// - Only the boxes of nodes that have an identity in the style engine have style records to pin, which is done for a
///   subtree that was not connected.
/// - Only a subtree that holds the focused or hovered node takes their state out of its old ancestors.
pub(super) fn after_removal_unlink_does_nothing(node: NodeRef, facts: RemovalFacts) -> bool {
    if facts.holds_a_propagating_state_source {
        return false;
    }
    facts.was_connected || !shadow_including_subtree_has_style_node(node)
}

/// Whether the children changed steps for `parent` have nothing to do:
///
/// - The steps of a class that has some beyond those of every element, which its NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS
///   bit says, may do anything.
/// - Node::children_changed() does nothing.
/// - Element::children_changed() notes the change for a style update that flew, by the element's identity in the style
///   engine, and does nothing for an element without one.
/// - It has the style engine recompute the children whose style read their place among their siblings, where
///   ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION says some child's style did.
/// - It tells each option element among the ancestors of the element that its descendant text changed.
///
/// https://dom.spec.whatwg.org/#concept-node-children-changed-ext
pub(super) fn children_changed_steps_do_nothing(parent: NodeRef) -> bool {
    if parent.class_id().steps() & NODE_CLASS_HAS_CHILDREN_CHANGED_STEPS != 0 {
        return false;
    }
    let Some(core) = parent.element_core() else {
        return true;
    };
    if parent.core().style_node_id().is_some() || core.flags() & ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION != 0 {
        return false;
    }
    !has_ancestor_of_class(parent, &[NodeClassId::HTMLOptionElement])
}

/// Whether `node` is an element with a list owner, an ol, ul or menu element among its ancestors, whose list the
/// removal of the element may renumber. Without one, removing the element schedules no renumbering.
pub(super) fn element_has_list_owner(node: NodeRef) -> bool {
    node.element_core().is_some()
        && has_ancestor_of_class(
            node,
            &[
                NodeClassId::HTMLOListElement,
                NodeClassId::HTMLUListElement,
                NodeClassId::HTMLMenuElement,
            ],
        )
}

/// Whether an ancestor of `node` is of one of the classes `class_ids`.
#[inline(always)]
fn has_ancestor_of_class(node: NodeRef, class_ids: &[NodeClassId]) -> bool {
    let mut ancestor = node.parent();
    while let Some(current) = ancestor {
        if class_ids.iter().any(|&class_id| current.class_id().is_a(class_id)) {
            return true;
        }
        ancestor = current.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::element_core::ElementCore;
    use super::super::node::Node;
    use super::super::qualified_name::QualifiedNameField;
    use super::super::test_tree::append_child;
    use super::super::test_tree::element;
    use super::super::test_tree::element_of_class;
    use super::super::test_tree::node;
    use super::super::test_tree::set_style_node_id;
    use super::super::test_tree::shadow_root;
    use super::*;
    use crate::css::style::tree::StyleNodeID;
    use crate::stage::MainThread;

    /// An HTML element of the class `class_id` with the element flags `flags`.
    fn html_element_of_class<'a>(main_thread: &'a MainThread<'_>, class_id: NodeClassId, flags: u8) -> Node<'a> {
        element_of_class(
            main_thread,
            class_id,
            ElementCore::for_test(QualifiedNameField::for_test("div", None)).with_flags_for_test(flags),
        )
        .node()
    }

    /// An HTML element with the element flags `flags`, whose class has no steps of its own.
    fn element_with_flags<'a>(main_thread: &'a MainThread<'_>, flags: u8) -> Node<'a> {
        html_element_of_class(main_thread, NodeClassId::HTMLElement, flags)
    }

    /// An HTML element whose class has every step of its own, as the unit tests take an input element to have.
    fn element_with_steps<'a>(main_thread: &'a MainThread<'_>) -> Node<'a> {
        html_element_of_class(main_thread, NodeClassId::HTMLInputElement, 0)
    }

    fn html_element<'a>(main_thread: &'a MainThread<'_>) -> Node<'a> {
        element_with_flags(main_thread, 0)
    }

    /// `child`, appended to `parent`, as the insertion steps see it.
    fn appended(parent: Node<'_>, child: Node<'_>) -> NodeRef {
        append_child(parent, child);
        NodeRef::from(child)
    }

    #[test]
    fn text_and_plain_elements_joining_a_disconnected_tree_have_nothing_to_do() {
        let main_thread = MainThread::for_test();
        let parent = html_element(&main_thread);
        for child in [
            node(&main_thread, NodeType::TEXT_NODE),
            node(&main_thread, NodeType::COMMENT_NODE),
            html_element(&main_thread),
            node(&main_thread, NodeType::ELEMENT_NODE),
        ] {
            let child = appended(parent, child);
            child.core().set_in_editable_subtree(true);
            assert!(insertion_steps_do_nothing(child));
            assert!(!child.core().is_in_editable_subtree());
        }
    }

    #[test]
    fn a_connected_tree_runs_the_insertion_steps() {
        let main_thread = MainThread::for_test();
        let parent = html_element(&main_thread);
        parent.core().set_is_connected_for_test();
        let child = appended(parent, node(&main_thread, NodeType::TEXT_NODE));
        assert!(!insertion_steps_do_nothing(child));
    }

    #[test]
    fn inherited_state_runs_the_insertion_steps() {
        let main_thread = MainThread::for_test();

        let editable = html_element(&main_thread);
        NodeRef::from(editable).core().set_in_editable_subtree(true);
        assert!(!insertion_steps_do_nothing(appended(
            editable,
            node(&main_thread, NodeType::TEXT_NODE)
        )));

        let inert = element_with_flags(&main_thread, ELEMENT_IS_INERT);
        let other = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(inert, other);
        assert!(!insertion_steps_do_nothing(appended(other, html_element(&main_thread))));
        assert!(insertion_steps_do_nothing(appended(
            other,
            node(&main_thread, NodeType::ELEMENT_NODE)
        )));
        assert!(insertion_steps_do_nothing(appended(
            inert,
            node(&main_thread, NodeType::TEXT_NODE)
        )));

        let text = node(&main_thread, NodeType::TEXT_NODE);
        NodeRef::from(text)
            .document_core()
            .set_may_have_blocking_wheel_event_listener_for_test();
        assert!(!insertion_steps_do_nothing(appended(html_element(&main_thread), text)));
    }

    #[test]
    fn elements_with_steps_of_their_own_run_the_insertion_steps() {
        let main_thread = MainThread::for_test();
        let parent = html_element(&main_thread);
        for child in [
            // Use a class whose insertion steps cannot be skipped. The test cells hold only the element
            // prefix, not an input element's radio button group membership.
            html_element_of_class(&main_thread, NodeClassId::HTMLSelectElement, 0),
            element_with_flags(&main_thread, ELEMENT_IS_FORM_ASSOCIATED_CUSTOM),
            element_with_flags(&main_thread, ELEMENT_HAS_CONTENT_EDITABLE_STATE),
        ] {
            assert!(!insertion_steps_do_nothing(appended(parent, child)));
        }

        let host = html_element(&main_thread);
        append_child(parent, host);
        let shadow_root = shadow_root(&main_thread, host);
        assert!(!insertion_steps_do_nothing(NodeRef::from(host)));
        assert!(!insertion_steps_do_nothing(NodeRef::from(shadow_root)));

        let identified = node(&main_thread, NodeType::TEXT_NODE);
        set_style_node_id(identified, StyleNodeID::from_raw(1));
        assert!(!insertion_steps_do_nothing(appended(parent, identified)));
    }

    #[test]
    fn nodes_leaving_a_disconnected_tree_have_nothing_to_do() {
        let main_thread = MainThread::for_test();
        let parent = NodeRef::from(html_element(&main_thread));
        let leaving = |node: NodeRef| removing_steps_do_nothing(node, parent, parent);
        let text = NodeRef::from(node(&main_thread, NodeType::TEXT_NODE));
        text.core().set_in_editable_subtree(true);
        assert!(leaving(text));
        assert!(!text.core().is_in_editable_subtree());

        let element = NodeRef::from(html_element(&main_thread));
        assert!(leaving(element));
        let with_pseudo_elements = NodeRef::from(element_with_flags(
            &main_thread,
            ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS,
        ));
        assert!(!leaving(with_pseudo_elements));
        let with_steps = NodeRef::from(element_with_steps(&main_thread));
        assert!(!leaving(with_steps));

        parent.core().set_is_connected_for_test();
        assert!(!leaving(text));
    }

    #[test]
    fn only_inert_elements_need_their_inertness_checked_on_removal() {
        let main_thread = MainThread::for_test();
        let parent = NodeRef::from(element_with_flags(&main_thread, ELEMENT_IS_INERT));
        let ordinary = NodeRef::from(html_element(&main_thread));
        let inert = NodeRef::from(element_with_flags(&main_thread, ELEMENT_IS_INERT));
        assert!(removing_steps_do_nothing(ordinary, parent, parent));
        assert!(!removing_steps_do_nothing(inert, parent, parent));
    }

    #[test]
    fn an_element_with_an_id_leaving_a_disconnected_shadow_tree_has_nothing_to_do() {
        let main_thread = MainThread::for_test();
        let host = html_element(&main_thread);
        let shadow_root = NodeRef::from(shadow_root(&main_thread, host));
        let parent = NodeRef::from(html_element(&main_thread));
        let with_id = |id: Option<&str>| {
            let core = ElementCore::for_test(QualifiedNameField::for_test("div", None));
            let core = match id {
                Some(id) => core.with_id_for_test(id),
                None => core,
            };
            NodeRef::from(element(&main_thread, core).node())
        };
        let leaving = |node: NodeRef, parent_root: NodeRef| removing_steps_do_nothing(node, parent, parent_root);
        // NB: Only a connected tree keeps a map of its elements by ID, see id_map.rs.
        assert!(leaving(with_id(None), shadow_root));
        assert!(leaving(with_id(Some("a")), shadow_root));
        assert!(leaving(with_id(Some("a")), parent));
    }

    #[test]
    fn character_data_leaving_the_connected_tree_has_nothing_to_do() {
        let main_thread = MainThread::for_test();
        let parent = NodeRef::from(html_element(&main_thread));
        let leaving = |node: NodeRef| character_data_removing_steps_do_nothing(node, parent);
        let text = NodeRef::from(node(&main_thread, NodeType::TEXT_NODE));
        text.core().set_in_editable_subtree(true);
        assert!(leaving(text));
        assert!(!text.core().is_in_editable_subtree());

        let connected = node(&main_thread, NodeType::COMMENT_NODE);
        connected.core().set_is_connected_for_test();
        assert!(!leaving(NodeRef::from(connected)));
        assert!(!leaving(NodeRef::from(html_element(&main_thread))));
    }

    #[test]
    fn plain_descendants_moving_within_a_disconnected_tree_have_nothing_to_do() {
        let main_thread = MainThread::for_test();
        let parent = html_element(&main_thread);
        let moved_node = html_element(&main_thread);
        let moved = appended(parent, moved_node);
        let descendant = appended(moved_node, html_element(&main_thread));
        let text = appended(parent, node(&main_thread, NodeType::TEXT_NODE));
        text.core().set_in_editable_subtree(true);

        assert!(moving_steps_do_nothing(text, IsSubtreeRoot::Yes));
        assert!(!text.core().is_in_editable_subtree());
        assert!(moving_steps_do_nothing(descendant, IsSubtreeRoot::No));
        // NB: The element a move starts from repositions the form-associated elements of its subtree.
        assert!(!moving_steps_do_nothing(moved, IsSubtreeRoot::Yes));

        let inert = appended(parent, element_with_flags(&main_thread, ELEMENT_IS_INERT));
        assert!(!moving_steps_do_nothing(inert, IsSubtreeRoot::No));
        let with_steps = appended(parent, element_with_steps(&main_thread));
        assert!(!moving_steps_do_nothing(with_steps, IsSubtreeRoot::No));

        NodeRef::from(parent).core().set_is_connected_for_test();
        assert!(!moving_steps_do_nothing(text, IsSubtreeRoot::No));
    }

    #[test]
    fn nothing_follows_the_unlinking_of_a_plain_subtree() {
        let main_thread = MainThread::for_test();
        let facts = RemovalFacts {
            was_connected: false,
            was_tracked_by_style_engine: false,
            holds_a_propagating_state_source: false,
        };
        let subtree = html_element(&main_thread);
        let text = node(&main_thread, NodeType::TEXT_NODE);
        append_child(subtree, text);
        let subtree = NodeRef::from(subtree);
        assert!(after_removal_unlink_does_nothing(subtree, facts));

        let holding = RemovalFacts {
            holds_a_propagating_state_source: true,
            ..facts
        };
        assert!(!after_removal_unlink_does_nothing(subtree, holding));

        // NB: The callback pins style records only for a subtree that was not connected.
        set_style_node_id(text, StyleNodeID::from_raw(1));
        assert!(!after_removal_unlink_does_nothing(subtree, facts));
        let connected = RemovalFacts {
            was_connected: true,
            ..facts
        };
        assert!(after_removal_unlink_does_nothing(subtree, connected));
    }
}
