/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A fake DOM host that implements TreeHost so the tree builder can run in Rust tests.

use super::APPEND_CHILD_OFFSET;
use super::AdjustedInsertionLocation;
use super::DeclarativeShadowRootInit;
use super::ElementForToken;
use super::HostParser;
use super::RustFfiHtmlNamespace;
use super::RustFfiHtmlQuirksMode;
use super::SanitizerAction;
use super::TreeHost;
use super::TreeNode;
use super::TreeText;
use crate::token::HtmlName;
use ak::Utf16View;
use std::cell::RefCell;
use std::ptr::NonNull;

pub(super) const DOCUMENT: usize = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FakeNodeKind {
    Document,
    DocumentType,
    DocumentFragment,
    ShadowRoot,
    Element(RustFfiHtmlNamespace),
    Text(String),
    Comment,
    ProcessingInstruction,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FakeInsertionCall {
    InsertNode,
    InsertText,
    ReinsertLastNode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FakeInsertion {
    pub(super) call: FakeInsertionCall,
    pub(super) parent: usize,
    pub(super) explicit_offset: Option<usize>,
}

struct FakeNode {
    kind: FakeNodeKind,
    parent: usize,
    children: Vec<usize>,
    fragment_host: usize,
    template_content: usize,
    shadow_root: usize,
}

struct FakeDom {
    nodes: Vec<FakeNode>,
    insertions: Vec<FakeInsertion>,
}

impl FakeDom {
    fn new() -> Self {
        let mut dom = Self {
            nodes: Vec::new(),
            insertions: Vec::new(),
        };
        let document = dom.create_node(FakeNodeKind::Document);
        assert_eq!(document, DOCUMENT);
        dom
    }

    fn create_node(&mut self, kind: FakeNodeKind) -> usize {
        self.nodes.push(FakeNode {
            kind,
            parent: 0,
            children: Vec::new(),
            fragment_host: 0,
            template_content: 0,
            shadow_root: 0,
        });
        self.nodes.len()
    }

    fn node(&self, handle: usize) -> &FakeNode {
        &self.nodes[handle - 1]
    }

    fn node_mut(&mut self, handle: usize) -> &mut FakeNode {
        &mut self.nodes[handle - 1]
    }

    fn index_in_parent(&self, node: usize) -> usize {
        let parent = self.node(node).parent;
        self.node(parent)
            .children
            .iter()
            .position(|&child| child == node)
            .unwrap()
    }

    fn has_element_child(&self, node: usize) -> bool {
        self.node(node)
            .children
            .iter()
            .any(|&child| matches!(self.node(child).kind, FakeNodeKind::Element(_)))
    }

    fn is_host_including_inclusive_ancestor(&self, ancestor: usize, node: usize) -> bool {
        let mut current = node;
        while current != 0 {
            if current == ancestor {
                return true;
            }
            let current_node = self.node(current);
            current = if current_node.parent != 0 {
                current_node.parent
            } else {
                current_node.fragment_host
            };
        }
        false
    }

    fn record_insertion(&mut self, call: FakeInsertionCall, parent: usize, offset: usize) {
        let explicit_offset = (offset != APPEND_CHILD_OFFSET).then_some(offset);
        if let Some(offset) = explicit_offset {
            assert!(offset <= self.node(parent).children.len());
        }
        self.insertions.push(FakeInsertion {
            call,
            parent,
            explicit_offset,
        });
    }

    fn child_at_offset(&self, parent: usize, offset: usize) -> Option<usize> {
        if offset == APPEND_CHILD_OFFSET {
            return None;
        }
        self.node(parent).children.get(offset).copied()
    }

    fn child_before_offset(&self, parent: usize, offset: usize) -> Option<usize> {
        let children = &self.node(parent).children;
        match offset {
            APPEND_CHILD_OFFSET => children.last().copied(),
            0 => None,
            _ => Some(children[offset - 1]),
        }
    }

    fn remove(&mut self, node: usize) {
        let parent = self.node(node).parent;
        if parent == 0 {
            return;
        }
        let index = self.index_in_parent(node);
        self.node_mut(parent).children.remove(index);
        self.node_mut(node).parent = 0;
    }

    fn insert_before(&mut self, parent: usize, node: usize, reference_child: Option<usize>) {
        self.remove(node);
        let index = match reference_child {
            Some(reference_child) => self.index_in_parent(reference_child),
            None => self.node(parent).children.len(),
        };
        self.node_mut(parent).children.insert(index, node);
        self.node_mut(node).parent = parent;
    }
}

thread_local! {
    static FAKE_DOM: RefCell<FakeDom> = RefCell::new(FakeDom::new());
}

fn with_fake_dom<R>(callback: impl FnOnce(&mut FakeDom) -> R) -> R {
    FAKE_DOM.with_borrow_mut(callback)
}

pub(super) fn fake_parser_host() -> HostParser<'static> {
    // SAFETY: The functions of TEST_HOST don't use the parser.
    unsafe { HostParser::new(NonNull::dangling()) }
}

pub(super) fn reset() {
    with_fake_dom(|dom| *dom = FakeDom::new());
}

pub(super) fn insertions() -> Vec<FakeInsertion> {
    with_fake_dom(|dom| dom.insertions.clone())
}

pub(super) fn children(node: usize) -> Vec<usize> {
    with_fake_dom(|dom| dom.node(node).children.clone())
}

pub(super) fn kind(node: usize) -> FakeNodeKind {
    with_fake_dom(|dom| dom.node(node).kind.clone())
}

fn insert_text(parent: usize, offset: usize, data: &str) {
    with_fake_dom(|dom| {
        dom.record_insertion(FakeInsertionCall::InsertText, parent, offset);
        if dom.node(parent).kind == FakeNodeKind::Document {
            return;
        }
        if let Some(previous_child) = dom.child_before_offset(parent, offset)
            && let FakeNodeKind::Text(previous_text) = &mut dom.node_mut(previous_child).kind
        {
            previous_text.push_str(data);
            return;
        }
        let reference_child = dom.child_at_offset(parent, offset);
        let text = dom.create_node(FakeNodeKind::Text(data.to_string()));
        dom.insert_before(parent, text, reference_child);
    })
}

pub(super) struct TestHost;

pub(super) static TEST_HOST: TreeHost = TreeHost {
    document_node: TestHost::document_node,
    document_html_element: TestHost::document_html_element,
    set_document_quirks_mode: TestHost::set_document_quirks_mode,
    document_is_iframe_srcdoc_document: TestHost::document_is_iframe_srcdoc_document,
    log_parse_error: TestHost::log_parse_error,
    parse_errors_enabled: TestHost::parse_errors_enabled,
    create_document_type: TestHost::create_document_type,
    create_comment: TestHost::create_comment,
    create_processing_instruction: TestHost::create_processing_instruction,
    insert_text: TestHost::insert_text,
    add_missing_attribute: TestHost::add_missing_attribute,
    remove_node: TestHost::remove_node,
    handle_element_popped: TestHost::handle_element_popped,
    set_script_source_line: TestHost::set_script_source_line,
    mark_script_already_started: TestHost::mark_script_already_started,
    parent_node: TestHost::parent_node,
    element_cannot_be_inserted: TestHost::element_cannot_be_inserted,
    node_index: TestHost::node_index,
    create_element: TestHost::create_element,
    append_child: TestHost::append_child,
    insert_node: TestHost::insert_node,
    reinsert_last_node: TestHost::reinsert_last_node,
    move_all_children: TestHost::move_all_children,
    template_content: TestHost::template_content,
    attach_declarative_shadow_root: TestHost::attach_declarative_shadow_root,
    set_template_content: TestHost::set_template_content,
    is_shadow_host: TestHost::is_shadow_host,
    sanitizer_action: TestHost::sanitizer_action,
    sanitizer_allows_processing_instruction_target: |_, _| true,
    child_at_index: TestHost::child_at_index,
    declarative_shadow_root_attributes: TestHost::declarative_shadow_root_attributes,
    set_script_text_from_parser: TestHost::set_script_text_from_parser,
};

/// The handle of the node `id`.
fn handle(id: usize) -> TreeNode {
    let address = NonNull::new(std::ptr::without_provenance_mut(id)).expect("a node");
    // SAFETY: The functions of TEST_HOST take a node to be its ID.
    unsafe { TreeNode::from_address(address) }
}

fn handle_if_any(id: usize) -> Option<TreeNode> {
    (id != 0).then(|| handle(id))
}

/// The ID of the node that the tree builder gives.
fn id(node: TreeNode) -> usize {
    node.address().addr().get()
}

impl TestHost {
    fn document_node(_: &HostParser<'_>) -> TreeNode {
        handle(DOCUMENT)
    }

    fn document_html_element(_: &HostParser<'_>) -> Option<TreeNode> {
        with_fake_dom(|dom| {
            let document_element = dom
                .node(DOCUMENT)
                .children
                .iter()
                .copied()
                .find(|&child| matches!(dom.node(child).kind, FakeNodeKind::Element(_)))?;
            (dom.node(document_element).kind == FakeNodeKind::Element(RustFfiHtmlNamespace::Html))
                .then(|| handle(document_element))
        })
    }

    fn set_document_quirks_mode(_: &mut HostParser<'_>, _mode: RustFfiHtmlQuirksMode) {}

    fn document_is_iframe_srcdoc_document(_: &HostParser<'_>) -> bool {
        false
    }

    fn log_parse_error(_message: &str) {}

    fn parse_errors_enabled() -> bool {
        false
    }

    fn create_document_type(
        _: &mut HostParser<'_>,
        _name: Utf16View<'_>,
        _public_id: Utf16View<'_>,
        _system_id: Utf16View<'_>,
    ) -> TreeNode {
        handle(with_fake_dom(|dom| dom.create_node(FakeNodeKind::DocumentType)))
    }

    fn create_comment(_: &mut HostParser<'_>, _data: Utf16View<'_>) -> TreeNode {
        handle(with_fake_dom(|dom| dom.create_node(FakeNodeKind::Comment)))
    }

    fn create_processing_instruction(_: &mut HostParser<'_>, _target: Utf16View<'_>, _data: Utf16View<'_>) -> TreeNode {
        handle(with_fake_dom(|dom| {
            dom.create_node(FakeNodeKind::ProcessingInstruction)
        }))
    }

    fn insert_text(_: &mut HostParser<'_>, location: AdjustedInsertionLocation, text: TreeText<'_>) {
        let string = String::from_utf16(&text.text().to_utf16()).unwrap();
        assert!(!text.is_ascii() || string.is_ascii());
        insert_text(id(location.parent), location.offset, &string);
    }

    fn add_missing_attribute(
        _: &mut HostParser<'_>,
        _element: TreeNode,
        _local_name: &HtmlName,
        _value: Utf16View<'_>,
    ) {
    }

    fn remove_node(_: &mut HostParser<'_>, node: TreeNode) {
        with_fake_dom(|dom| dom.remove(id(node)))
    }

    fn handle_element_popped(_: &mut HostParser<'_>, _element: TreeNode) {}

    fn set_script_source_line(_: &mut HostParser<'_>, _element: TreeNode, _source_line_number: usize) {}

    fn mark_script_already_started(_: &mut HostParser<'_>, _element: TreeNode) {}

    fn parent_node(_: &HostParser<'_>, node: TreeNode) -> Option<TreeNode> {
        handle_if_any(with_fake_dom(|dom| dom.node(id(node)).parent))
    }

    fn element_cannot_be_inserted(_: &HostParser<'_>, target_parent: TreeNode, element: TreeNode) -> bool {
        let (target_parent, element) = (id(target_parent), id(element));
        with_fake_dom(|dom| {
            dom.node(element).parent != 0
                || dom.is_host_including_inclusive_ancestor(element, target_parent)
                || (dom.node(target_parent).kind == FakeNodeKind::Document && dom.has_element_child(target_parent))
        })
    }

    fn node_index(_: &HostParser<'_>, node: TreeNode) -> usize {
        with_fake_dom(|dom| dom.index_in_parent(id(node)))
    }

    fn create_element(_: &mut HostParser<'_>, element: ElementForToken<'_>) -> TreeNode {
        handle(with_fake_dom(|dom| {
            dom.create_node(FakeNodeKind::Element(element.namespace_))
        }))
    }

    fn append_child(_: &mut HostParser<'_>, parent: TreeNode, child: TreeNode) {
        with_fake_dom(|dom| dom.insert_before(id(parent), id(child), None))
    }

    fn insert_node(
        _: &mut HostParser<'_>,
        location: AdjustedInsertionLocation,
        child: TreeNode,
        _queue_custom_element_reactions: bool,
    ) {
        let (parent, offset) = (id(location.parent), location.offset);
        with_fake_dom(|dom| {
            dom.record_insertion(FakeInsertionCall::InsertNode, parent, offset);
            let reference_child = dom.child_at_offset(parent, offset);
            dom.insert_before(parent, id(child), reference_child);
        })
    }

    fn reinsert_last_node(_: &mut HostParser<'_>, location: AdjustedInsertionLocation, last_node: TreeNode) {
        let (parent, offset, last_node) = (id(location.parent), location.offset, id(last_node));
        with_fake_dom(|dom| {
            dom.record_insertion(FakeInsertionCall::ReinsertLastNode, parent, offset);
            let reference_child = dom.child_at_offset(parent, offset);
            dom.remove(last_node);
            let can_be_inserted = !dom.is_host_including_inclusive_ancestor(last_node, parent)
                && (dom.node(parent).kind != FakeNodeKind::Document || !dom.has_element_child(parent))
                && reference_child.is_none_or(|reference_child| dom.node(reference_child).parent == parent);
            if can_be_inserted {
                dom.insert_before(parent, last_node, reference_child);
            }
        })
    }

    fn move_all_children(_: &mut HostParser<'_>, from: TreeNode, to: TreeNode) {
        with_fake_dom(|dom| {
            for child in dom.node(id(from)).children.clone() {
                dom.insert_before(id(to), child, None);
            }
        })
    }

    fn template_content(_: &mut HostParser<'_>, element: TreeNode) -> TreeNode {
        let element = id(element);
        handle(with_fake_dom(|dom| {
            if dom.node(element).template_content == 0 {
                let content = dom.create_node(FakeNodeKind::DocumentFragment);
                dom.node_mut(content).fragment_host = element;
                dom.node_mut(element).template_content = content;
            }
            dom.node(element).template_content
        }))
    }

    fn attach_declarative_shadow_root(_: &mut HostParser<'_>, init: DeclarativeShadowRootInit) -> Option<TreeNode> {
        let host = id(init.host);
        with_fake_dom(|dom| {
            if dom.node(host).shadow_root != 0 {
                return None;
            }
            let shadow_root = dom.create_node(FakeNodeKind::ShadowRoot);
            dom.node_mut(shadow_root).fragment_host = host;
            dom.node_mut(host).shadow_root = shadow_root;
            Some(handle(shadow_root))
        })
    }

    fn set_template_content(_: &mut HostParser<'_>, element: TreeNode, content: TreeNode) {
        with_fake_dom(|dom| dom.node_mut(id(element)).template_content = id(content))
    }

    fn is_shadow_host(_: &HostParser<'_>, node: TreeNode) -> bool {
        with_fake_dom(|dom| dom.node(id(node)).shadow_root != 0)
    }

    fn sanitizer_action(_: &HostParser<'_>, _element: TreeNode) -> SanitizerAction {
        SanitizerAction::Keep
    }

    fn child_at_index(_: &HostParser<'_>, parent: TreeNode, index: usize) -> Option<TreeNode> {
        with_fake_dom(|dom| dom.node(id(parent)).children.get(index).copied().map(handle))
    }

    fn declarative_shadow_root_attributes(_: &HostParser<'_>, _element: TreeNode) -> u32 {
        0
    }

    fn set_script_text_from_parser(_: &mut HostParser<'_>, _element: TreeNode) {}
}
