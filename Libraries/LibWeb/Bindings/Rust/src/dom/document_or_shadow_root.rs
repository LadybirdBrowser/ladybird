/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the DocumentOrShadowRoot and ParentNode mixins, and of the other members that several node interfaces
//! share, that are implemented in Rust. They call LibWeb through the exports in DOM/NodeBindingsExports.cpp.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, discard_hook_exception, hook_exception};
use crate::bindings::interface::{Interface, Ref, cell_from_abi};
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};
use crate::css::style_sheet_list::StyleSheetList;
use crate::dom::collection::nodes_of;
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node::node_of;
use crate::dom::node_list::NodeList;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::custom_state_set::CustomStateSet;

/// The elements of a node that web_dom_node_element() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum NodeElement {
    Active = 0,
    AssignedSlot = 1,
}

/// The objects of a node that web_dom_node_object() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum NodeObject {
    CustomElementRegistry = 0,
    StyleSheets = 1,
    Children = 2,
    ChildNodes = 3,
    Labels = 4,
    CustomStateSet = 5,
}

/// The collections of the elements of a node that web_dom_node_collection() makes.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum NodeCollection {
    TagName = 0,
    TagNameNS = 1,
    ClassName = 2,
    Name = 3,
}

unsafe extern "C" {
    fn web_dom_node_element(node: *mut c_void, which: NodeElement) -> *mut c_void;
    pub(crate) fn web_dom_node_object(node: *mut c_void, which: NodeObject) -> *mut c_void;
    fn web_dom_node_collection(
        node: *mut c_void,
        which: NodeCollection,
        has_first: bool,
        first: usize,
        second: usize,
    ) -> *mut c_void;
    fn web_dom_parent_node_move_before(
        exception: *mut HookException,
        parent: *mut c_void,
        node: *mut c_void,
        child: *mut c_void,
    ) -> bool;
    fn web_dom_parent_node_query_selector(
        exception: *mut HookException,
        node: *mut c_void,
        selectors: usize,
        all: bool,
        result: *mut *mut c_void,
    ) -> bool;
}

fn node_element(this: &DomNode, which: NodeElement) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live document or shadow root, and LibWeb returns null or a live element.
    Ok(unsafe { DomNode::from_ptr(web_dom_node_element(this.as_ptr(), which)) })
}

/// The object of the node, which LibWeb keeps, if it has one. `T` must be the interface of the object.
pub(crate) fn node_object<T: Interface>(this: &DomNode, which: NodeObject) -> Option<Ref<T>> {
    // SAFETY: The node is live and has the object.
    let object = unsafe { web_dom_node_object(this.as_ptr(), which) };
    // SAFETY: LibWeb returns null or the live cell of an object of the interface.
    (!object.is_null()).then(|| unsafe { cell_from_abi(object) })
}

/// The collection of the nodes of the node that LibWeb makes, an object of the interface `T`.
pub(crate) fn node_collection<T: Interface>(
    this: &DomNode,
    which: NodeCollection,
    first: Option<&Utf16String>,
    second: Option<&Utf16String>,
) -> WebIdlResult<Ref<T>> {
    // SAFETY: The node is a live node of an interface with the collection, and the strings are lent for the call.
    let collection = unsafe {
        web_dom_node_collection(
            this.as_ptr(),
            which,
            first.is_some(),
            first.map_or(0, Utf16String::raw_identity),
            second.map_or(0, Utf16String::raw_identity),
        )
    };
    // SAFETY: LibWeb returns the live cell of a collection.
    Ok(unsafe { cell_from_abi(collection) })
}

/// https://dom.spec.whatwg.org/#dom-documentorshadowroot-customelementregistry
pub(crate) fn custom_element_registry(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<CustomElementRegistry>>> {
    // SAFETY: The node is a live document, shadow root or element.
    let registry = unsafe { web_dom_node_object(this.as_ptr(), NodeObject::CustomElementRegistry) };
    // SAFETY: LibWeb returns the cell of a live CustomElementRegistry, or null.
    Ok((!registry.is_null()).then(|| unsafe { cell_from_abi(registry) }))
}

/// https://drafts.csswg.org/cssom/#dom-documentorshadowroot-stylesheets
pub(crate) fn style_sheets(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<StyleSheetList>> {
    // SAFETY: The node is a live document or shadow root, which keeps its StyleSheetList.
    let style_sheets = unsafe { web_dom_node_object(this.as_ptr(), NodeObject::StyleSheets) };
    // SAFETY: LibWeb returns the cell of a live StyleSheetList.
    Ok(unsafe { cell_from_abi(style_sheets) })
}

/// The states set of the element, which LibWeb makes on first use.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#states-set
pub(crate) fn states_set(this: &DomNode) -> Ref<CustomStateSet> {
    // SAFETY: The node is a live element, which keeps its states set.
    let states_set = unsafe { web_dom_node_object(this.as_ptr(), NodeObject::CustomStateSet) };
    // SAFETY: LibWeb returns the cell of a live CustomStateSet.
    unsafe { cell_from_abi(states_set) }
}

/// https://drafts.csswg.org/cssom/#dom-documentorshadowroot-adoptedstylesheets
pub(crate) fn adopted_style_sheets<'w>(
    this: &DomNode,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    // NB: The array is of the world of the call, see adopted_style_sheets::adopted_style_sheets().
    Ok(super::adopted_style_sheets::adopted_style_sheets(cx, this.as_ptr()).to_world_value(cx))
}

/// https://drafts.csswg.org/cssom/#dom-documentorshadowroot-adoptedstylesheets
pub(crate) fn set_adopted_style_sheets<'w>(
    this: &DomNode,
    cx: &mut BrandedCallContext<'w>,
    value: world::Value<'w>,
) -> WebIdlResult<()> {
    Ok(super::adopted_style_sheets::set_adopted_style_sheets(
        cx,
        this.as_ptr(),
        value.raw(),
    )?)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-documentorshadowroot-activeelement
pub(crate) fn active_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    node_element(this, NodeElement::Active)
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreenelement
pub(crate) fn fullscreen_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The bindings hold the element at once.
    Ok(unsafe { dom_bindings::fullscreen_element(cx, this.cell()) }.map(node_of))
}

/// https://w3c.github.io/picture-in-picture/#dom-documentorshadowroot-pictureinpictureelement
pub(crate) fn picture_in_picture_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The bindings hold the element at once.
    Ok(unsafe { dom_bindings::picture_in_picture_element(cx, this.cell()) }.map(node_of))
}

/// https://w3c.github.io/pointerlock/#dom-documentorshadowroot-pointerlockelement
pub(crate) fn pointer_lock_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(crate::pointer_lock::pointer_lock_element(*this, cx))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-children
pub(crate) fn children(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    Ok(node_object(this, NodeObject::Children).expect("a parent node keeps its children collection"))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-movebefore
pub(crate) fn move_before(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    node: DomNode,
    child: Option<DomNode>,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the nodes are live, and this is a parent node.
    let completed = unsafe {
        web_dom_parent_node_move_before(
            &raw mut exception,
            this.as_ptr(),
            node.as_ptr(),
            child.map_or(core::ptr::null_mut(), |child| child.as_ptr()),
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

fn query_selector_result(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    selectors: &Utf16String,
    all: bool,
) -> WebIdlResult<*mut c_void> {
    let mut exception = HookException::new();
    let mut result = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, the node is a live parent node, and the selectors are lent for the call.
    let completed = unsafe {
        web_dom_parent_node_query_selector(
            &raw mut exception,
            this.as_ptr(),
            selectors.raw_identity(),
            all,
            &raw mut result,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(result)
}

/// The nodes that querySelectorAll() with the parent node as this returns, or none if it throws.
pub(crate) fn query_selector_all_nodes<'v>(
    vm: &'v Vm,
    node: DomNode,
    selectors: &Utf16String,
) -> Option<MarkedVec<'v, DomNode>> {
    let mut exception = HookException::new();
    let mut node_list = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, the node is a live parent node, and the selectors are lent for the call.
    let completed = unsafe {
        web_dom_parent_node_query_selector(
            &raw mut exception,
            node.as_ptr(),
            selectors.raw_identity(),
            true,
            &raw mut node_list,
        )
    };
    if !completed {
        discard_hook_exception(&mut exception);
        return None;
    }
    // SAFETY: LibWeb returns the live cell of a NodeList where the call completed normally.
    let node_list = unsafe { cell_from_abi::<NodeList>(node_list) };
    Some(nodes_of(vm, node_list.collection()))
}

/// The elements that getElementsByTagName() with the parent node as this returns.
pub(crate) fn elements_by_tag_name<'v>(
    vm: &'v Vm,
    node: DomNode,
    qualified_name: &Utf16String,
) -> MarkedVec<'v, DomNode> {
    // SAFETY: The node is a live parent node, and the name is lent for the call.
    let collection = unsafe {
        web_dom_node_collection(
            node.as_ptr(),
            NodeCollection::TagName,
            true,
            qualified_name.raw_identity(),
            0,
        )
    };
    // SAFETY: LibWeb returns the live cell of an HTMLCollection.
    let collection = unsafe { cell_from_abi::<HTMLCollection>(collection) };
    nodes_of(vm, collection.collection())
}

/// https://dom.spec.whatwg.org/#dom-parentnode-queryselector
pub(crate) fn query_selector(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    selectors: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    let element = query_selector_result(this, cx, &selectors, false)?;
    // SAFETY: LibWeb returns null or a live element.
    Ok(unsafe { DomNode::from_ptr(element) })
}

/// https://dom.spec.whatwg.org/#dom-parentnode-queryselectorall
pub(crate) fn query_selector_all(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    selectors: Utf16String,
) -> WebIdlResult<Ref<NodeList>> {
    let node_list = query_selector_result(this, cx, &selectors, true)?;
    // SAFETY: LibWeb returns the live cell of a NodeList where the call completed normally.
    Ok(unsafe { cell_from_abi(node_list) })
}

/// https://dom.spec.whatwg.org/#dom-document-getelementsbytagname
pub(crate) fn get_elements_by_tag_name(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<Ref<HTMLCollection>> {
    node_collection(this, NodeCollection::TagName, Some(&qualified_name), None)
}

/// https://dom.spec.whatwg.org/#dom-document-getelementsbytagnamens
pub(crate) fn get_elements_by_tag_name_ns(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<Ref<HTMLCollection>> {
    node_collection(this, NodeCollection::TagNameNS, namespace.as_ref(), Some(&local_name))
}

/// https://dom.spec.whatwg.org/#dom-document-getelementsbyclassname
pub(crate) fn get_elements_by_class_name(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    class_names: Utf16String,
) -> WebIdlResult<Ref<HTMLCollection>> {
    node_collection(this, NodeCollection::ClassName, Some(&class_names), None)
}

/// https://drafts.csswg.org/cssom-view/#dom-document-elementfrompoint
pub(crate) fn element_from_point(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    x: f64,
    y: f64,
) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live document or shadow root, and the element is wrapped before anything calls into C++.
    Ok(unsafe {
        libweb_rust::html::mouse_selection::element_from_point(cx, this.cell(), x, y)
            .map(|element| DomNode::from_cell(element))
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-document-elementsfrompoint
pub(crate) fn elements_from_point<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
    x: f64,
    y: f64,
) -> WebIdlResult<MarkedVec<'vm, DomNode>> {
    let elements = MarkedVec::new(cx.vm());
    libweb_rust::html::mouse_selection::elements_from_point(cx, this.cell(), x, y, |element| {
        // SAFETY: The element is live, and the MarkedVec roots it before anything calls into C++.
        elements.push(unsafe { DomNode::from_cell(element) });
    });
    Ok(elements)
}

/// https://dom.spec.whatwg.org/#dom-slottable-assignedslot
pub(crate) fn assigned_slot(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    node_element(this, NodeElement::AssignedSlot)
}
