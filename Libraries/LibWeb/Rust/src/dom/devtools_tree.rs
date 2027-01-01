/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOM tree as JSON, for the inspector of DevTools.

use super::attributes::synchronize_style_attribute;
use super::cssom_view::{forced_read, layout_node};
use super::devtools_changes;
use super::document::{UpdateLayoutReason, descendant_navigables, layout_is_up_to_date, update_layout};
use super::element::as_element;
use super::entry_node::EntryNode;
use super::node_core::NodeType;
use super::node_directory::unique_id;
use super::node_interface::node_name;
use super::node_ref::NodeRef;
use super::pseudo_element::synthetic_pseudo_elements;
use super::tree::shadow_including_inclusive_descendants;
use crate::css::css_enums::visibility;
use crate::css::selector::pseudo_element_from_ffi;
use crate::css::serialize::display_to_string;
use crate::html::accessibility_tree::{is_ascii_whitespace, is_text};
use crate::html::navigable::{LocalNavigableRef, rooted_navigable};
use crate::html::navigable_container::{active_document_of_content_navigable, node_navigable};
use crate::layout::node_data::{GENERATED_FOR_BACKDROP, GENERATED_FOR_BEFORE, GENERATED_FOR_MARKER, NodeSlotId};
use crate::painting::ffi::{
    layout_row_paintable_wheel_scrollable_axes, render_state_has_paintable_row, render_state_row_has_stacking_context,
};
use crate::render_state::DocumentHost;
use crate::stage::{MainThread, MayRunScript};
use ak::{Utf16StringUnits, Utf16View};
use serde_json::Value;

/// A JSON object or array being written.
pub(super) struct Json(pub(super) String);

impl Json {
    /// Goes on to the next member of the object, element of the array, or value of the member being written.
    pub(super) fn next(&mut self) {
        if !self.0.ends_with(['{', '[', ':']) {
            self.0.push(',');
        }
    }

    pub(super) fn key(&mut self, name: impl Into<Value>) {
        self.next();
        self.0.push_str(&name.into().to_string());
        self.0.push(':');
    }

    pub(super) fn member(&mut self, name: impl Into<Value>, value: impl Into<Value>) {
        self.key(name);
        self.0.push_str(&value.into().to_string());
    }

    pub(super) fn string_member(&mut self, name: impl Into<Value>, value: Utf16StringUnits<'_>) {
        self.key(name);
        self.push_string(value);
    }

    /// Writes `units` as a string. A lone surrogate, which UTF-8 can't hold, is written as its escape.
    fn push_string(&mut self, units: Utf16StringUnits<'_>) {
        self.0.push('"');
        for character in char::decode_utf16(Utf16View::from(units).code_units()) {
            match character {
                Ok(character @ ('"' | '\\')) => self.0.extend(['\\', character]),
                Ok(character) if character >= ' ' => self.0.push(character),
                Ok(control) => self.push_escape(control as u16),
                Err(error) => self.push_escape(error.unpaired_surrogate()),
            }
        }
        self.0.push('"');
    }

    fn push_escape(&mut self, unit: u16) {
        self.0.push_str(&format!("\\u{unit:04x}"));
    }
}

/// The box of `node`, if it has one that is up to date.
pub(crate) fn box_of<'a>(
    main_thread: &MainThread<'_>,
    document: &'a NodeRef,
    node: NodeRef,
) -> Option<(&'a DocumentHost, NodeSlotId)> {
    // A document whose layout is stale, as that of a display: none iframe is (no rendering update lays it out), is
    // serialized without what its boxes say: They aren't the boxes its nodes would get.
    if !layout_is_up_to_date(*document) {
        return None;
    }
    let host = document.document_core().style_engine_host()?;
    let row = if node.is_document() {
        host.row_identities(forced_read()).bound_viewport_row()
    } else {
        layout_node(main_thread, host, node)
    };
    Some((host, row?))
}

/// Whether `node` is a text node of ASCII whitespace that renders nothing of interest: none at all, or only inside an
/// anonymous box.
fn is_uninteresting_whitespace(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    if !is_text(node) || !is_ascii_whitespace(node.read(main_thread).data().units()) {
        return false;
    }
    // In a document whose layout is stale, no box says if whitespace renders, so it's left out, as the whitespace of a
    // text node without a box is.
    box_of(main_thread, &node.document(), node)
        .is_none_or(|(host, row)| host.row_identities(forced_read()).parent_is_anonymous(row))
}

fn write_box(json: &mut Json, host: &DocumentHost, row: NodeSlotId) {
    let styles = host.row_styles_of(row, forced_read());
    let Some(style) = styles.style(row) else {
        return;
    };
    // SAFETY: The box keeps its style alive while the host reads it.
    let style = unsafe { style.view() };
    json.string_member("display", display_to_string(style.display()).as_units());
    let scrollable_axes = layout_row_paintable_wheel_scrollable_axes(host, row);
    if scrollable_axes.horizontal || scrollable_axes.vertical {
        json.member("scrollable", true);
    }
    if style.visibility() != visibility::VISIBLE || style.effects().opacity == 0.0 {
        json.member("invisible", true);
    }
    if render_state_row_has_stacking_context(host, row) {
        json.member("stackingContext", true);
    }
}

/// How much of a node is written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeForm {
    /// The node and everything below it.
    Subtree,
    /// The node alone, with what tells where it is in the tree and how many children it has.
    Shallow,
}

/// A child of a node in the tree that DevTools shows.
#[derive(Clone, Copy)]
pub(super) enum InspectedChild {
    Node(NodeRef),
    /// The pseudo-element of the parent that the number stands for.
    PseudoElement(u8),
}

/// The pseudo-elements of `node` that have a box, which are the ones that DevTools shows.
fn pseudo_elements_with_a_box(node: NodeRef) -> Vec<u8> {
    let document = node.document();
    // Pseudo-elements are known only by their boxes, which a document whose layout is stale doesn't have.
    if !node.is_element() || !layout_is_up_to_date(document) {
        return Vec::new();
    }
    // FIXME: Find a way to make pseudo-elements without a box still inspectable? (eg, `::before { display: none }`)
    synthetic_pseudo_elements(node)
        .filter(|&pseudo_element| {
            let Some((host, style_node)) = document.document_core().style_engine_host().zip(node.style_node_id())
            else {
                return false;
            };
            let identities = host.row_identities(forced_read());
            identities
                .bound_pseudo_element_row(style_node, pseudo_element + 1)
                .is_some()
        })
        .collect()
}

/// Whether the tree that is written node by node has `child`. What it leaves out is of no interest to anyone who reads
/// the tree: a doctype, a processing instruction, and the whitespace between tags.
fn is_listed(main_thread: &MainThread<'_>, child: NodeRef) -> bool {
    match child.node_type() {
        NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE | NodeType::COMMENT_NODE => {
            !is_ascii_whitespace(child.read(main_thread).data().units())
        }
        NodeType::ELEMENT_NODE | NodeType::DOCUMENT_FRAGMENT_NODE | NodeType::DOCUMENT_NODE => true,
        _ => false,
    }
}

/// Calls `visit` with each child of `node` in the tree that DevTools shows, in the order it shows them.
pub(super) fn for_each_inspected_child(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    form: NodeForm,
    visit: &mut dyn FnMut(&mut MainThread<'_>, InspectedChild),
) {
    // DevTools shows the document of a nested navigable in this process whatever its origin, as the only child of its
    // container: The container's own child nodes are fallback content that isn't rendered.
    if let Some(content_document) = active_document_of_content_navigable(node) {
        visit(main_thread, InspectedChild::Node(content_document));
        return;
    }

    let pseudo_elements = pseudo_elements_with_a_box(node);
    let before_children = [GENERATED_FOR_BACKDROP, GENERATED_FOR_MARKER, GENERATED_FOR_BEFORE].map(|kind| kind - 1);
    for pseudo_element in before_children {
        if pseudo_elements.contains(&pseudo_element) {
            visit(main_thread, InspectedChild::PseudoElement(pseudo_element));
        }
    }

    for child in node.shadow_root().into_iter().chain(node.children()) {
        let is_shown = match form {
            NodeForm::Subtree => !is_uninteresting_whitespace(main_thread, child),
            NodeForm::Shallow => is_listed(main_thread, child),
        };
        if is_shown {
            visit(main_thread, InspectedChild::Node(child));
        }
    }

    // NB: ::after has the lowest number of the others, so it comes first.
    for pseudo_element in pseudo_elements {
        if !before_children.contains(&pseudo_element) {
            visit(main_thread, InspectedChild::PseudoElement(pseudo_element));
        }
    }
}

/// The parent of `node` in the tree that DevTools shows.
pub(super) fn inspected_parent(node: NodeRef) -> Option<NodeRef> {
    if node.is_document() {
        return node_navigable(node)?.container();
    }
    node.parent_or_shadow_host()
}

pub(super) fn write_child(
    main_thread: &mut MainThread<'_>,
    json: &mut Json,
    parent: NodeRef,
    child: InspectedChild,
    form: NodeForm,
) {
    json.next();
    match child {
        InspectedChild::Node(child) => write_node(main_thread, json, child, form),
        InspectedChild::PseudoElement(pseudo_element) => {
            json.0.push('{');
            json.member("name", format!("::{}", pseudo_element_from_ffi(pseudo_element).name()));
            json.member("type", "pseudo-element");
            json.member("parent-id", unique_id(main_thread, parent));
            json.member("pseudo-element", pseudo_element);
            json.0.push('}');
        }
    }
}

pub(super) fn write_node(main_thread: &mut MainThread<'_>, json: &mut Json, node: NodeRef, form: NodeForm) {
    let document = node.document();
    json.0.push('{');
    json.string_member("name", node_name(main_thread, node).as_units());
    json.member("id", unique_id(main_thread, node));
    let node_box = box_of(main_thread, &document, node);
    match node.node_type() {
        NodeType::DOCUMENT_NODE => json.member("type", "document"),
        NodeType::ELEMENT_NODE => {
            json.member("type", "element");
            synchronize_style_attribute(main_thread, node);
            let element = as_element(main_thread, node);
            if let Some(namespace) = element.namespace() {
                json.string_member("namespace", namespace.units());
            }
            let attributes = element.core().attributes();
            if !attributes.is_empty() {
                json.key("attributes");
                json.0.push('{');
                for attribute in attributes {
                    json.next();
                    json.push_string(attribute.name().as_string().units());
                    json.0.push(':');
                    json.push_string(attribute.value().units());
                }
                json.0.push('}');
            }

            if let Some((host, row)) = node_box
                && render_state_has_paintable_row(host, row)
            {
                write_box(json, host, row);
            }
        }
        NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE => {
            json.member("type", "text");
            json.string_member("text", node.read(main_thread).data().units());
        }
        NodeType::COMMENT_NODE => {
            json.member("type", "comment");
            json.string_member("data", node.read(main_thread).data().units());
        }
        NodeType::DOCUMENT_FRAGMENT_NODE if node.is_shadow_root() => {
            json.member("type", "shadow-root");
            json.member("mode", if node.is_closed_shadow_root() { "closed" } else { "open" });
        }
        _ => {}
    }

    json.member("visible", node_box.is_some());
    match form {
        NodeForm::Subtree => {
            let mut has_children = false;
            for_each_inspected_child(main_thread, node, form, &mut |main_thread, child| {
                if !has_children {
                    has_children = true;
                    json.key("children");
                    json.0.push('[');
                }
                write_child(main_thread, json, node, child, form);
            });
            if has_children {
                json.0.push(']');
            }
        }
        NodeForm::Shallow => {
            if let Some(parent) = inspected_parent(node) {
                json.member("parent-id", unique_id(main_thread, parent));
            }
            if node.shadow_root().is_some() {
                json.member("shadow-host", true);
            }
            let mut child_count = 0_usize;
            for_each_inspected_child(main_thread, node, form, &mut |_, _| child_count += 1);
            json.member("child-count", child_count);
        }
    }
    json.0.push('}');
}

fn serialize(main_thread: &mut MainThread<'_>, node: NodeRef) -> usize {
    let mut json = Json(String::new());
    write_node(main_thread, &mut json, node, NodeForm::Subtree);
    ak::Utf16String::from_utf8(&json.0).into_raw()
}

/// `node` and everything below it as JSON, as the raw word of a reference to a string that passes to the caller.
#[unsafe(no_mangle)]
pub extern "C" fn rust_devtools_serialize_dom_tree(node: EntryNode<'_>) -> usize {
    let (mut main_thread, node) = node.enter();
    serialize(&mut main_thread, node)
}

/// Brings the layout of `document` up to date, and that of each nested navigable in this process, every parent before its
/// children. DevTools hears of the changes before what it asked, so the two never disagree.
pub(super) fn update_layout_to_inspect(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    update_layout(main_thread, document, UpdateLayoutReason::InspectDOMTree);
    devtools_changes::flush(main_thread, document);
    for navigable in descendant_navigables(document) {
        let nested_document = rooted_navigable(&navigable)
            .as_local()
            .and_then(LocalNavigableRef::active_document);
        if let Some(nested_document) = nested_document {
            update_layout(main_thread, nested_document, UpdateLayoutReason::InspectDOMTree);
            devtools_changes::flush(main_thread, nested_document);
        }
    }
}

/// As [`rust_devtools_serialize_dom_tree`], with the layout it reads brought up to date.
#[unsafe(no_mangle)]
pub extern "C" fn rust_devtools_inspect_dom_tree(document: EntryNode<'_>) -> usize {
    let (mut main_thread, document) = document.enter_to_run_script();
    update_layout_to_inspect(&mut main_thread, document);
    serialize(&mut main_thread, document)
}

/// Whether the rendering update lays `document` out: It lays out every document but one whose navigable container, or
/// one of whose containers' further up, isn't rendered (a display: none iframe, e.g.).
pub(super) fn rendering_lays_out(document: NodeRef) -> bool {
    node_navigable(document).is_some_and(|navigable| {
        navigable
            .container()
            .is_none_or(|container| container.core().has_layout_box() && rendering_lays_out(container.document()))
    })
}

/// Whether the layout is up to date that serializing `target` reads of each document it reaches: the target's own, and
/// the document of every navigable container in the target's shadow-including subtree, nested ones included. A document
/// no rendering update lays out is never waited for, which would hold back every mutation behind it; the serializer
/// leaves out its layout instead.
fn layout_read_by_serialization_is_up_to_date(target: NodeRef) -> bool {
    let document = target.document();
    (!rendering_lays_out(document) || layout_is_up_to_date(document))
        && shadow_including_inclusive_descendants(target)
            .filter_map(active_document_of_content_navigable)
            .all(layout_read_by_serialization_is_up_to_date)
}

/// See [`layout_read_by_serialization_is_up_to_date`].
#[unsafe(no_mangle)]
pub extern "C" fn rust_devtools_dom_tree_layout_is_up_to_date(target: EntryNode<'_>) -> bool {
    let (_, target) = target.enter();
    layout_read_by_serialization_is_up_to_date(target)
}
