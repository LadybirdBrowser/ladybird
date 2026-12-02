/*
 * Copyright (c) 2025, Johannes Gustafsson <johannesgu@outlook.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! XPathResult, https://dom.spec.whatwg.org/#interface-xpathresult

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::xpath::{
    ANY_UNORDERED_NODE_TYPE, BOOLEAN_TYPE, FIRST_ORDERED_NODE_TYPE, NUMBER_TYPE, ORDERED_NODE_ITERATOR_TYPE,
    ORDERED_NODE_SNAPSHOT_TYPE, Outcome, STRING_TYPE, UNORDERED_NODE_ITERATOR_TYPE, UNORDERED_NODE_SNAPSHOT_TYPE,
    tree_versions,
};

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::{DomNode, dom_exception, wrap_node};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::{CallContext, Exception, WebIdlResult};

#[derive(Trace)]
struct State {
    #[gc(untraced)]
    result_type: u16,
    #[gc(untraced)]
    number_value: f64,
    #[gc(untraced)]
    string_value: Utf16String,
    #[gc(untraced)]
    boolean_value: bool,

    /// The nodes of a result that has nodes, in document order.
    node_set: Vec<CppCell>,
    #[gc(untraced)]
    next_node: usize,
    /// The root of the tree the nodes were selected in: changing that tree invalidates an iterator over them.
    root: Option<CppCell>,
    #[gc(untraced)]
    dom_tree_version: u64,
    #[gc(untraced)]
    character_data_version: u64,
}

impl State {
    fn is_iterator(&self) -> bool {
        self.result_type == UNORDERED_NODE_ITERATOR_TYPE || self.result_type == ORDERED_NODE_ITERATOR_TYPE
    }

    fn is_snapshot(&self) -> bool {
        self.result_type == UNORDERED_NODE_SNAPSHOT_TYPE || self.result_type == ORDERED_NODE_SNAPSHOT_TYPE
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-invalid-iterator-state
    fn invalid_iterator_state(&self) -> bool {
        // Changing the data of a text node changes the tree as much as moving a node does.
        self.is_iterator() && {
            let root = self.root.as_ref().expect("an iterator has the root of its tree");
            // SAFETY: The result keeps the root alive, and the bindings run on the main thread.
            let versions = unsafe { tree_versions(node_cell(root)) };
            versions != (self.dom_tree_version, self.character_data_version)
        }
    }

    // A result that is used again for a value that isn't a node-set must not keep the tree of the last one alive.
    fn forget_node_set(&mut self) {
        self.node_set.clear();
        self.root = None;
        self.next_node = 0;
    }
}

/// The node that a cell that is a node is.
fn node_cell(cell: &CppCell) -> &NodeCell {
    // SAFETY: The cell is a live node, which the CppCell keeps alive for as long as it is borrowed.
    unsafe { &*cell.as_ptr().cast_const().cast::<NodeCell>() }
}

// https://dom.spec.whatwg.org/#interface-xpathresult
#[derive(Trace)]
pub(crate) struct XPathResult {
    state: GcRefCell<State>,
}

impl Wrappable for XPathResult {}

fn wrong_type() -> Exception {
    Exception::TypeError(Utf16String::from_utf8("The XPathResult is not of the type this needs"))
}

impl XPathResult {
    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| Self {
            state: GcRefCell::new(State {
                result_type: 0,
                number_value: 0.0,
                string_value: Utf16String::default(),
                boolean_value: false,
                node_set: Vec::new(),
                next_node: 0,
                root: None,
                dom_tree_version: 0,
                character_data_version: 0,
            }),
        })
    }

    /// Sets the result to the outcome of an evaluation for the result type `result_type`.
    pub(crate) fn set_outcome(&self, vm: &Vm, outcome: Outcome, result_type: u16) {
        let mut state = self.state.borrow_mut(vm);
        match outcome {
            Outcome::Number(number) => {
                state.forget_node_set();
                state.result_type = NUMBER_TYPE;
                state.number_value = number;
            }
            Outcome::String(string) => {
                state.forget_node_set();
                state.result_type = STRING_TYPE;
                state.string_value = string;
            }
            Outcome::Boolean(boolean) => {
                state.forget_node_set();
                state.result_type = BOOLEAN_TYPE;
                state.boolean_value = boolean;
            }
            Outcome::Nodes { nodes, root } => {
                // A result nobody asked a type of is an unordered iterator.
                state.result_type = if (UNORDERED_NODE_ITERATOR_TYPE..=FIRST_ORDERED_NODE_TYPE).contains(&result_type) {
                    result_type
                } else {
                    UNORDERED_NODE_ITERATOR_TYPE
                };
                state.node_set.clear();
                // SAFETY: The nodes are live, see Outcome::Nodes.
                state.node_set.extend(
                    nodes
                        .iter()
                        .map(|node| unsafe { CppCell::from_raw(node.as_ptr().cast()) }),
                );
                state.next_node = 0;
                // SAFETY: The root is live, see Outcome::Nodes, and the bindings run on the main thread.
                let (dom_tree_version, character_data_version) = unsafe { tree_versions(root.as_ref()) };
                // SAFETY: The root is live.
                state.root = Some(unsafe { CppCell::from_raw(root.as_ptr().cast()) });
                state.dom_tree_version = dom_tree_version;
                state.character_data_version = character_data_version;
            }
        }
    }

    fn wrap(cx: &CallContext, cell: &CppCell) -> CppInterface {
        // SAFETY: The cell is a live node.
        let node = unsafe { DomNode::from_cell(node_cell(cell)) };
        // SAFETY: The wrapper is one of a node.
        unsafe { CppInterface::from_wrapper(wrap_node(cx, node)) }
    }

    pub(crate) fn result_type(&self, _: &mut CallContext) -> WebIdlResult<u16> {
        Ok(self.state.borrow().result_type)
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-numberValue
    pub(crate) fn number_value(&self, _: &mut CallContext) -> WebIdlResult<f64> {
        let state = self.state.borrow();
        if state.result_type != NUMBER_TYPE {
            return Err(wrong_type());
        }
        Ok(state.number_value)
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-stringValue
    pub(crate) fn string_value(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        let state = self.state.borrow();
        if state.result_type != STRING_TYPE {
            return Err(wrong_type());
        }
        Ok(state.string_value.clone())
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-booleanValue
    pub(crate) fn boolean_value(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        let state = self.state.borrow();
        if state.result_type != BOOLEAN_TYPE {
            return Err(wrong_type());
        }
        Ok(state.boolean_value)
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-singleNodeValue
    pub(crate) fn single_node_value(&self, cx: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
        let state = self.state.borrow();
        if state.result_type != ANY_UNORDERED_NODE_TYPE && state.result_type != FIRST_ORDERED_NODE_TYPE {
            return Err(wrong_type());
        }
        Ok(state.node_set.first().map(|node| Self::wrap(cx, node)))
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-invalid-iterator-state
    pub(crate) fn invalid_iterator_state(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.state.borrow().invalid_iterator_state())
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-snapshot-length
    pub(crate) fn snapshot_length(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        let state = self.state.borrow();
        if !state.is_snapshot() {
            return Err(wrong_type());
        }
        Ok(state.node_set.len() as u32)
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-iterateNext
    pub(crate) fn iterate_next(&self, cx: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
        let mut state = self.state.borrow_mut(cx.vm());
        if !state.is_iterator() {
            return Err(wrong_type());
        }
        if state.invalid_iterator_state() {
            return Err(dom_exception(
                "InvalidStateError",
                "The tree has changed since the XPath expression was evaluated",
            ));
        }
        if state.next_node >= state.node_set.len() {
            return Ok(None);
        }
        let node = state.node_set[state.next_node].clone();
        state.next_node += 1;
        drop(state);
        Ok(Some(Self::wrap(cx, &node)))
    }

    // https://www.w3.org/TR/DOM-Level-3-XPath/xpath.html#XPathResult-snapshotItem
    pub(crate) fn snapshot_item(&self, cx: &mut CallContext, index: u32) -> WebIdlResult<Option<CppInterface>> {
        let state = self.state.borrow();
        if !state.is_snapshot() {
            return Err(wrong_type());
        }
        Ok(state.node_set.get(index as usize).map(|node| Self::wrap(cx, node)))
    }
}
