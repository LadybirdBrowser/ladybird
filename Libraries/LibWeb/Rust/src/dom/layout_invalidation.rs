/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Marking the layout and the painting of nodes as out of date, see DOM/Node.cpp.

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
    MathMLAttributeChange,
    SVGResourceElementAttributeChange,
    SVGViewBoxChange,
}

/// The reasons of C++'s SetNeedsLayoutTreeUpdateReason that Rust uses.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum LayoutTreeUpdateReason {
    CharacterDataReplaceData,
    StyleChange,
    TableCellSpanAttribute,
    WhitespaceTextBoxChange,
}

unsafe extern "C" {
    fn web_dom_set_needs_layout_update(node: RawNodeRef, reason: LayoutUpdateReason);
    fn web_dom_set_needs_layout_tree_update(node: RawNodeRef, reason: LayoutTreeUpdateReason);
    fn web_dom_mark_box_of_changed_text(text: RawNodeRef);
    fn web_dom_set_needs_repaint(node: RawNodeRef);
    fn web_dom_document_body_element_may_have_changed(document: RawNodeRef, has_body: bool);
}

pub(crate) fn set_needs_layout_update(_: &mut MainThread<'_>, node: NodeRef, reason: LayoutUpdateReason) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_layout_update(node, reason) };
}

pub(crate) fn set_needs_layout_tree_update(_: &mut MainThread<'_>, node: NodeRef, reason: LayoutTreeUpdateReason) {
    // SAFETY: The node is live.
    unsafe { web_dom_set_needs_layout_tree_update(node, reason) };
}

/// Marks the box of `text`, a Text node, for its new data.
pub(crate) fn mark_box_of_changed_text(_: &mut MainThread<'_>, text: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_dom_mark_box_of_changed_text(text) };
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
