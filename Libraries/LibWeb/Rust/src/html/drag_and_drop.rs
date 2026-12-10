/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the drag-and-drop processing model asks of the nodes it drags and drops onto, see
//! Bindings/Rust/src/html/drag_and_drop.rs. https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model

use crate::dom::editability;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::html_element::draggable;
use crate::html::input_state::type_state;
use crate::html::presentational_hints::{attribute, attribute_in_no_namespace};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The first element, going up the ancestor chain, starting at `node`, that has the IDL attribute draggable set to true.
/// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
pub(crate) fn first_draggable_inclusive_ancestor(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    core::iter::successors(Some(node), |node| node.parent())
        .find(|&node| node.class_id().is_a(NodeClassId::HTMLElement) && draggable(main_thread, node))
}

/// The cell of a node that the node the caller holds keeps alive for as long as the caller makes no call into C++.
fn cell_of(_this: &NodeCell, node: NodeRef) -> &NodeCell {
    // SAFETY: The node lives as long as the node the caller holds, for as long as the caller makes no call into C++.
    unsafe { &*core::ptr::from_ref(node.cell()) }
}

/// See first_draggable_inclusive_ancestor().
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
pub unsafe fn draggable_inclusive_ancestor(node: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let this = unsafe { NodeRef::from_cell(node, &main_thread) };
    first_draggable_inclusive_ancestor(&main_thread, this).map(|element| cell_of(node, element))
}

/// See first_draggable_inclusive_ancestor().
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_first_draggable_inclusive_ancestor(node: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    unsafe { draggable_inclusive_ancestor(node) }
}

/// Step 7.2 of the drag-and-drop processing model for one of the dragged nodes: the URLs it adds to urls.
/// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
pub unsafe fn urls_of_dragged_node(node: &NodeCell) -> Vec<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    let class_id = node.class_id();
    let url_attribute = if class_id.is_a(NodeClassId::HTMLAnchorElement) {
        // If the node is an a element with an href attribute
        //     Add to urls the result of encoding-parsing-and-serializing a URL given the element's href content
        //     attribute's value, relative to the element's node document.
        "href"
    } else if class_id.is_a(NodeClassId::HTMLImageElement) {
        // If the node is an img element with a src attribute
        //     Add to urls the result of encoding-parsing-and-serializing a URL given the element's src content
        //     attribute's value, relative to the element's node document.
        "src"
    } else {
        return Vec::new();
    };
    let Some(element) = node.read(&main_thread).as_element() else {
        return Vec::new();
    };
    // NB: Whether the element has the attribute goes by its qualified name, while the value read is that of the
    //     attribute in no namespace, or the empty string if there is none.
    if attribute(element, url_attribute).is_none() {
        return Vec::new();
    }
    let value = attribute_in_no_namespace(element, url_attribute)
        .map(|value| value.to_utf16_string())
        .unwrap_or_default();
    hooks::encoding_parse_and_serialize_url(&mut main_thread, node, &value)
        .into_iter()
        .collect()
}

/// Whether `node` is a text control (a textarea, or an input element whose type attribute is in the Text state) or an
/// editing host or editable element, which a drag of text can drop into.
/// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
pub unsafe fn is_text_drop_target(node: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    if editability::is_editable_or_editing_host(&main_thread, node) {
        return true;
    }
    let class_id = node.class_id();
    class_id.is_a(NodeClassId::HTMLTextAreaElement)
        || (class_id.is_a(NodeClassId::HTMLInputElement) && type_state(node) == INPUT_TYPE_STATE_TEXT)
}

/// `node` if it is an element, or else its first ancestor that is one.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
pub unsafe fn inclusive_ancestor_element(node: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let this = unsafe { NodeRef::from_cell(node, &main_thread) };
    core::iter::successors(Some(this), |node| node.parent())
        .find(|node| node.is_element())
        .map(|element| cell_of(node, element))
}
