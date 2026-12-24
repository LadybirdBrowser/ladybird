/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The references that name nodes to the local end, https://w3c.github.io/webdriver/#nodes

use core::cell::RefCell;
use core::ffi::c_void;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use ak::Span;
use libjs_rust::api::{Utf16View, Vm};
use libweb_rust::crypto::crypto::generate_random_uuid;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::{live_node_from_unique_id, unique_id_of};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::navigable::{CppBrowsingContext, CppNavigable};
use crate::page::fullscreen::CrossProcessId;
use crate::webdriver::action_dispatch::window_not_found;
use crate::webdriver::bidi::is_a;
use crate::webdriver::json::{ErrorCode, ErrorSlot, Json, JsonBuilder, JsonObject, WebDriverError};

/// https://w3c.github.io/webdriver/#dfn-web-element-identifier
pub(crate) const WEB_ELEMENT_IDENTIFIER: &str = "element-6066-11e4-a52e-4f735466cecf";

/// https://w3c.github.io/webdriver/#dfn-shadow-root-identifier
pub(crate) const SHADOW_ROOT_IDENTIFIER: &str = "shadow-6066-11e4-a52e-4f735466cecf";

/// https://w3c.github.io/webdriver/#dfn-browsing-context-group-node-map
///
/// NB: A node id names the navigable the node was seen in, which stands in for the navigable seen nodes map: a process
///     which later hosts that navigable did not hand out the id, but can still tell it from the ids seen in other
///     navigables. The browsing context group keying the map narrows nothing: a node reference is known only in the
///     navigable its node was seen in, and a navigable changes group only with its active document, whose nodes are then
///     stale.
struct NodeIdMap {
    /// Every process hosting part of a tab hands out node ids, so the ids of this process share a prefix unique to it.
    prefix: String,
    /// The navigable that each node with a node id was seen in, keyed by the unique id of the node.
    navigables: HashMap<i64, CrossProcessId>,
    /// The size at which the map lets go of the nodes that are gone, which makes it a weak map.
    size_to_prune_at: usize,
}

impl NodeIdMap {
    fn new() -> Self {
        Self {
            prefix: Utf16View::of_string(&generate_random_uuid()).to_utf8(),
            navigables: HashMap::new(),
            size_to_prune_at: 64,
        }
    }

    fn node_id(&self, unique_id: i64) -> Option<String> {
        let navigable = self.navigables.get(&unique_id)?;
        Some(format!(
            "{}{}_{unique_id}",
            node_id_navigable_prefix(*navigable),
            self.prefix
        ))
    }
}

thread_local! {
    static NODE_ID_MAP: RefCell<NodeIdMap> = RefCell::new(NodeIdMap::new());
}

fn node_id_navigable_prefix(navigable: CrossProcessId) -> String {
    format!("{}-{}_", navigable.namespace_id, navigable.local_id)
}

/// https://w3c.github.io/webdriver/#dfn-get-a-node
pub(super) fn get_a_node(vm: &Vm, reference: &[u8]) -> Option<DomNode> {
    // 1. Let browsing context group node map be session's browsing context group node map.
    // 2. Let browsing context group be browsing context's browsing context group.
    // 3. If browsing context group node map does not contain browsing context group, return null.
    // 4. Let node id map be browsing context group node map[browsing context group].
    // 5. Let node be the entry in node id map whose value is reference, if such an entry exists, or null otherwise.
    let reference = core::str::from_utf8(reference).ok()?;
    let unique_id = reference.rsplit('_').next()?.parse().ok()?;
    if NODE_ID_MAP.with_borrow(|map| map.node_id(unique_id))? != reference {
        return None;
    }

    // 6. Return node.
    // SAFETY: The directory names only live nodes.
    live_node_from_unique_id(on_main_thread(vm), unique_id).map(|node| DomNode::from(unsafe { node.as_ref() }))
}

/// https://w3c.github.io/webdriver/#dfn-get-or-create-a-node-reference, given what gets the navigable that a node without
/// a node id is seen in. Such a node gets no node id, and this returns None, if there is no navigable.
pub(super) fn get_or_create_a_node_reference(
    vm: &Vm,
    node: DomNode,
    navigable: impl FnOnce() -> Option<CppNavigable>,
) -> Option<String> {
    let unique_id = unique_id_of(on_main_thread(vm), node.cell());
    NODE_ID_MAP.with_borrow_mut(|map| {
        // 1. Let browsing context group node map be session's browsing context group node map.
        // 2. Let browsing context group be browsing context's browsing context group.
        // 3. If browsing context group node map does not contain browsing context group, set browsing context group node
        //    map[browsing context group] to a new weak map.
        // 4. Let node id map be browsing context group node map[browsing context group].

        // 5. If node id map does not contain node:
        if map.navigables.len() >= map.size_to_prune_at {
            map.navigables
                .retain(|unique_id, _| live_node_from_unique_id(on_main_thread(vm), *unique_id).is_some());
            map.size_to_prune_at = (map.navigables.len() * 2).max(64);
        }
        // 1. Let node id be a new globally unique string.
        // 2. Set node id map[node] to node id.
        // 3. Let navigable be browsing context's active document's node navigable.
        // 4. Let navigable seen nodes map be session's navigable seen nodes map.
        // 5. If navigable seen nodes map does not contain navigable, set navigable seen nodes map[navigable] to an
        //    empty set.
        // 6. Append node id to navigable seen nodes map[navigable].
        if let Entry::Vacant(entry) = map.navigables.entry(unique_id) {
            entry.insert(navigable()?.id());
        }

        // 6. Return node id map[node].
        map.node_id(unique_id)
    })
}

/// https://w3c.github.io/webdriver/#dfn-node-reference-is-known
fn node_reference_is_known(browsing_context: &CppBrowsingContext, reference: &[u8]) -> bool {
    // 1. Let navigable be browsing context's active document's node navigable.
    let Some(navigable) = browsing_context
        .active_document()
        .and_then(|document| document.navigable())
    else {
        return false;
    };

    // 2. Let navigable seen nodes map be session's navigable seen nodes map.
    // 3. If navigable seen nodes map contains navigable and navigable seen nodes map[navigable] contains reference,
    //    return true, otherwise return false.
    reference.starts_with(node_id_navigable_prefix(navigable.id()).as_bytes())
}

/// https://w3c.github.io/webdriver/#dfn-get-or-create-a-web-element-reference, or
/// https://w3c.github.io/webdriver/#dfn-get-or-create-a-shadow-root-reference for a shadow root.
pub(crate) fn get_or_create_a_reference(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    node: DomNode,
) -> Result<String, WebDriverError> {
    // 1. Assert: element implements Element.
    // 2. Return the result of trying to get or create a node reference given session, session's current browsing
    //    context, and element.
    // NB: Script can remove the frame that the command runs in, and the browsing context is then no longer open.
    get_or_create_a_node_reference(vm, node, || browsing_context.active_document()?.navigable())
        .ok_or_else(window_not_found)
}

/// https://w3c.github.io/webdriver/#dfn-web-element-reference-object, or
/// https://w3c.github.io/webdriver/#dfn-shadow-root-reference-object for a shadow root.
pub(super) fn reference_object(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    node: DomNode,
) -> Result<Json, WebDriverError> {
    // 1. Let identifier be the web element identifier.
    let identifier = if is_a(node, NodeClassId::ShadowRoot) {
        SHADOW_ROOT_IDENTIFIER
    } else {
        WEB_ELEMENT_IDENTIFIER
    };

    // 2. Let reference be the result of get or create a web element reference given element.
    let reference = get_or_create_a_reference(vm, browsing_context, node)?;

    // 3. Return a JSON Object initialized with a property with name identifier and value reference.
    let mut object = JsonObject::default();
    object.set(identifier, Json::string(&reference));
    Ok(Json::Object(object))
}

/// https://w3c.github.io/webdriver/#dfn-is-stale
pub(super) fn is_stale(vm: &Vm, element: DomNode) -> bool {
    // An element is stale if its node document is not the active document or if it is not connected.
    let cx = on_main_thread(vm);
    !dom_bindings::is_in_an_active_document(cx, element.cell()) || !dom_bindings::is_connected(cx, element.cell())
}

/// https://w3c.github.io/webdriver/#dfn-is-detached
pub(super) fn is_detached(vm: &Vm, shadow_root: DomNode) -> bool {
    // A shadow root is detached if its node document is not the active document or if the element node referred to as
    // its host is stale.
    // NB: A shadow root shares its node document with its host and is connected when its host is. One that was taken off
    //     its host, like that of media controls, has no host and is not connected.
    is_stale(vm, shadow_root)
}

/// https://w3c.github.io/webdriver/#dfn-get-a-known-element
pub(super) fn get_a_known_element(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    reference: &[u8],
) -> Result<DomNode, WebDriverError> {
    let error = |code, prefix, suffix| {
        let reference = String::from_utf8_lossy(reference);
        WebDriverError::new(code, format!("{prefix} '{reference}'{suffix}"))
    };

    // 1. If not node reference is known with session, session's current browsing context, and reference return error
    //    with error code no such element.
    if !node_reference_is_known(browsing_context, reference) {
        return Err(error(ErrorCode::NoSuchElement, "Element reference", " is not known"));
    }

    // 2. Let node be the result of get a node with session, session's current browsing context, and reference.
    let node = get_a_node(vm, reference);

    // 3. If node is not null and node does not implement Element return error with error code no such element.
    if node.is_some_and(|node| !is_a(node, NodeClassId::Element)) {
        let message = "Could not find element with reference";
        return Err(error(ErrorCode::NoSuchElement, message, ""));
    }

    // 4. If node is null or node is stale return error with error code stale element reference.
    // 5. Return success with data node.
    node.filter(|node| !is_stale(vm, *node))
        .ok_or_else(|| error(ErrorCode::StaleElementReference, "Element reference", " is stale"))
}

/// https://w3c.github.io/webdriver/#dfn-get-a-known-shadow-root
pub(super) fn get_a_known_shadow_root(
    vm: &Vm,
    browsing_context: &CppBrowsingContext,
    reference: &[u8],
) -> Result<DomNode, WebDriverError> {
    let error = |code, prefix, suffix| {
        let reference = String::from_utf8_lossy(reference);
        WebDriverError::new(code, format!("{prefix} '{reference}'{suffix}"))
    };

    // 1. If not node reference is known with session, session's current browsing context, and reference return error
    //    with error code no such shadow root.
    if !node_reference_is_known(browsing_context, reference) {
        let message = "Shadow root reference";
        return Err(error(ErrorCode::NoSuchShadowRoot, message, " is not known"));
    }

    // 2. Let node be the result of get a node with session, session's current browsing context, and reference.
    let node = get_a_node(vm, reference);

    // 3. If node is not null and node does not implement ShadowRoot return error with error code no such shadow root.
    if node.is_some_and(|node| !is_a(node, NodeClassId::ShadowRoot)) {
        let message = "Could not find shadow root with reference";
        return Err(error(ErrorCode::NoSuchShadowRoot, message, ""));
    }

    // 4. If node is null or node is detached return error with error code detached shadow root.
    // 5. Return success with data node.
    node.filter(|node| !is_detached(vm, *node))
        .ok_or_else(|| error(ErrorCode::DetachedShadowRoot, "Element reference", " is stale"))
}

/// The element or the shadow root that the reference names, or null and the error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_get_known_node(
    error: &ErrorSlot,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    reference: Span<'_, u8>,
    is_shadow_root: bool,
) -> *mut c_void {
    let get_a_known_node = if is_shadow_root {
        get_a_known_shadow_root
    } else {
        get_a_known_element
    };
    let browsing_context = CppBrowsingContext::from_lent(browsing_context);
    match get_a_known_node(Vm::of_this_thread(), &browsing_context, reference.as_slice()) {
        Ok(node) => node.as_ptr(),
        Err(failure) => {
            failure.set_in(error);
            core::ptr::null_mut()
        }
    }
}

/// Appends the reference object of the node, an element or a shadow root, to the builder, or puts the error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_append_reference_object(
    error: &ErrorSlot,
    builder: &JsonBuilder,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    node: &NodeCell,
) -> bool {
    let browsing_context = CppBrowsingContext::from_lent(browsing_context);
    match reference_object(Vm::of_this_thread(), &browsing_context, node.into()) {
        Ok(reference) => reference.append_to(builder),
        Err(failure) => {
            failure.set_in(error);
            return false;
        }
    }
    true
}
