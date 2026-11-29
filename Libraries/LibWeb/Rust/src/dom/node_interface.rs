/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the Node interface that switch on the interface a node implements, and the algorithms they share.
//! https://dom.spec.whatwg.org/#interface-node

use super::attr::attr_value;
use super::attr::set_an_existing_attribute_value;
use super::character_data::replace_data;
use super::hooks::HookException;
use super::node::NodeCell;
use super::node::heap_region_base_copy;
use super::node_core::NodeType;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::queries::concatenated_data;
use super::queries::shadow_including_root;
use super::queries::text_descendants;
use super::replace::replace_all_collecting;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use super::strings::units_are_empty;
use super::tree_version::bump_dom_tree_version;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether the node is a CharacterData node.
/// https://dom.spec.whatwg.org/#characterdata
#[inline(always)]
fn is_character_data(node: NodeRef) -> bool {
    matches!(
        node.node_type(),
        NodeType::TEXT_NODE
            | NodeType::CDATA_SECTION_NODE
            | NodeType::PROCESSING_INSTRUCTION_NODE
            | NodeType::COMMENT_NODE
    )
}

/// The data of the CharacterData node `node`, as a reference of its own to it.
#[inline(always)]
fn data(main_thread: &MainThread<'_>, node: NodeRef) -> ak::Utf16String {
    node.read(main_thread).data().to_utf16_string()
}

/// "Replace data" with node `node`, a CharacterData node, offset 0, count its length, and data `string`.
/// https://dom.spec.whatwg.org/#concept-cd-replace
pub(super) fn replace_all_data(main_thread: &mut MainThread<'_>, node: NodeRef, string: BorrowedString) {
    let length = node.read(main_thread).length();
    let replaced = replace_data(main_thread, node, 0, length, string.units(), Some(string));
    debug_assert!(replaced, "replacing all of the data throws nothing");
}

/// https://dom.spec.whatwg.org/#string-replace-all
///
/// `list` holds the lists of replacing all, above the nodes it holds as the call starts.
pub(super) fn string_replace_all(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    string: BorrowedString,
    list: &mut RootedNodes<'_>,
) {
    // To string replace all with a string string within a node parent, run these steps:

    // 1. Let node be null.
    // 2. If string is not the empty string, then set node to a new Text node whose data is string and node document is
    //    parent’s node document.
    let node = match units_are_empty(string.units()) {
        true => None,
        false => Some(create_text(main_thread, parent.document(), string.to_utf16_string())),
    };

    // 3. Replace all with node within parent.
    replace_all_collecting(main_thread, node, parent, list);
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
fn text_content(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<ak::Utf16String> {
    // The textContent getter steps are to return the following, switching on the interface this implements:
    match node.node_type() {
        // DocumentFragment
        // Element
        //     The descendant text content of this.
        NodeType::DOCUMENT_FRAGMENT_NODE | NodeType::ELEMENT_NODE => {
            // https://dom.spec.whatwg.org/#concept-descendant-text-content
            // The descendant text content of a node node is the concatenation of the data of all the Text node
            // descendants of node, in tree order.
            Some(concatenated_data(main_thread, text_descendants(node)))
        }
        // Attr
        //     This’s value.
        NodeType::ATTRIBUTE_NODE => Some(attr_value(
            main_thread,
            node.attr_core().expect("an Attr node has an Attr core"),
        )),
        // CharacterData
        //     This’s data.
        _ if is_character_data(node) => Some(data(main_thread, node)),
        // Otherwise
        //     Null.
        _ => None,
    }
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
///
/// Answers false where setting the value of an Attr node threw, whose exception `exception` then holds. Can run script.
fn set_text_content(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    node: NodeRef,
    value: BorrowedString,
    list: &mut RootedNodes<'_>,
) -> bool {
    // The textContent setter steps are to, if the given value is null, act as if it was the empty string instead, and
    // then do as described below, switching on the interface this implements:
    // NB: The caller passes the empty string for null.
    match node.node_type() {
        // DocumentFragment
        // Element
        //     String replace all with the given value within this.
        NodeType::DOCUMENT_FRAGMENT_NODE | NodeType::ELEMENT_NODE => {
            // OPTIMIZATION: Replacing nothing with nothing is a no-op. Avoid all invalidation in this case.
            if node.first_child().is_none() && units_are_empty(value.units()) {
                return true;
            }
            string_replace_all(main_thread, node, value, list);
        }
        // Attr
        //     Set an existing attribute value with this and the given value.
        NodeType::ATTRIBUTE_NODE => {
            if !set_an_existing_attribute_value(main_thread, exception, node, value.to_utf16_string()) {
                return false;
            }
        }
        // CharacterData
        //     Replace data with node this, offset 0, count this’s length, and data the given value.
        _ if is_character_data(node) => replace_all_data(main_thread, node, value),
        // Otherwise
        //     Do nothing.
        _ => {}
    }

    // NB: Each child that left or arrived with a box marked the layout tree build for it, and new data marked its text
    //     box. A mark on the node itself would have the build replace its box, which a box that lays out alone does not
    //     survive: the whole document would lay out again.
    bump_dom_tree_version(main_thread, node);
    true
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
fn node_value(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<ak::Utf16String> {
    // The nodeValue getter steps are to return the following, switching on the interface this implements:
    match node.node_type() {
        // Attr
        //     This’s value.
        NodeType::ATTRIBUTE_NODE => Some(attr_value(
            main_thread,
            node.attr_core().expect("an Attr node has an Attr core"),
        )),
        // CharacterData
        //     This’s data.
        _ if is_character_data(node) => Some(data(main_thread, node)),
        // Otherwise
        //     Null.
        _ => None,
    }
}

/// The empty string, or the string whose raw word is `raw`, where it is not 0.
///
/// # Safety
///
/// `raw` must be 0 or the raw word of a live string, which lives for as long as the string is used.
#[inline(always)]
unsafe fn string_or_empty(raw: usize, empty: &ak::Utf16String) -> BorrowedString {
    // SAFETY: Guaranteed by the caller, and the empty string lives for as long as the caller borrows it.
    unsafe { BorrowedString::from_raw(if raw == 0 { empty.raw_identity() } else { raw }) }
}

/// The address of libweb_rust's copy of the heap region base, which compressed node pointers are offsets from, for
/// LibGC to fill in.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_heap_region_base_copy() -> *mut usize {
    heap_region_base_copy()
}

/// The raw word of a reference to the result of the textContent getter on the node, which passes to the caller, or 0
/// for null.
/// https://dom.spec.whatwg.org/#dom-node-textcontent
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_text_content(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    text_content(&mut main_thread, node).map_or(0, ak::Utf16String::into_raw)
}

/// The textContent setter on the node, with the string whose raw word is `value`, or null where it is 0, which answers
/// false where it threw, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#dom-node-textcontent
///
/// # Safety
///
/// The node must be live, `value` 0 or the raw word of a live string, `list` the core of an empty DOM::RootedNodeList
/// that lives for the call, `exception` a slot that holds no exception and lives for the call, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_set_text_content(
    node: &NodeCell,
    value: usize,
    list: &RootedNodeListCore,
    exception: &mut HookException,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    let empty = ak::Utf16String::default();
    // SAFETY: The string is live for the call.
    let value = unsafe { string_or_empty(value, &empty) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    set_text_content(&mut main_thread, exception, node, value, &mut list)
}

/// The raw word of a reference to the result of the nodeValue getter on the node, which passes to the caller, or 0 for
/// null.
/// https://dom.spec.whatwg.org/#dom-node-nodevalue
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_node_value(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    node_value(&mut main_thread, node).map_or(0, ak::Utf16String::into_raw)
}

/// The nodeValue setter on the node, with the string whose raw word is `value`, or null where it is 0, which answers
/// false where it threw, whose exception `exception` then holds.
/// https://dom.spec.whatwg.org/#dom-node-nodevalue
///
/// # Safety
///
/// The node must be live, `value` 0 or the raw word of a live string, `exception` a slot that holds no exception and
/// lives for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_set_node_value(node: &NodeCell, value: usize, exception: &mut HookException) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // The nodeValue setter steps are to, if the given value is null, act as if it was the empty string instead, and
    // then do as described below, switching on the interface this implements:
    let empty = ak::Utf16String::default();
    // SAFETY: The string is live for the call.
    let value = unsafe { string_or_empty(value, &empty) };
    match node.node_type() {
        // Attr
        //     Set an existing attribute value with this and the given value.
        NodeType::ATTRIBUTE_NODE => {
            set_an_existing_attribute_value(&mut main_thread, exception, node, value.to_utf16_string())
        }
        // CharacterData
        //     Replace data with node this, offset 0, count this’s length, and data the given value.
        _ if is_character_data(node) => {
            replace_all_data(&mut main_thread, node, value);
            true
        }
        // Otherwise
        //     Do nothing.
        _ => true,
    }
}

/// String replace all with the string whose raw word is `string` within `parent`, for DOM::Node.
/// https://dom.spec.whatwg.org/#string-replace-all
///
/// # Safety
///
/// The node must be live, `string` the raw word of a live string, `list` the core of an empty DOM::RootedNodeList that
/// lives for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_string_replace_all(parent: &NodeCell, string: usize, list: &RootedNodeListCore) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let parent = unsafe { NodeRef::from_cell(parent, &main_thread) };
    // SAFETY: The string is live for the call.
    let string = unsafe { BorrowedString::from_raw(string) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    string_replace_all(&mut main_thread, parent, string, &mut list);
}

/// The result of getRootNode() on the node, with options["composed"] `composed`.
/// https://dom.spec.whatwg.org/#dom-node-getrootnode
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_get_root_node(node: &NodeCell, composed: bool) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // The getRootNode(options) method steps are to return this’s shadow-including root if options["composed"] is
    // true; otherwise this’s root.
    let root = match composed {
        true => shadow_including_root(node),
        false => node.root(),
    };
    // SAFETY: The root is live as long as the node is.
    unsafe { &*core::ptr::from_ref(root.cell()) }
}

/// The length of the node.
/// https://dom.spec.whatwg.org/#concept-node-length
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_node_length(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    node.read(&main_thread).length()
}

/// The result of the ownerDocument getter on the node.
/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_owner_document(node: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // The ownerDocument getter steps are to return null, if this is a document; otherwise this’s node document.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return None;
    }
    // SAFETY: The node document is live as long as the node is.
    Some(unsafe { &*core::ptr::from_ref(node.document().cell()) })
}
