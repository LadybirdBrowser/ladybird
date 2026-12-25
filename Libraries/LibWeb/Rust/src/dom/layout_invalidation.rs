/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Marking the layout and the painting of nodes as out of date, see DOM/Node.cpp.

use crate::dom::element::Element;
use crate::dom::hooks::{self, InertnessStep};
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::stage::MainThread;

/// The reasons of C++'s SetNeedsLayoutReason that Rust uses.
#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(clippy::enum_variant_names, reason = "the names follow those in C++")]
pub enum LayoutUpdateReason {
    CanvasWidthOrHeightChange,
    DefaultPreferredSizeAttributeChange,
    HTMLVideoElementNaturalDimensionsChange,
    ImplicitAnchorChange,
    MathMLAttributeChange,
    SVGResourceElementAttributeChange,
    SVGNaturalSizeChange,
    SVGViewBoxChange,
}

/// The reasons of C++'s SetNeedsLayoutTreeUpdateReason that Rust uses.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum LayoutTreeUpdateReason {
    CharacterDataReplaceData,
    NodeInsertBefore,
    NodeInsertBeforeWithDisplayContents,
    NodeRemove,
    StyleChange,
    TableCellSpanAttribute,
    WhitespaceTextBoxChange,
}

/// Whether the backdrop of the box paints again too.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum RepaintBackdrop {
    No,
    Yes,
}

unsafe extern "C" {
    fn web_dom_set_needs_layout_update(node: RawNodeRef, reason: LayoutUpdateReason);
    fn web_dom_set_needs_layout_tree_update(node: RawNodeRef, reason: LayoutTreeUpdateReason);
    fn web_dom_mark_box_of_changed_text(text: RawNodeRef);
    fn web_dom_mark_box_editing_facts(
        node: RawNodeRef,
        is_editing_host: bool,
        produces_line_box_fragment_when_empty: bool,
    );
    fn web_dom_set_needs_repaint(node: RawNodeRef);
    fn web_dom_document_body_element_may_have_changed(document: RawNodeRef, has_body: bool);
    fn web_dom_set_needs_repaint_and_hit_test(node: RawNodeRef);
    fn web_dom_set_subtree_needs_repaint(node: RawNodeRef, backdrop: RepaintBackdrop);
    fn web_dom_document_set_needs_to_record_display_list_and_hit_test(document: RawNodeRef);
}

/// Whether `node` has a layout box, or may turn out to have one once the frame in flight lands.
pub(super) fn may_have_layout_box(node: NodeRef) -> bool {
    if node.core().has_layout_box() {
        return true;
    }
    if !matches!(
        node.node_type(),
        NodeType::ELEMENT_NODE | NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE
    ) {
        return false;
    }
    node.document_core()
        .style_engine_host()
        .is_some_and(|host| host.host_tables().has_layout_arena() && host.layout_waits_for_no_frame().is_none())
}

pub(super) fn contributes_to_layout_tree(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    may_have_layout_box(node) || has_display_contents(main_thread, node)
}

/// Whether `node` is an element whose installed style has `display: contents`.
pub(super) fn has_display_contents(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.read(main_thread)
        .as_element()
        .and_then(Element::installed_style)
        .is_some_and(|style| style.computed_values().display().is_contents())
}

pub(crate) fn set_needs_layout_update(_: &mut MainThread<'_>, node: NodeRef, reason: LayoutUpdateReason) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_layout_update(node, reason) };
}

pub(crate) fn set_needs_layout_tree_update(_: &mut MainThread<'_>, node: NodeRef, reason: LayoutTreeUpdateReason) {
    // OPTIMIZATION: Only a node with an identity in the style engine can be marked.
    if node.style_node_id().is_none() {
        return;
    }
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_layout_tree_update(node, reason) };
}

/// Marks the box of `text`, a Text node, for its new data.
pub(crate) fn mark_box_of_changed_text(_: &mut MainThread<'_>, text: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_dom_mark_box_of_changed_text(text) };
}

/// Has the box of `node`, where it has one, take the facts that editing decides without a rebuild.
pub(super) fn mark_box_editing_facts(
    _: &mut MainThread<'_>,
    node: NodeRef,
    is_editing_host: bool,
    produces_line_box_fragment_when_empty: bool,
) {
    // SAFETY: The node is live.
    unsafe { web_dom_mark_box_editing_facts(node, is_editing_host, produces_line_box_fragment_when_empty) };
}

/// Publishes the facts about `node` that a box built for it paints.
pub(crate) fn publish_dom_paint_facts(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // NB: A node without an identity has nowhere to publish them, and publishes them as it arrives.
    if node.style_node_id().is_none() && node.node_type() != NodeType::DOCUMENT_NODE {
        return;
    }
    hooks::inertness_step(main_thread, node, InertnessStep::PublishDomPaintFacts);
}

pub(crate) fn set_needs_repaint(_: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_repaint(node) };
}

/// Has the container of `document` paint again if the document has a body element now that it did not have before, and that
/// ends its being render-blocked.
pub(crate) fn document_body_element_may_have_changed(_: &mut MainThread<'_>, document: NodeRef, has_body: bool) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_body_element_may_have_changed(document, has_body) };
}

/// Has `node` paint again as [`set_needs_repaint`] does, and what it answers hit tests with be recorded again too.
pub(crate) fn set_needs_repaint_and_hit_test(_: &mut MainThread<'_>, node: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_repaint_and_hit_test(node) };
}

pub(super) fn set_needs_to_record_display_list_and_hit_test(_: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_set_needs_to_record_display_list_and_hit_test(document) };
}

/// Has the box of `node` and all those below it paint again and answer hit tests anew.
pub(super) fn set_subtree_needs_repaint(_: &mut MainThread<'_>, node: NodeRef, backdrop: RepaintBackdrop) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_subtree_needs_repaint(node, backdrop) };
}
