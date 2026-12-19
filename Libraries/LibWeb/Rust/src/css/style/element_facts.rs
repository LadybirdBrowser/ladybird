/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The facts of an element that the style computation's box type transformation, its element style adjustments and
//! the layout tree build read of the DOM, beside those its class decides, which dom/element_kind_facts.rs holds.

use super::arrival_walk::identified_host;
use super::bridge::ElementBoxKind;
use super::bridge::element_adjustment_fact as adjustment;
use super::bridge::element_construction_fact as construction;
use super::engine_calls::EngineWrite;
use crate::dom::attributes::{HTML_NAMESPACE, SVG_NAMESPACE};
use crate::dom::editability;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_BUTTON, INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_HIDDEN, INPUT_TYPE_STATE_IMAGE_BUTTON,
    INPUT_TYPE_STATE_RADIO_BUTTON, INPUT_TYPE_STATE_RESET_BUTTON, INPUT_TYPE_STATE_SUBMIT_BUTTON,
};
use crate::dom::element_kind_facts::{BOX_TYPE_ADJUSTMENT_FACTS, kind_facts};
use crate::dom::element_steps::element_box_kind;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_equal_ascii;
use crate::dom::top_layer;
use crate::html::input_shadow_tree;
use crate::html::input_state::{self, INPUT_FACT_HAS_SELECTABLE_TEXT, INPUT_FACT_IS_SINGLE_LINE};
use crate::html::title;
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    fn web_css_associated_pseudo_kind_plus_one(element: &NodeCell) -> u8;
}

/// Publishes the element's adjustment facts.
pub const ELEMENT_FACTS_ADJUSTMENT: u8 = 1 << 0;
/// Publishes the element's construction facts.
pub const ELEMENT_FACTS_CONSTRUCTION: u8 = 1 << 1;
/// Publishes the element's box kind.
pub const ELEMENT_FACTS_BOX_KIND: u8 = 1 << 2;
/// Publishes the kind of the element-backed pseudo-element the element stands for.
pub const ELEMENT_FACTS_BACKING_PSEUDO_KIND: u8 = 1 << 3;
/// Publishes all of them.
pub const ELEMENT_FACTS_ALL: u8 =
    ELEMENT_FACTS_ADJUSTMENT | ELEMENT_FACTS_CONSTRUCTION | ELEMENT_FACTS_BOX_KIND | ELEMENT_FACTS_BACKING_PSEUDO_KIND;

fn is_named(main_thread: &MainThread<'_>, element: NodeRef, namespace: &str, local_name: &str) -> bool {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    element
        .namespace()
        .is_some_and(|candidate| units_equal_ascii(candidate.units(), namespace))
        && units_equal_ascii(element.local_name().units(), local_name)
}

fn has_local_name(main_thread: &MainThread<'_>, element: NodeRef, local_name: &str) -> bool {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    units_equal_ascii(element.local_name().units(), local_name)
}

/// Whether `element`, an HTML element, has an attribute whose qualified name is `name`, which is in ASCII lowercase,
/// as getting an attribute by name finds it.
fn has_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    crate::html::presentational_hints::has_attribute(element, name)
}

fn is_document_element(element: NodeRef) -> bool {
    element
        .parent()
        .is_some_and(|parent| parent.node_type() == NodeType::DOCUMENT_NODE)
}

/// Whether `element` is a noscript element that gets no box, as scripting is enabled for its document.
fn is_noscript_without_box(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    has_local_name(main_thread, element, "noscript") && !hooks::scripting_is_disabled(main_thread, element.document())
}

/// The box `element` asks layout for.
pub(crate) fn box_kind_for_layout(main_thread: &mut MainThread<'_>, element: NodeRef) -> ElementBoxKind {
    if is_noscript_without_box(main_thread, element) {
        return ElementBoxKind::NoBox;
    }
    element_box_kind(main_thread, element)
}

/// Whether `element` is a heading, whose level the arrival publishes.
pub(crate) fn is_heading(element: NodeRef) -> bool {
    element.class_id().is_a(NodeClassId::HTMLHeadingElement)
}

/// Whether the layout of `element` needs a replaced content input beside its row.
pub(crate) fn needs_replaced_content_input(element: NodeRef, box_kind: ElementBoxKind) -> bool {
    // Buttons, checkboxes and radio buttons take no size from the input's attributes,
    // with or without their native appearance. A change of type publishes new sizing inputs.
    if matches!(
        box_kind,
        ElementBoxKind::InputButton | ElementBoxKind::InputCheckBox | ElementBoxKind::InputRadioButton
    ) {
        return false;
    }
    let class = element.class_id();
    [
        NodeClassId::HTMLInputElement,
        NodeClassId::HTMLTextAreaElement,
        NodeClassId::HTMLImageElement,
        NodeClassId::HTMLObjectElement,
        NodeClassId::HTMLEmbedElement,
        NodeClassId::HTMLVideoElement,
        NodeClassId::SVGImageElement,
        NodeClassId::HTMLCanvasElement,
    ]
    .into_iter()
    .any(|candidate| class.is_a(candidate))
}

/// Whether `element` resolves its directionality on its own even without a dir attribute.
fn is_svg_resource_element(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::SVGGradientElement)
        || class.is_a(NodeClassId::SVGPatternElement)
        || class.is_a(NodeClassId::SVGClipPathElement)
        || class.is_a(NodeClassId::SVGMaskElement)
        || class.is_a(NodeClassId::SVGFilterElement)
        || class.is_a(NodeClassId::SVGMarkerElement)
}

/// The box-type adjustment facts that hang on the element itself or on where it stands.
fn open_box_type_adjustment_facts(main_thread: &mut MainThread<'_>, element: NodeRef) -> u32 {
    let mut facts = 0;
    let mut set = |condition: bool, fact: u32| {
        if condition {
            facts |= fact;
        }
    };

    if element.class_id().is_a(NodeClassId::HTMLInputElement) {
        let type_state = input_state::type_state(element);
        let input_allows_adjustment = ![
            INPUT_TYPE_STATE_HIDDEN,
            INPUT_TYPE_STATE_SUBMIT_BUTTON,
            INPUT_TYPE_STATE_BUTTON,
            INPUT_TYPE_STATE_RESET_BUTTON,
            INPUT_TYPE_STATE_IMAGE_BUTTON,
            INPUT_TYPE_STATE_CHECKBOX,
            INPUT_TYPE_STATE_RADIO_BUTTON,
        ]
        .contains(&type_state);
        set(input_allows_adjustment, adjustment::DISALLOW_DISPLAY_CONTENTS);
        set(input_allows_adjustment, adjustment::REWRITE_INLINE_FLOW);
        set(
            input_allows_adjustment && input_state::facts(type_state) & INPUT_FACT_IS_SINGLE_LINE != 0,
            adjustment::CHECK_INPUT_LINE_HEIGHT,
        );
    }

    if is_named(main_thread, element, SVG_NAMESPACE, "svg") {
        let mut is_outermost_svg_element = true;
        let mut ancestor = element.parent().filter(|parent| parent.is_element());
        while let Some(candidate) = ancestor {
            if is_named(main_thread, candidate, SVG_NAMESPACE, "foreignObject") {
                break;
            }
            if is_named(main_thread, candidate, SVG_NAMESPACE, "svg") {
                is_outermost_svg_element = false;
                break;
            }
            ancestor = candidate.parent().filter(|parent| parent.is_element());
        }
        set(!is_outermost_svg_element, adjustment::FORCE_POSITION_STATIC);

        // https://drafts.csswg.org/css-display-3/#unbox-svg
        // - An svg element that has CSS box layout (this includes all svg whose parent is an HTML element, as well as
        //   document root elements):
        //     display: contents computes to display: none.
        set(is_outermost_svg_element, adjustment::DISALLOW_DISPLAY_CONTENTS);
    }

    if is_named(main_thread, element, SVG_NAMESPACE, "symbol")
        && let Some(host) = element
            .parent()
            .filter(|parent| parent.is_shadow_root())
            .and_then(NodeRef::host)
    {
        set(
            is_named(main_thread, host, SVG_NAMESPACE, "use"),
            adjustment::FORCE_SYMBOL_DISPLAY_INLINE,
        );
    }

    set(
        is_named(main_thread, element, HTML_NAMESPACE, "audio")
            && !has_attribute(main_thread, element, ak::fly_string_raw!("controls")),
        adjustment::HIDE_AUDIO_WITHOUT_CONTROLS,
    );
    set(is_document_element(element), adjustment::IS_DOCUMENT_ELEMENT);
    facts
}

/// The style adjustment facts that hang on the element itself or on where it stands, where it stands for the
/// element-backed pseudo-element one less than `associated_pseudo_kind_plus_one` of its host, or none for zero.
pub(crate) fn open_style_adjustment_facts(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    associated_pseudo_kind_plus_one: u8,
) -> u32 {
    let mut facts = open_box_type_adjustment_facts(main_thread, element);
    // An animation the element is associated with composes into its style once it is relevant, which its timeline can
    // make it after the element's arrival.
    if super::arrivals::has_associated_animations(element) {
        facts |= adjustment::HAS_ANIMATIONS;
    }
    if associated_pseudo_kind_plus_one != 0 {
        facts |= adjustment::IS_SHADOW_HOST_PSEUDO_ELEMENT;
    }
    if top_layer::rendered_in_top_layer(element) {
        facts |= adjustment::RENDERED_IN_TOP_LAYER;
    }
    facts
}

/// The construction facts that hang on the element itself or on where it stands.
pub(crate) fn open_construction_facts(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    is_in_user_agent_shadow_tree: bool,
) -> u32 {
    let mut facts = 0;
    let mut set = |condition: bool, fact: u32| {
        if condition {
            facts |= fact;
        }
    };
    let class = element.class_id();
    set(is_in_user_agent_shadow_tree, construction::IS_IN_USER_AGENT_SHADOW_TREE);
    if class.is_a(NodeClassId::HTMLInputElement) {
        let input_facts = input_state::facts(input_state::type_state(element));
        set(
            input_facts & input_state::INPUT_FACT_USES_BUTTON_LAYOUT != 0,
            construction::USES_BUTTON_LAYOUT,
        );
        set(
            input_facts & INPUT_FACT_HAS_SELECTABLE_TEXT != 0,
            construction::IS_TEXT_FIELD,
        );
    }
    set(
        class.is_a(NodeClassId::HTMLSelectElement) && !crate::html::select::renders_as_list_box(main_thread, element),
        construction::IS_DROP_DOWN_SELECT_ELEMENT,
    );
    let may_be_editable_or_editing_host = editability::is_in_editable_subtree(main_thread, element)
        || element.parent().is_some_and(|parent| {
            editability::is_in_editable_subtree(main_thread, parent) || parent.node_type() == NodeType::DOCUMENT_NODE
        });
    set(
        may_be_editable_or_editing_host && editability::is_editing_host(main_thread, element),
        construction::IS_EDITING_HOST,
    );
    // NB: The document's body is found by walking its html element's children, which only these elements need to do.
    set(
        (class.is_a(NodeClassId::HTMLBodyElement) || class.is_a(NodeClassId::HTMLFrameSetElement))
            && title::body_element(element.document()) == Some(element),
        construction::IS_BODY,
    );
    set(is_document_element(element), construction::IS_DOCUMENT_ELEMENT);
    set(
        class.is_a(NodeClassId::SVGElement) && is_svg_resource_element(element),
        construction::IS_SVG_RESOURCE_ELEMENT,
    );
    set(
        is_in_user_agent_shadow_tree && input_shadow_tree::is_inner_editor_of_text_input(element),
        construction::IS_TEXT_INPUT_INNER_EDITOR,
    );
    facts
}

fn is_in_user_agent_shadow_tree(element: NodeRef) -> bool {
    let root = element.root();
    root.is_shadow_root() && root.is_user_agent_internal_shadow_root()
}

fn associated_pseudo_kind_plus_one(element: NodeRef) -> u8 {
    // NB: Only an element of a shadow tree stands for a pseudo-element of its shadow host.
    if !element.root().is_shadow_root() {
        return 0;
    }
    // SAFETY: The element is live, and the call runs no script.
    unsafe { web_css_associated_pseudo_kind_plus_one(element.cell()) }
}

fn set_adjustment_facts(host: &DocumentHost, element: NodeRef, facts: u32) {
    let node = element.style_node_id().expect("the element has an identity");
    let moved = host
        .engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_element_adjustment_facts(node, facts);
    // NB: The adjustments read whether the element is rendered in the top layer, where alone its ::backdrop exists, so
    //     a move of it is a style input of the element like a container query answer. The type facts are fixed from
    //     the element's arrival on, and whether it has animations is no input of its style.
    if moved & adjustment::RENDERED_IN_TOP_LAYER != 0 {
        host.publish_element_writes();
        host.queue_change(ArenaChange::Engine(EngineWrite::TopLayerMove { node }));
    }
}

fn set_box_kind(host: &DocumentHost, element: NodeRef, box_kind: ElementBoxKind) {
    let node = element.style_node_id().expect("the element has an identity");
    if host
        .engine_memo()
        .projection
        .borrow_mut()
        .writes()
        .set_element_box_kind(node, box_kind)
    {
        host.publish_element_writes();
        host.queue_change(ArenaChange::Engine(EngineWrite::BoxKindChange { node }));
    }
}

/// Publishes the facts of `element` that `which` names, as ELEMENT_FACTS_* bits, once it has taken its identity.
pub(crate) fn record_element_facts(main_thread: &mut MainThread<'_>, element: NodeRef, which: u8) {
    let Some(host) = identified_host(&element) else {
        return;
    };
    let read = element.read(main_thread).as_element().expect("the node is an element");
    let kind = kind_facts(read);
    let associated_pseudo_kind_plus_one = match which & (ELEMENT_FACTS_ADJUSTMENT | ELEMENT_FACTS_BACKING_PSEUDO_KIND) {
        0 => 0,
        _ => associated_pseudo_kind_plus_one(element),
    };
    if which & ELEMENT_FACTS_ADJUSTMENT != 0 {
        let facts =
            kind.adjustment | open_style_adjustment_facts(main_thread, element, associated_pseudo_kind_plus_one);
        set_adjustment_facts(host, element, facts);
    }
    if which & ELEMENT_FACTS_CONSTRUCTION != 0 {
        let facts =
            kind.construction | open_construction_facts(main_thread, element, is_in_user_agent_shadow_tree(element));
        let node = element.style_node_id().expect("the element has an identity");
        host.engine_memo()
            .projection
            .borrow_mut()
            .writes()
            .set_element_construction_facts(node, facts);
    }
    if which & ELEMENT_FACTS_BOX_KIND != 0 {
        let box_kind = box_kind_for_layout(main_thread, element);
        set_box_kind(host, element, box_kind);
    }
    if which & ELEMENT_FACTS_BACKING_PSEUDO_KIND != 0 {
        let node = element.style_node_id().expect("the element has an identity");
        let memo = host.engine_memo();
        memo.projection
            .borrow_mut()
            .writes()
            .set_element_backing_pseudo_kind(node, associated_pseudo_kind_plus_one);
        if associated_pseudo_kind_plus_one != 0 {
            memo.note_backing_element(node);
        }
    }
}

/// Publishes the facts of `element` that `which` names, as ELEMENT_FACTS_* bits, once it has taken its identity.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_element_facts(element: &NodeCell, which: u8) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    record_element_facts(&mut main_thread, element, which);
}

/// The box `element` asks layout for, as a CSS::ElementBoxKind.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_element_box_kind(element: &NodeCell) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    box_kind_for_layout(&mut main_thread, element) as u8
}

/// The element style adjustment facts of `element` that the box type transformation reads.
///
/// # Safety
///
/// `element` must be a live element, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_element_box_type_adjustment_facts(element: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    let read = element.read(&main_thread).as_element().expect("the node is an element");
    (kind_facts(read).adjustment & BOX_TYPE_ADJUSTMENT_FACTS)
        | open_box_type_adjustment_facts(&mut main_thread, element)
}
