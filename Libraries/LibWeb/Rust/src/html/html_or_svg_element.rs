/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nonce and the autofocus steps of the HTML, SVG and MathML elements, which include HTMLOrSVGOrMathMLElement.
//! https://html.spec.whatwg.org/multipage/dom.html#htmlorsvgelement

use crate::dom::attributes::{changed_attribute_value, literal_name_filter_bit};
use crate::dom::element::as_element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::page_snapshot::is_none;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::is_browsing_context_connected;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::strings::{BorrowedString, StringField};
use crate::html::base::is_in_a_document_tree;
use crate::html::focus::register_an_autofocus_candidate;
use crate::html::html_element::set_attribute_value;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use core::cell::Cell;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_document_has_header_delivered_csp(document: RawNodeRef) -> bool;
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cryptographicnonce
#[derive(Default)]
pub(crate) struct NonceField(Cell<Option<ak::Utf16String>>);

impl libsnapshot_rust::field::AtRest for NonceField {
    fn is_at_rest(&self) -> bool {
        is_none(&self.0)
    }
}

pub(crate) fn nonce(element: NodeRef) -> ak::Utf16String {
    let Some(rarer) = rare_extras(element).and_then(|extras| extras.rarer()) else {
        return ak::Utf16String::default();
    };
    let nonce = rarer.nonce.0.take();
    rarer.nonce.0.set(nonce.clone());
    nonce.unwrap_or_default()
}

pub(crate) fn set_nonce(main_thread: &mut MainThread<'_>, element: NodeRef, nonce: ak::Utf16String) {
    if !nonce.is_empty() {
        ensure_rare_extras(main_thread, element)
            .ensure_rarer()
            .nonce
            .0
            .set(Some(nonce));
    } else if let Some(rarer) = rare_extras(element).and_then(|extras| extras.rarer()) {
        rarer.nonce.0.set(None);
    }
}

pub(crate) fn is_html_or_svg_or_math_ml_element(node: NodeRef) -> bool {
    let class = node.class_id();
    class.is_a(NodeClassId::HTMLElement)
        || class.is_a(NodeClassId::SVGElement)
        || class.is_a(NodeClassId::MathMLElement)
}

/// The value of the attribute `name` of `element`, where `filter_bit` is the bit of the subtree name filters for `name`.
fn attribute_value<'a>(
    main_thread: &'a MainThread<'_>,
    element: NodeRef,
    name: usize,
    filter_bit: u64,
) -> Option<&'a StringField> {
    let element = as_element(main_thread, element);
    // OPTIMIZATION: The subtree name filter rules out the attribute for most elements without a lookup.
    if element.subtree_name_filter() & filter_bit == 0 {
        return None;
    }
    attribute(element, name)
}

/// https://html.spec.whatwg.org/multipage/infrastructure.html#html-attribute-change-steps
pub(crate) fn attribute_change_steps(main_thread: &mut MainThread<'_>, element: NodeRef, name: &QualifiedNameImpl) {
    // 1. If namespace is not null, then return.
    if name.namespace().is_some() {
        return;
    }

    // 3. If localName is nonce and element includes HTMLOrSVGOrMathMLElement:
    if name.local_name().raw_identity() == ak::fly_string_raw!("nonce") {
        // 3.1. If value is null, then set element's [[CryptographicNonce]] to the empty string.
        // 3.2. Otherwise, set element's [[CryptographicNonce]] to value.
        let value = changed_attribute_value(main_thread, element, name, |value| value.to_utf16_string());
        set_nonce(main_thread, element, value.unwrap_or_default());
    }
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub(crate) fn cloning_steps(main_thread: &mut MainThread<'_>, node: NodeRef, copy: NodeRef) {
    // The cloning steps for elements that include HTMLOrSVGOrMathMLElement given node, copy, and subtree
    // are to set copy's [[CryptographicNonce]] to node's [[CryptographicNonce]].
    set_nonce(main_thread, copy, nonce(node));
}

/// https://html.spec.whatwg.org/multipage/infrastructure.html#html-insertion-steps
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, inserted_node: NodeRef) {
    // NB: An HTML element with neither attribute can skip these steps, see
    //     connecting_element_insertion_steps_do_nothing().

    // 1. If insertedNode is an element that includes HTMLOrSVGOrMathMLElement and is browsing-context connected, then
    //    hide an element's nonce given insertedNode.
    if is_browsing_context_connected(inserted_node) {
        hide_an_elements_nonce(main_thread, inserted_node);
    }

    // 6. If insertedNode is an element with an autofocus attribute and is in a document tree, then register an
    //    autofocus candidate given insertedNode.
    const AUTOFOCUS_FILTER_BIT: u64 = literal_name_filter_bit("autofocus");
    if attribute_value(
        main_thread,
        inserted_node,
        ak::fly_string_raw!("autofocus"),
        AUTOFOCUS_FILTER_BIT,
    )
    .is_some()
        && is_in_a_document_tree(inserted_node)
    {
        register_an_autofocus_candidate(main_thread, inserted_node);
    }
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#hide-an-element's-nonce
fn hide_an_elements_nonce(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    // 1. Let CSP list be element's shadow-including root's policy container's CSP list.
    // NB: A browsing-context connected element's shadow-including root is its node document. The list is read below,
    //     only for an element that has a nonce attribute.

    // 2. If CSP list contains a header-delivered Content Security Policy, and element has a nonce content attribute
    //    whose value is not the empty string:
    const NONCE_FILTER_BIT: u64 = literal_name_filter_bit("nonce");
    // SAFETY: The document is live.
    if attribute_value(main_thread, element, ak::fly_string_raw!("nonce"), NONCE_FILTER_BIT)
        .is_some_and(|nonce| !nonce.units().is_empty())
        && unsafe { web_html_document_has_header_delivered_csp(element.document()) }
    {
        // 2.1. Let nonce be element's [[CryptographicNonce]].
        let nonce = nonce(element);

        // 2.2. Set an attribute value for element using "nonce" and the empty string.
        set_attribute_value(
            main_thread,
            element,
            BorrowedString::of(&ak::fly_string!("nonce")),
            ak::Utf16String::default(),
        );

        // 2.3. Set element's [[CryptographicNonce]] to nonce.
        set_nonce(main_thread, element, nonce);
    }
}
