/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTMLAllCollection interface, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface
//!
//! NB: The only HTMLAllCollection is the one document.all returns, which is rooted at the document and whose filter
//!     matches all elements, so the elements it represents are the document's descendant elements in tree order.

use core::ffi::c_void;

use ak::Utf16StringUnits;

use crate::dom::character_data::units_of_view;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Where an HTML::HTMLAllCollection keeps the pointer to its root, in bytes from the start of its cell, which
/// HTMLAllCollection.cpp asserts.
pub const HTML_ALL_COLLECTION_ROOT_OFFSET: usize = 24;

/// The classes of the "all"-named elements.
const ALL_NAMED_ELEMENT_CLASSES: [NodeClassId; 14] = [
    NodeClassId::HTMLAnchorElement,
    NodeClassId::HTMLButtonElement,
    NodeClassId::HTMLEmbedElement,
    NodeClassId::HTMLFormElement,
    NodeClassId::HTMLFrameElement,
    NodeClassId::HTMLFrameSetElement,
    NodeClassId::HTMLIFrameElement,
    NodeClassId::HTMLImageElement,
    NodeClassId::HTMLInputElement,
    NodeClassId::HTMLMapElement,
    NodeClassId::HTMLMetaElement,
    NodeClassId::HTMLObjectElement,
    NodeClassId::HTMLSelectElement,
    NodeClassId::HTMLTextAreaElement,
];

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#all-named-elements
fn is_all_named_element(element: NodeRef) -> bool {
    // The following elements are "all"-named elements: a, button, embed, form, frame, frameset, iframe, img, input, map, meta, object, select, and textarea
    let class = element.class_id();
    ALL_NAMED_ELEMENT_CLASSES.iter().any(|&all_named| class.is_a(all_named))
}

/// The elements the collection rooted at `root` represents, in tree order.
fn elements(root: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(root.next_in_subtree(root), move |node| node.next_in_subtree(root))
        .filter(|node| node.is_element())
}

/// The value of the name content attribute of `element` where it is not empty, which C++'s Element::name() keeps.
pub(crate) fn non_empty_name<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a StringField> {
    let element = element.read(main_thread).as_element()?;
    attribute_in_no_namespace(element, "name").filter(|name| !name.is_empty())
}

/// The ID of `element` where it is not empty.
pub(crate) fn non_empty_id<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a FlyStringField> {
    let element = element.read(main_thread).as_element()?;
    element.id().filter(|id| !id.is_empty())
}

#[inline(always)]
fn units_are_empty(units: Utf16StringUnits<'_>) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.is_empty(),
        Utf16StringUnits::Utf16(units) => units.is_empty(),
    }
}

/// Whether `element` is in the subCollection of getting the "all"-named element(s) given `name`, which is not empty.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
fn matches_name(main_thread: &MainThread<'_>, element: NodeRef, name: Utf16StringUnits<'_>) -> bool {
    // * "all"-named elements with a name attribute equal to name, or
    if is_all_named_element(element)
        && non_empty_name(main_thread, element).is_some_and(|element_name| units_equal(element_name.units(), name))
    {
        return true;
    }

    // * elements with an ID equal to name.
    non_empty_id(main_thread, element).is_some_and(|id| units_equal(id.units(), name))
}

/// What getting the "all"-named element(s) finds.
pub(crate) enum AllNamedElements {
    None,
    One(NodeRef),
    Many,
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
fn get_the_all_named_elements(
    main_thread: &MainThread<'_>,
    root: NodeRef,
    name: Utf16StringUnits<'_>,
) -> AllNamedElements {
    // 1. If name is the empty string, return null.
    if units_are_empty(name) {
        return AllNamedElements::None;
    }

    // 2. Let subCollection be an HTMLCollection object rooted at the same Document as collection, whose filter matches
    //    only elements that are either:
    // NB: C++ makes the HTMLCollection where there is more than one such element, which is all that is returned.
    let mut matching = elements(root).filter(|&element| matches_name(main_thread, element, name));
    let Some(first) = matching.next() else {
        // 4. If subCollection is empty, return null.
        return AllNamedElements::None;
    };

    // 3. If there is exactly one element in subCollection, then return that element.
    if matching.next().is_none() {
        return AllNamedElements::One(first);
    }

    // 5. Otherwise, return subCollection.
    AllNamedElements::Many
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed
fn get_the_all_indexed_element(root: NodeRef, index: u32) -> Option<NodeRef> {
    // To get the "all"-indexed element from an HTMLAllCollection collection given an index index, return the indexth
    // element in collection, or null if there is no such indexth element.
    elements(root).nth(index as usize)
}

/// The number the string `name_or_index` represents, if it is an array index property name.
fn parse_array_index_property_name(name_or_index: Utf16StringUnits<'_>) -> Option<u32> {
    let mut value: u64 = 0;
    let mut length = 0usize;
    let mut first = 0u16;
    let mut is_digits = true;
    let mut add = |unit: u16| {
        if length == 0 {
            first = unit;
        }
        length += 1;
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
            is_digits = false;
            return;
        }
        value = value
            .saturating_mul(10)
            .saturating_add(u64::from(unit - u16::from(b'0')));
    };
    match name_or_index {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().for_each(|&unit| add(u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => units.iter().for_each(|&unit| add(unit)),
    }
    if length == 0 || !is_digits || (first == u16::from(b'0') && length > 1) {
        return None;
    }
    if value >= u64::from(u32::MAX) {
        return None;
    }
    Some(value as u32)
}

/// The supported property names of the collection rooted at `root`.
/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
fn supported_property_names(main_thread: &MainThread<'_>, root: NodeRef) -> Vec<ak::Utf16FlyString> {
    // The supported property names consist of the non-empty values of all the id attributes of all the
    // elements represented by the collection, and the non-empty values of all the name attributes of
    // all the "all"-named elements represented by the collection, in tree order, ignoring later duplicates,
    // with the id of an element preceding its name if it contributes both, they differ from each other, and
    // neither is the duplicate of an earlier entry.
    let mut names: Vec<ak::Utf16FlyString> = Vec::new();
    for element in elements(root) {
        if let Some(id) = non_empty_id(main_thread, element) {
            let id = id.to_fly_string();
            if !names.contains(&id) {
                names.push(id);
            }
        }

        if is_all_named_element(element)
            && let Some(name) = non_empty_name(main_thread, element)
            && !names
                .iter()
                .any(|existing| units_equal(existing.as_units(), name.units()))
        {
            names.push(name.to_fly_string());
        }
    }
    names
}

/// The number of elements the HTMLAllCollection rooted at `root` represents.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-length
pub(crate) fn length(root: NodeRef) -> u32 {
    // The length getter steps are to return the number of nodes represented by the collection.
    elements(root).count() as u32
}

/// The "all"-indexed element `index` of the HTMLAllCollection rooted at `root`, or null.
///
/// # Safety
///
/// The root must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_all_collection_indexed_element(root: &NodeCell, index: u32) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The root is live.
    let root = unsafe { NodeRef::from_cell(root, &main_thread) };
    get_the_all_indexed_element(root, index).map_or(core::ptr::null(), |element| element.cell() as *const NodeCell)
}

/// The result of getting the "all"-named element(s) of the HTMLAllCollection rooted at `root` given the string of
/// `length` code units at `latin1` or `utf16`: the element to return, or null, with `many` set where an HTMLCollection
/// of the elements whose name or ID is the string is to be returned instead.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
///
/// # Safety
///
/// The root must be live, the code units must be valid for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_all_collection_named(
    root: &NodeCell,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    many: &mut bool,
) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The root is live.
    let root = unsafe { NodeRef::from_cell(root, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { units_of_view(latin1, utf16, length) };
    *many = false;
    match get_the_all_named_elements(&main_thread, root, name) {
        AllNamedElements::None => core::ptr::null(),
        AllNamedElements::One(element) => element.cell() as *const NodeCell,
        AllNamedElements::Many => {
            *many = true;
            core::ptr::null()
        }
    }
}

/// The result of getting the "all"-indexed or named element(s) of the HTMLAllCollection rooted at `root` given
/// `name_or_index` where `allow_index` is true, or of getting the "all"-named element(s) given it where it is false.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed-or-named
pub(crate) fn get_the_all_indexed_or_named_elements(
    main_thread: &MainThread<'_>,
    root: NodeRef,
    name_or_index: Utf16StringUnits<'_>,
    allow_index: bool,
) -> AllNamedElements {
    // 1. If nameOrIndex, converted to a JavaScript String value, is an array index property name, return the result of
    //    getting the "all"-indexed element from collection given the number represented by nameOrIndex.
    if allow_index && let Some(index) = parse_array_index_property_name(name_or_index) {
        return get_the_all_indexed_element(root, index).map_or(AllNamedElements::None, AllNamedElements::One);
    }

    // 2. Return the result of getting the "all"-named element(s) from collection given nameOrIndex.
    get_the_all_named_elements(main_thread, root, name_or_index)
}

/// Whether `element` is in the HTMLCollection that getting the "all"-named element(s) given the string whose raw word
/// is `name` returns, for the filter of that collection in C++.
///
/// # Safety
///
/// The element and the string must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_all_collection_element_matches_name(element: &NodeCell, name: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    if !element.is_element() {
        return false;
    }
    // SAFETY: The caller lends the string for the call.
    let name = unsafe { ak::Utf16String::from_raw_borrowed(name) };
    matches_name(&main_thread, element, name.as_units())
}

/// Calls `append` with `names` and the raw word of each supported property name of the HTMLAllCollection rooted at
/// `root`, in order, which takes a reference to each.
///
/// # Safety
///
/// The root must be live, `append` must be callable with `names`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_all_collection_supported_property_names(
    root: &NodeCell,
    names: *mut c_void,
    append: unsafe extern "C" fn(names: *mut c_void, name: usize),
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The root is live.
    let root = unsafe { NodeRef::from_cell(root, &main_thread) };
    for name in supported_property_names(&main_thread, root) {
        // SAFETY: Guaranteed by the caller, and the string lives for the call.
        unsafe { append(names, name.raw_identity()) };
    }
}
