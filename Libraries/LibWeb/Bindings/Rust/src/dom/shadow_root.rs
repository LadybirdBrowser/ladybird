/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of ShadowRoot that are implemented in Rust, https://dom.spec.whatwg.org/#interface-shadowroot

use ak::Utf16String;
use libjs_rust::api::MarkedVec;
use libweb_rust::dom::bindings::{self as dom_bindings, ShadowRootFlag, TreeLink};

pub(crate) use super::document_or_shadow_root::{
    active_element, adopted_style_sheets, custom_element_registry, element_from_point, elements_from_point,
    fullscreen_element, picture_in_picture_element, pointer_lock_element, set_adopted_style_sheets, style_sheets,
};
use super::node::{node_of, tree_link};
use crate::animations::animation::AnyAnimation;
use crate::animations::document_or_shadow_root;
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::{GetHTMLOptions, relevant_global_object_of_node_document};
use crate::html::html_insertion::{
    FragmentParserMode, InsertionOptions, filter_and_pre_insert_html, filter_and_set_html,
    fragment_serializing_algorithm_steps, get_trusted_type_compliant_input_for_legacy_sink,
    html_fragment_serialization,
};
use crate::html::sanitizer::SetHTMLOptions;
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_html_parser_options::SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions;
use crate::trusted_types::trusted_type_policy::{DocumentType, get_trusted_type_compliant_input};

/// https://drafts.csswg.org/web-animations-1/#dom-documentorshadowroot-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    document_or_shadow_root::get_animations(this, cx)
}

/// The enumeration ShadowRootMode of DOM/ShadowRoot.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShadowRootMode {
    Open,
    Closed,
}

/// The enumeration SlotAssignmentMode of DOM/ShadowRoot.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotAssignmentMode {
    Manual,
    Named,
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-mode
#[inline(always)]
pub(crate) fn mode(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<ShadowRootMode> {
    Ok(match dom_bindings::shadow_root_mode_is_closed(cx, this.cell()) {
        true => ShadowRootMode::Closed,
        false => ShadowRootMode::Open,
    })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-delegatesfocus
#[inline(always)]
pub(crate) fn delegates_focus(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::shadow_root_flag(this.cell(), ShadowRootFlag::DelegatesFocus) })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-serializable
#[inline(always)]
pub(crate) fn serializable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::shadow_root_flag(this.cell(), ShadowRootFlag::Serializable) })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-slotassignment
#[inline(always)]
pub(crate) fn slot_assignment(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<SlotAssignmentMode> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(
        match unsafe { dom_bindings::shadow_root_slot_assignment_is_manual(this.cell()) } {
            true => SlotAssignmentMode::Manual,
            false => SlotAssignmentMode::Named,
        },
    )
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-clonable
#[inline(always)]
pub(crate) fn clonable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live shadow root, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::shadow_root_flag(this.cell(), ShadowRootFlag::Clonable) })
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-host
#[inline(always)]
pub(crate) fn host(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(node_of(unsafe { dom_bindings::shadow_root_host(cx, this.cell()) }))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-sethtml
pub(crate) fn set_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // ShadowRoot's setHTML(html, options) method steps are to filter and set HTML given this, html, options, and Safe.
    filter_and_set_html(
        this,
        cx,
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-appendhtml
pub(crate) fn append_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // ShadowRoot's appendHTML(html, options) method steps are to filter and pre-insert HTML given this, null, html,
    // options, and Safe.
    filter_and_pre_insert_html(
        this,
        cx,
        None,
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-prependhtml
pub(crate) fn prepend_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // ShadowRoot's prependHTML(html, options) method steps are to filter and pre-insert HTML given this, this's first
    // child, html, options, and Safe.
    filter_and_pre_insert_html(
        this,
        cx,
        tree_link(this, cx, TreeLink::FirstChild).as_ref(),
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-sethtmlunsafe
pub(crate) fn set_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "ShadowRoot setHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "ShadowRoot setHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Filter and set HTML given this, compliantHTML, compliantOptions, and Unsafe.
    filter_and_set_html(
        this,
        cx,
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-appendhtmlunsafe
pub(crate) fn append_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "ShadowRoot appendHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "ShadowRoot appendHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Filter and pre-insert HTML given this, null, compliantHTML, compliantOptions, and Unsafe.
    filter_and_pre_insert_html(
        this,
        cx,
        None,
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-prependhtmlunsafe
pub(crate) fn prepend_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "ShadowRoot prependHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "ShadowRoot prependHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Filter and pre-insert HTML given this, this's first child, compliantHTML, compliantOptions, and Unsafe.
    filter_and_pre_insert_html(
        this,
        cx,
        tree_link(this, cx, TreeLink::FirstChild).as_ref(),
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-innerhtml
pub(crate) fn inner_html(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<TrustedHTMLOrDOMString> {
    // ShadowRoot's innerHTML getter steps are to return the result of running fragment serializing algorithm steps
    // with this and true.
    fragment_serializing_algorithm_steps(this, cx, true, false).map(TrustedHTMLOrDOMString::DOMString)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-gethtml
pub(crate) fn get_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    options: GetHTMLOptions<'_>,
) -> WebIdlResult<Utf16String> {
    // ShadowRoot's getHTML(options) method steps are to return the result of HTML fragment serialization algorithm with
    // this, options["serializableShadowRoots"], and options["shadowRoots"].
    Ok(html_fragment_serialization(
        this,
        cx,
        options.serializable_shadow_roots,
        &options.shadow_roots.to_vec(),
    ))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-shadowroot-innerhtml
pub(crate) fn set_inner_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedHTMLOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input
    //    algorithm with this's relevant global object, the given value, a new SetHTMLUnsafeOptions dictionary,
    //    "ShadowRoot innerHTML", this's node document's type, and false.
    let (compliant_string, trusted_options) =
        get_trusted_type_compliant_input_for_legacy_sink(cx.vm(), this, value, "ShadowRoot innerHTML", false)?;

    // 2. Filter and set HTML given this, compliantString, compliantOptions, and Legacy.
    filter_and_set_html(
        this,
        cx,
        &compliant_string,
        InsertionOptions::legacy(trusted_options, false),
        FragmentParserMode::Legacy,
    )
}
