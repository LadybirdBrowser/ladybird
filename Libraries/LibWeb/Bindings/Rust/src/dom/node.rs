/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Node that are implemented in Rust, https://dom.spec.whatwg.org/#interface-node

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, CloneNodeError, HookException, NodesOrStringsMethod, TreeLink};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::{
    DomNode, NodeOrDOMString, check_validity, dom_exception, hook_exception, insert_nodes_or_strings,
    validity_exception,
};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::document_or_shadow_root::{NodeObject, node_object};
use crate::dom::element::relevant_global_object_of_node_document;
use crate::dom::node_list::NodeList;
use crate::html::html_insertion::{
    FragmentParserMode, InsertionOptions, filter_and_pre_insert_html, filter_and_replace_with_html,
    parent_for_html_insertion,
};
use crate::html::sanitizer::SetHTMLOptions;
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_html_parser_options::SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions;
use crate::trusted_types::trusted_type_policy::{DocumentType, get_trusted_type_compliant_input};

/// https://dom.spec.whatwg.org/#dom-node-nodetype
#[inline(always)]
pub(crate) fn node_type(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::node_type(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-node-isconnected
#[inline(always)]
pub(crate) fn is_connected(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::is_connected(cx, this.cell()))
}

/// The node that the cell is, which the DOM keeps alive for as long as it keeps `this` alive.
#[inline(always)]
pub(crate) fn node_of(cell: &NodeCell) -> DomNode {
    // SAFETY: The entry points of libweb_rust return live nodes.
    unsafe { DomNode::from_cell(cell) }
}

/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
#[inline(always)]
pub(crate) fn owner_document(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::owner_document(cx, this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-node-getrootnode
#[inline(always)]
pub(crate) fn get_root_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    options: GetRootNodeOptions,
) -> WebIdlResult<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(node_of(unsafe {
        dom_bindings::get_root_node(cx, this.cell(), options.composed)
    }))
}

/// https://dom.spec.whatwg.org/#dictdef-getrootnodeoptions
pub(crate) struct GetRootNodeOptions {
    pub(crate) composed: bool,
}

/// https://dom.spec.whatwg.org/#dom-node-parentnode
#[inline(always)]
pub(crate) fn parent_node(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, cx, TreeLink::Parent))
}

/// https://dom.spec.whatwg.org/#dom-node-childnodes
pub(crate) fn child_nodes(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NodeList>> {
    // The childNodes getter steps are to return a NodeList rooted at this matching only children.
    // NB: A node keeps the NodeList it returns in its C++ rare data, and so returns the same one each time.
    Ok(node_object(this, NodeObject::ChildNodes).expect("a node keeps its child nodes list"))
}

/// https://dom.spec.whatwg.org/#dom-node-firstchild
#[inline(always)]
pub(crate) fn first_child(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, cx, TreeLink::FirstChild))
}

/// https://dom.spec.whatwg.org/#dom-node-lastchild
#[inline(always)]
pub(crate) fn last_child(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, cx, TreeLink::LastChild))
}

/// https://dom.spec.whatwg.org/#dom-node-previoussibling
#[inline(always)]
pub(crate) fn previous_sibling(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, cx, TreeLink::PreviousSibling))
}

/// https://dom.spec.whatwg.org/#dom-node-nextsibling
#[inline(always)]
pub(crate) fn next_sibling(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, cx, TreeLink::NextSibling))
}

#[inline(always)]
pub(crate) fn tree_link(this: &DomNode, cx: &BrandedCallContext<'_>, link: TreeLink) -> Option<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    unsafe { dom_bindings::tree_link(cx, this.cell(), link) }.map(node_of)
}

/// https://dom.spec.whatwg.org/#dom-node-parentelement
#[inline(always)]
pub(crate) fn parent_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::parent_element(cx, this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-node-haschildnodes
#[inline(always)]
pub(crate) fn has_child_nodes(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::has_child_nodes(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-node-isequalnode
#[inline(always)]
pub(crate) fn is_equal_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    other_node: Option<DomNode>,
) -> WebIdlResult<bool> {
    Ok(dom_bindings::is_equal_node(
        cx,
        this.cell(),
        other_node.as_ref().map(DomNode::cell),
    ))
}

/// https://dom.spec.whatwg.org/#dom-node-issamenode
#[inline(always)]
pub(crate) fn is_same_node(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    other_node: Option<DomNode>,
) -> WebIdlResult<bool> {
    // The isSameNode(otherNode) method steps are to return true if otherNode is this; otherwise false.
    Ok(other_node == Some(*this))
}

/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
#[inline(always)]
pub(crate) fn compare_document_position(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    other: DomNode,
) -> WebIdlResult<u16> {
    Ok(dom_bindings::compare_document_position(cx, this.cell(), other.cell()))
}

/// https://dom.spec.whatwg.org/#dom-node-contains
#[inline(always)]
pub(crate) fn contains(this: &DomNode, cx: &BrandedCallContext<'_>, other: Option<DomNode>) -> WebIdlResult<bool> {
    Ok(dom_bindings::contains(
        cx,
        this.cell(),
        other.as_ref().map(DomNode::cell),
    ))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-firstelementchild
#[inline(always)]
pub(crate) fn first_element_child(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::first_element_child(cx, this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-lastelementchild
#[inline(always)]
pub(crate) fn last_element_child(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::last_element_child(cx, this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-childelementcount
#[inline(always)]
pub(crate) fn child_element_count(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::child_element_count(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-nonelementparentnode-getelementbyid
#[inline(always)]
pub(crate) fn get_element_by_id(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    element_id: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::get_element_by_id(cx, this.cell(), &element_id) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-previouselementsibling
#[inline(always)]
pub(crate) fn previous_element_sibling(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::previous_element_sibling(cx, this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-nextelementsibling
#[inline(always)]
pub(crate) fn next_element_sibling(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::next_element_sibling(cx, this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-node-nodename
#[inline(always)]
pub(crate) fn node_name(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::node_name(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
#[inline(always)]
pub(crate) fn text_content(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(dom_bindings::text_content(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
#[inline(always)]
pub(crate) fn set_text_content(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Option<Utf16String>,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The node is live, the slot holds no exception, and the bindings run on the main thread.
    if !unsafe { dom_bindings::set_text_content(cx, this.cell(), value.as_ref(), &mut exception) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
#[inline(always)]
pub(crate) fn node_value(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(dom_bindings::node_value(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
#[inline(always)]
pub(crate) fn set_node_value(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Option<Utf16String>,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The node is live, the slot holds no exception, and the bindings run on the main thread.
    if !unsafe { dom_bindings::set_node_value(cx, this.cell(), value.as_ref(), &mut exception) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-node-normalize
#[inline(always)]
pub(crate) fn normalize(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::normalize(cx, this.cell());
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-node-clonenode
#[inline(always)]
pub(crate) fn clone_node(this: &DomNode, cx: &BrandedCallContext<'_>, subtree: bool) -> WebIdlResult<DomNode> {
    let mut exception = HookException::new();
    // SAFETY: The node is live, the slot holds no exception, and the bindings run on the main thread.
    match unsafe { dom_bindings::clone_node(cx, this.cell(), subtree, &mut exception) } {
        Ok(copy) => Ok(node_of(copy)),
        Err(CloneNodeError::IsAShadowRoot) => Err(dom_exception("NotSupportedError", "Cannot clone shadow root")),
        Err(CloneNodeError::Append(validity)) => Err(validity_exception(validity)),
        Err(CloneNodeError::Threw) => Err(hook_exception(cx.vm(), &mut exception)),
    }
}

/// https://dom.spec.whatwg.org/#dom-node-lookupprefix
#[inline(always)]
pub(crate) fn lookup_prefix(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
) -> WebIdlResult<Option<Utf16String>> {
    Ok(dom_bindings::lookup_prefix(cx, this.cell(), namespace.as_ref()))
}

/// https://dom.spec.whatwg.org/#dom-node-lookupnamespaceuri
#[inline(always)]
pub(crate) fn lookup_namespace_uri(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    prefix: Option<Utf16String>,
) -> WebIdlResult<Option<Utf16String>> {
    Ok(dom_bindings::lookup_namespace_uri(cx, this.cell(), prefix.as_ref()))
}

/// https://dom.spec.whatwg.org/#dom-node-isdefaultnamespace
#[inline(always)]
pub(crate) fn is_default_namespace(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
) -> WebIdlResult<bool> {
    Ok(dom_bindings::is_default_namespace(cx, this.cell(), namespace.as_ref()))
}

/// https://dom.spec.whatwg.org/#dom-node-insertbefore
#[inline(always)]
pub(crate) fn insert_before(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    node: DomNode,
    child: Option<DomNode>,
) -> WebIdlResult<DomNode> {
    // The insertBefore(node, child) method steps are to return the result of pre-inserting node into this before
    // child.
    check_validity(dom_bindings::pre_insert(
        cx,
        this.cell(),
        node.cell(),
        child.as_ref().map(DomNode::cell),
    ))?;
    Ok(node)
}

/// https://dom.spec.whatwg.org/#dom-node-appendchild
#[inline(always)]
pub(crate) fn append_child(this: &DomNode, cx: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<DomNode> {
    // The appendChild(node) method steps are to return the result of appending node to this.
    // https://dom.spec.whatwg.org/#concept-node-append
    // To append a node to a parent, pre-insert node into parent before null.
    check_validity(dom_bindings::pre_insert(cx, this.cell(), node.cell(), None))?;
    Ok(node)
}

/// https://dom.spec.whatwg.org/#dom-node-replacechild
#[inline(always)]
pub(crate) fn replace_child(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    node: DomNode,
    child: DomNode,
) -> WebIdlResult<DomNode> {
    // The replaceChild(node, child) method steps are to return the result of replacing child with node within this.
    check_validity(dom_bindings::replace_child(cx, this.cell(), node.cell(), child.cell()))?;
    Ok(child)
}

/// https://dom.spec.whatwg.org/#dom-node-removechild
#[inline(always)]
pub(crate) fn remove_child(this: &DomNode, cx: &BrandedCallContext<'_>, child: DomNode) -> WebIdlResult<DomNode> {
    // The removeChild(child) method steps are to return the result of pre-removing child from this.
    if !dom_bindings::pre_remove(cx, this.cell(), child.cell()) {
        return Err(dom_exception("NotFoundError", "Child does not belong to this node"));
    }
    Ok(child)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-prepend
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "the arguments of the call keep the nodes alive")
)]
pub(crate) fn prepend(this: &DomNode, cx: &BrandedCallContext<'_>, nodes: Vec<NodeOrDOMString>) -> WebIdlResult<()> {
    insert_nodes_or_strings(this, cx, NodesOrStringsMethod::Prepend, &nodes)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-append
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "the arguments of the call keep the nodes alive")
)]
pub(crate) fn append(this: &DomNode, cx: &BrandedCallContext<'_>, nodes: Vec<NodeOrDOMString>) -> WebIdlResult<()> {
    insert_nodes_or_strings(this, cx, NodesOrStringsMethod::Append, &nodes)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-replacechildren
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "the arguments of the call keep the nodes alive")
)]
pub(crate) fn replace_children(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    nodes: Vec<NodeOrDOMString>,
) -> WebIdlResult<()> {
    insert_nodes_or_strings(this, cx, NodesOrStringsMethod::ReplaceChildren, &nodes)
}

/// https://dom.spec.whatwg.org/#dom-childnode-before
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "the arguments of the call keep the nodes alive")
)]
pub(crate) fn before(this: &DomNode, cx: &BrandedCallContext<'_>, nodes: Vec<NodeOrDOMString>) -> WebIdlResult<()> {
    insert_nodes_or_strings(this, cx, NodesOrStringsMethod::Before, &nodes)
}

/// https://dom.spec.whatwg.org/#dom-childnode-after
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "the arguments of the call keep the nodes alive")
)]
pub(crate) fn after(this: &DomNode, cx: &BrandedCallContext<'_>, nodes: Vec<NodeOrDOMString>) -> WebIdlResult<()> {
    insert_nodes_or_strings(this, cx, NodesOrStringsMethod::After, &nodes)
}

/// https://dom.spec.whatwg.org/#dom-childnode-replacewith
#[cfg_attr(
    ladybird_gc_lints,
    expect(gc_container_on_stack, reason = "the arguments of the call keep the nodes alive")
)]
pub(crate) fn replace_with(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    nodes: Vec<NodeOrDOMString>,
) -> WebIdlResult<()> {
    insert_nodes_or_strings(this, cx, NodesOrStringsMethod::ReplaceWith, &nodes)
}

/// https://dom.spec.whatwg.org/#dom-childnode-remove
#[inline(always)]
pub(crate) fn remove(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::remove_from_parent(cx, this.cell());
    Ok(())
}

unsafe extern "C" {
    fn web_dom_node_base_uri(node: *mut core::ffi::c_void) -> usize;
}

/// https://dom.spec.whatwg.org/#dom-node-baseuri
pub(crate) fn base_uri(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // NB: C++ runs the steps, as the node document keeps its URLs there.
    // SAFETY: The node is live, and LibWeb hands over the serialized URL, which is ASCII.
    let base_url = unsafe { Utf16String::from_raw_owned(web_dom_node_base_uri(this.as_ptr())) };
    Ok(UsvString::from_ascii_string(base_url))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-beforehtml
pub(crate) fn before_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // 1. Let parent be the parent for HTML insertion given this.
    // 2. If parent is null, then return.
    let Some(parent) = parent_for_html_insertion(this, cx)? else {
        return Ok(());
    };

    // 3. Filter and pre-insert HTML given parent, this, html, options, and Safe.
    filter_and_pre_insert_html(
        &parent,
        cx,
        Some(this),
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-afterhtml
pub(crate) fn after_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // 1. Let parent be the parent for HTML insertion given this.
    // 2. If parent is null, then return.
    let Some(parent) = parent_for_html_insertion(this, cx)? else {
        return Ok(());
    };

    // 3. Filter and pre-insert HTML given parent, this's next sibling, html, options, and Safe.
    filter_and_pre_insert_html(
        &parent,
        cx,
        tree_link(this, cx, TreeLink::NextSibling).as_ref(),
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-replacewithhtml
pub(crate) fn replace_with_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // 1. Let parent be the parent for HTML insertion given this.
    // 2. If parent is null, then return.
    let Some(parent) = parent_for_html_insertion(this, cx)? else {
        return Ok(());
    };

    // 3. Filter and replace with HTML given parent, this, html, options, and Safe.
    filter_and_replace_with_html(
        &parent,
        cx,
        this,
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-beforehtmlunsafe
pub(crate) fn before_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Node beforeHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "Node beforeHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let parent be the parent for HTML insertion given this.
    // 3. If parent is null, then return.
    let Some(parent) = parent_for_html_insertion(this, cx)? else {
        return Ok(());
    };

    // 4. Filter and pre-insert HTML given parent, this, compliantHTML, compliantOptions, and Unsafe.
    filter_and_pre_insert_html(
        &parent,
        cx,
        Some(this),
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-afterhtmlunsafe
pub(crate) fn after_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Node afterHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "Node afterHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let parent be the parent for HTML insertion given this.
    // 3. If parent is null, then return.
    let Some(parent) = parent_for_html_insertion(this, cx)? else {
        return Ok(());
    };

    // 4. Filter and pre-insert HTML given parent, this's next sibling, compliantHTML, compliantOptions, and Unsafe.
    filter_and_pre_insert_html(
        &parent,
        cx,
        tree_link(this, cx, TreeLink::NextSibling).as_ref(),
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-nondocumenttypechildnode-replacewithhtmlunsafe
pub(crate) fn replace_with_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Node replaceWithHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "Node replaceWithHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let parent be the parent for HTML insertion given this.
    // 3. If parent is null, then return.
    let Some(parent) = parent_for_html_insertion(this, cx)? else {
        return Ok(());
    };

    // 4. Filter and replace with HTML given parent, this, compliantHTML, compliantOptions, and Unsafe.
    filter_and_replace_with_html(
        &parent,
        cx,
        this,
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}
