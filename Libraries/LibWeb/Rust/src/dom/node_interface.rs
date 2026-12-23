/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the Node interface that switch on the interface a node implements, and the algorithms they share.
//! https://dom.spec.whatwg.org/#interface-node

use core::cell::UnsafeCell;

use super::attr::attr_value;
use super::attr::set_an_existing_attribute_value;
use super::bindings::html_uppercased_qualified_name;
use super::character_data::replace_data;
use super::hooks::HookException;
use super::node::NodeCell;
use super::node::heap_region_base_copy;
use super::node_core::NodeType;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::queries::concatenated_data;
use super::queries::text_descendants;
use super::replace::replace_all_collecting;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use super::tree_version::bump_dom_tree_version;
use crate::editing::algorithms::is_character_data;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The names nodeName answers for the nodes of the types that have one name each, which the getter hands out as C++
/// handed out its interned strings, rather than making a string for each call. Made on first use.
struct ConstantNodeNames(UnsafeCell<Option<[ak::Utf16String; 5]>>);

// SAFETY: Only the main thread, which alone has nodes, reads or writes the names.
unsafe impl Sync for ConstantNodeNames {}

static CONSTANT_NODE_NAMES: ConstantNodeNames = ConstantNodeNames(UnsafeCell::new(None));

/// A name of CONSTANT_NODE_NAMES.
#[derive(Clone, Copy)]
enum ConstantNodeName {
    Text,
    CdataSection,
    Comment,
    Document,
    DocumentFragment,
}

fn constant_node_name(_main_thread: &MainThread<'_>, name: ConstantNodeName) -> ak::Utf16String {
    // SAFETY: Only the main thread, which the token stands for, uses the names, and nothing borrows them across this.
    let names = unsafe { &mut *CONSTANT_NODE_NAMES.0.get() }.get_or_insert_with(|| {
        ["#text", "#cdata-section", "#comment", "#document", "#document-fragment"]
            .map(|name| ak::Utf16String::from_ascii(name.as_bytes()))
    });
    names[name as usize].clone()
}

/// https://dom.spec.whatwg.org/#dom-node-nodename
#[inline(always)]
pub(super) fn node_name(main_thread: &MainThread<'_>, node: NodeRef) -> ak::Utf16String {
    // The nodeName getter steps are to return the first matching statement, switching on the interface this
    // implements:
    match node.node_type() {
        // Element
        //     Its HTML-uppercased qualified name.
        NodeType::ELEMENT_NODE => html_uppercased_qualified_name(node).into(),
        // Attr
        //     Its qualified name.
        NodeType::ATTRIBUTE_NODE => node
            .attr_core()
            .expect("an Attr node has an Attr core")
            .qualified_name()
            .parts()
            .as_string()
            .to_fly_string()
            .into(),
        // An exclusive Text node
        //     "#text".
        NodeType::TEXT_NODE => constant_node_name(main_thread, ConstantNodeName::Text),
        // CDATASection
        //     "#cdata-section".
        NodeType::CDATA_SECTION_NODE => constant_node_name(main_thread, ConstantNodeName::CdataSection),
        // ProcessingInstruction
        //     Its target.
        NodeType::PROCESSING_INSTRUCTION_NODE => node
            .processing_instruction_core()
            .expect("the node is a processing instruction")
            .target()
            .to_fly_string()
            .into(),
        // Comment
        //     "#comment".
        NodeType::COMMENT_NODE => constant_node_name(main_thread, ConstantNodeName::Comment),
        // Document
        //     "#document".
        NodeType::DOCUMENT_NODE => constant_node_name(main_thread, ConstantNodeName::Document),
        // DocumentType
        //     Its name.
        NodeType::DOCUMENT_TYPE_NODE => node
            .document_type_core()
            .expect("the node is a doctype")
            .name()
            .to_fly_string()
            .into(),
        // DocumentFragment
        //     "#document-fragment".
        NodeType::DOCUMENT_FRAGMENT_NODE => constant_node_name(main_thread, ConstantNodeName::DocumentFragment),
        _ => unreachable!("a node has one of the types of the interfaces that inherit from Node"),
    }
}

/// The raw word of a reference to the result of the nodeName getter on the node, which passes to the caller.
/// https://dom.spec.whatwg.org/#dom-node-nodename
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_node_name(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, node) = unsafe { main_thread_and_node(node) };
    node_name(&main_thread, node).into_raw()
}

/// The raw word of a reference to the public ID of the doctype `node`, which passes to the caller.
/// https://dom.spec.whatwg.org/#concept-doctype-publicid
///
/// # Safety
///
/// The node must be a live doctype, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_type_public_id(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (_, node) = unsafe { main_thread_and_node(node) };
    let core = node.document_type_core().expect("the node is a doctype");
    core.public_id().to_utf16_string().into_raw()
}

/// The raw word of a reference to the system ID of the doctype `node`, which passes to the caller.
/// https://dom.spec.whatwg.org/#concept-doctype-systemid
///
/// # Safety
///
/// The node must be a live doctype, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_type_system_id(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (_, node) = unsafe { main_thread_and_node(node) };
    let core = node.document_type_core().expect("the node is a doctype");
    core.system_id().to_utf16_string().into_raw()
}

/// The data of the CharacterData node `node`, as a reference of its own to it.
#[inline(always)]
fn data(main_thread: &MainThread<'_>, node: NodeRef) -> ak::Utf16String {
    node.read(main_thread).data().to_utf16_string()
}

/// "Replace data" with node `node`, a CharacterData node, offset 0, count its length, and data `string`.
/// https://dom.spec.whatwg.org/#concept-cd-replace
pub(crate) fn replace_all_data(main_thread: &mut MainThread<'_>, node: NodeRef, string: BorrowedString) {
    let length = node.read(main_thread).length();
    let replaced = replace_data(main_thread, node, 0, length, string.units(), Some(string));
    debug_assert!(replaced, "replacing all of the data throws nothing");
}

/// https://dom.spec.whatwg.org/#string-replace-all
///
/// `list` holds the lists of replacing all, above the nodes it holds as the call starts.
pub(crate) fn string_replace_all(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    string: BorrowedString,
    list: &mut RootedNodes<'_>,
) {
    // To string replace all with a string string within a node parent, run these steps:

    // 1. Let node be null.
    // 2. If string is not the empty string, then set node to a new Text node whose data is string and node document is
    //    parent’s node document.
    let node = match string.units().is_empty() {
        true => None,
        false => Some(create_text(main_thread, parent, string.to_utf16_string())),
    };

    // 3. Replace all with node within parent.
    replace_all_collecting(main_thread, node, parent, list);
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
pub(crate) fn text_content(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<ak::Utf16String> {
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
pub(super) fn set_text_content(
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
            if node.first_child().is_none() && value.units().is_empty() {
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
pub(super) fn node_value(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<ak::Utf16String> {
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
pub(super) unsafe fn string_or_empty(raw: usize, empty: &ak::Utf16String) -> BorrowedString<'_> {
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
    let (mut main_thread, node) = unsafe { main_thread_and_node(node) };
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
    let (mut main_thread, node) = unsafe { main_thread_and_node(node) };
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
    let (mut main_thread, node) = unsafe { main_thread_and_node(node) };
    node_value(&mut main_thread, node).map_or(0, ak::Utf16String::into_raw)
}

/// The nodeValue setter on the node, with the given value, which answers false where it threw, whose exception
/// `exception` then holds.
/// https://dom.spec.whatwg.org/#dom-node-nodevalue
#[inline]
pub(super) fn set_node_value(
    main_thread: &mut MainThread<'_>,
    exception: &mut HookException,
    node: NodeRef,
    value: BorrowedString,
) -> bool {
    // The nodeValue setter steps are to, if the given value is null, act as if it was the empty string instead, and
    // then do as described below, switching on the interface this implements:
    // NB: The caller passes the empty string for null.
    match node.node_type() {
        // Attr
        //     Set an existing attribute value with this and the given value.
        NodeType::ATTRIBUTE_NODE => {
            set_an_existing_attribute_value(main_thread, exception, node, value.to_utf16_string())
        }
        // CharacterData
        //     Replace data with node this, offset 0, count this’s length, and data the given value.
        _ if is_character_data(node) => {
            replace_all_data(main_thread, node, value);
            true
        }
        // Otherwise
        //     Do nothing.
        _ => true,
    }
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
    let (main_thread, node) = unsafe { main_thread_and_node(node) };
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
    let (_, node) = unsafe { main_thread_and_node(node) };
    // The ownerDocument getter steps are to return null, if this is a document; otherwise this’s node document.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return None;
    }
    // SAFETY: The node document is live as long as the node is.
    Some(unsafe { &*core::ptr::from_ref(node.document().cell()) })
}
