/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Marking the layout and the painting of nodes as out of date.

use crate::css::selector::PseudoElementType;
use crate::css::style::boundary::StyleChange;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::tree::StyleNodeID;
use crate::dom::blocking_wheel_handlers::is_inside_blocking_wheel_event_handler;
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::element::Element;
use crate::dom::element_core::{ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER, ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION};
use crate::dom::element_style::host_with_layout_arena;
use crate::dom::entry_node::EntryNode;
use crate::dom::language::parent_or_shadow_host_element;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::pseudo_element::associated_shadow_host_pseudo_element;
use crate::dom::queries::flat_tree_parent;
use crate::html::focus::is_inert;
use crate::html::html_element::is_devolvable_widget;
use crate::html::navigable_container::{content_navigable, node_navigable};
use crate::layout::node_data::DomPaintFact;
use crate::layout::tree_update_marks::{
    FfiBoxMarks, LayoutTreeUpdateMark, layout_tree_update_reuse_reason, render_state_apply_layout_tree_update_mark,
    render_state_mark_node_box, render_state_merge_layout_tree_update_mark, render_state_needs_layout_tree_update,
};
use crate::render_state::{ArenaChange, DocumentHost};
use crate::stage::MainThread;
use crate::svg::svg_element::rebuild_resource_boxes;

pub(crate) const UPDATE_LAYOUT_DEBUG: bool = false;

#[repr(u32)]
#[derive(Clone, Copy, Debug)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum LayoutUpdateReason {
    CanvasWidthOrHeightChange,
    DefaultPreferredSizeAttributeChange,
    EmbeddedDocumentResized,
    FinalizeACrossDocumentNavigation,
    FrameScrollingAttributeChange,
    HTMLVideoElementNaturalDimensionsChange,
    ImplicitAnchorChange,
    KeyframeEffect,
    MathMLAttributeChange,
    NavigableSetViewportSize,
    SVGImageElementFetchTheDocument,
    SVGNaturalSizeChange,
    SVGResourceElementAttributeChange,
    SVGViewBoxChange,
    StyleChange,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum LayoutTreeUpdateReason {
    CharacterDataReplaceData,
    DetailsElementOpenedOrClosed,
    HTMLEmbedElementRepresentationChanged,
    HTMLObjectElementUpdateLayoutAndChildObjects,
    KeyframeEffect,
    ListItemCounters,
    NodeInsertBefore,
    NodeInsertBeforeWithDisplayContents,
    NodeRemove,
    PseudoElementChange,
    SVGResourceContentChange,
    SVGResourceElementRemoved,
    SVGResourceReferenceChange,
    SVGUseElementShadowTreeRebuild,
    SlotAssignmentChange,
    StyleChange,
    StyleRebuild,
    TableCellSpanAttribute,
    TopLayerMembershipChange,
    WhitespaceTextBoxChange,
    WritingSuggestionChange,
}

impl LayoutTreeUpdateReason {
    fn reuse_reason(self) -> u8 {
        match self {
            // A white space text that gains or loses its box changes its parent's child list as an insertion does.
            Self::NodeInsertBefore | Self::WhitespaceTextBoxChange => {
                layout_tree_update_reuse_reason::CHILD_LIST_INSERTION
            }
            Self::NodeRemove => layout_tree_update_reuse_reason::CHILD_LIST_REMOVAL,
            Self::PseudoElementChange => layout_tree_update_reuse_reason::PSEUDO_ELEMENT_CHANGE,
            Self::StyleRebuild => layout_tree_update_reuse_reason::RESTYLE,
            _ => 0,
        }
    }

    /// Whether the reason describes a mutation that only affects the node's children and can never
    /// change the node's own box kind, so a rebuild on a partial relayout boundary stays confined
    /// to its subtree. Reasons not classified here forfeit partial relayout for their mutations.
    fn is_structural_boundary_self_rebuild(self) -> bool {
        matches!(
            self,
            Self::NodeInsertBefore
                | Self::WhitespaceTextBoxChange
                | Self::CharacterDataReplaceData
                | Self::SlotAssignmentChange
                // The box of an element that entered the top layer leaves the parent's subtree,
                // which is a child-list change.
                | Self::TopLayerMembershipChange
        )
    }
}

/// Whether the backdrop of the box paints again too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RepaintBackdrop {
    No,
    Yes,
}

unsafe extern "C" {
    fn web_dom_document_set_needs_to_record_display_list_and_hit_test(document: RawNodeRef);
}

/// Whether `node` has a layout box, or may turn out to have one once the frame in flight lands.
pub(crate) fn may_have_layout_box(node: NodeRef) -> bool {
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
pub(crate) fn has_display_contents(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.read(main_thread)
        .as_element()
        .and_then(Element::installed_style)
        .is_some_and(|style| style.computed_values().display().is_contents())
}

/// The identity that names the box of `node`: 0 for a document.
fn box_owner(node: NodeRef) -> Option<u32> {
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return Some(0);
    }
    node.style_node_id().map(StyleNodeID::raw)
}

/// Queues `marks` for the box of `node`, which the render state finds as it applies them: the marks may be made beside a
/// frame in flight, which holds the boxes.
pub(crate) fn mark_box(main_thread: &mut MainThread<'_>, node: NodeRef, marks: FfiBoxMarks) {
    // A node the style mirror has not named, or one of a document with no boxes, has no box to mark.
    let Some(box_owner) = box_owner(node) else {
        return;
    };
    let Some(host) = host_with_layout_arena(main_thread, node) else {
        return;
    };
    // The node is marked whether or not the host knows of a box for it: a frame in flight may have built one.
    render_state_mark_node_box(host, box_owner, marks);
    // The frame asked for now applies the marks, and records again what a box the host knows of paints.
    let invalidation = if node.core().has_layout_box() {
        marks.display_list_invalidation()
    } else {
        DisplayListInvalidation::No
    };
    request_document_repaint(main_thread, node.document(), invalidation);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_mark_box(node: EntryNode<'_>, marks: FfiBoxMarks) {
    let (mut main_thread, node) = node.enter();
    mark_box(&mut main_thread, node, marks);
}

pub(crate) fn set_needs_layout_update(main_thread: &mut MainThread<'_>, node: NodeRef, reason: LayoutUpdateReason) {
    if UPDATE_LAYOUT_DEBUG {
        ak::dbgln!("NEED LAYOUT {reason:?}");
    }
    let marks = FfiBoxMarks {
        layout_update: true,
        ..Default::default()
    };
    mark_box(main_thread, node, marks);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_set_needs_layout_update(node: EntryNode<'_>, reason: LayoutUpdateReason) {
    let (mut main_thread, node) = node.enter();
    set_needs_layout_update(&mut main_thread, node, reason);
}

pub(crate) fn set_needs_layout_tree_update(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    reason: LayoutTreeUpdateReason,
) {
    // A layout tree update mark names a node by its identity in the style mirror, so a node the mirror has not named
    // has nowhere to hold one. That is every node a build can produce nothing for, whose mutation has already dirtied
    // its parent, and of the rest only a node in a document whose tree the style engine does not track, or one whose
    // subtree is still arriving, which the arrival that names it marks.
    let Some((style_node, box_owner)) = node.style_node_id().zip(box_owner(node)) else {
        return;
    };

    let document = node.document();
    let host = layout_node_arena_host(document, true).expect("the document makes its layout node arena");
    let reuse_reason = reason.reuse_reason();
    // NB: Every pending reason must permit reuse. Once a full rebuild is requested, later
    //     incremental changes cannot narrow it again. The arena folds both, and answers whether
    //     this mark was a transition, which is what the widenings below hang off.
    if !render_state_merge_layout_tree_update_mark(host, style_node, reuse_reason) {
        return;
    }

    if UPDATE_LAYOUT_DEBUG {
        log_layout_tree_update(node, reason);
    }

    // NOTE: If this is a shadow root, we need to propagate the layout tree update to the host.
    if node.is_shadow_root()
        && let Some(shadow_host) = node.host()
    {
        set_needs_layout_tree_update(main_thread, shadow_host, reason);
    }

    request_document_repaint(main_thread, document, DisplayListInvalidation::No);

    // A <mask>, <clipPath>, or <pattern> is laid out as a resource box under each element that references it,
    // not at its own DOM position. So a layout tree change inside one must rebuild those referencing subtrees.
    let is_svg_element = node.class_id().is_a(NodeClassId::SVGElement);
    if let Some(node) = if is_svg_element { Some(node) } else { node.parent() } {
        rebuild_resource_boxes(main_thread, node);
    }

    // If this is an element with display: contents, we need to propagate the layout tree update to the parent.
    if has_display_contents(main_thread, node)
        && let Some(parent) = parent_or_shadow_host_element(node)
    {
        // NB: The texts of the element render in the parent's box, which is built again for them.
        let reason = match reason {
            LayoutTreeUpdateReason::StyleRebuild => LayoutTreeUpdateReason::StyleChange,
            reason => reason,
        };
        set_needs_layout_tree_update(main_thread, parent, reason);
    }

    // The render state finds the node's box as it applies the mark: it marks the element whose box lays out a box
    // built again, notes what a style change does to the counters and list items after the box, and decides
    // whether the box relays out alone, defers to the insertion, or dirties its ancestors.
    render_state_apply_layout_tree_update_mark(
        host,
        box_owner,
        LayoutTreeUpdateMark {
            reuse_reason,
            is_child_list_insertion: matches!(
                reason,
                LayoutTreeUpdateReason::NodeInsertBefore
                    | LayoutTreeUpdateReason::WhitespaceTextBoxChange
                    | LayoutTreeUpdateReason::NodeRemove
            ),
            is_structural_boundary_self_rebuild: reason.is_structural_boundary_self_rebuild(),
        },
    );
    // NB: A dirty node with no layout node has no box to classify: the list a box of it goes in is planned again
    //     from the mark of the element whose box lays it out, which apply_layout_tree_update_mark() made, or the
    //     DOM made with this one.
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_set_needs_layout_tree_update(node: EntryNode<'_>, reason: LayoutTreeUpdateReason) {
    let (mut main_thread, node) = node.enter();
    set_needs_layout_tree_update(&mut main_thread, node, reason);
}

fn log_layout_tree_update(node: NodeRef, reason: LayoutTreeUpdateReason) {
    let document = node.document();
    // NOTE: We check some conditions here to avoid debug spam in documents that don't do layout.
    if node_navigable(document).is_none() {
        return;
    }
    let any_ancestor_needs_layout_tree_update =
        core::iter::successors(flat_tree_parent(node), |ancestor| flat_tree_parent(*ancestor)).any(|ancestor| {
            document
                .document_core()
                .style_engine_host()
                .zip(ancestor.style_node_id())
                .is_some_and(|(host, style_node)| render_state_needs_layout_tree_update(host, style_node.raw()))
        });
    if !any_ancestor_needs_layout_tree_update {
        ak::dbgln!("Need tree update ({reason:?}): {:?}", node.class_id());
    }
}

/// Marks the box of `text`, a Text node, for its new data.
pub(crate) fn mark_box_of_changed_text(main_thread: &mut MainThread<'_>, text: NodeRef) {
    let marks = FfiBoxMarks {
        text_data_changed: true,
        ..Default::default()
    };
    mark_box(main_thread, text, marks);
}

/// Has the box of `node`, where it has one, take the facts that editing decides without a rebuild.
pub(super) fn mark_box_editing_facts(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    is_editing_host: bool,
    produces_line_box_fragment_when_empty: bool,
) {
    let marks = FfiBoxMarks {
        has_editing_facts: true,
        is_editing_host,
        produces_line_box_fragment_when_empty,
        ..Default::default()
    };
    mark_box(main_thread, node, marks);
}

/// The facts about `node` that a box built for it paints, as DomPaintFact bits.
pub(crate) fn dom_paint_facts(main_thread: &MainThread<'_>, node: NodeRef) -> u8 {
    let fact = |fact: DomPaintFact, holds: bool| if holds { fact as u8 } else { 0 };
    let class = node.class_id();
    let mut facts = fact(DomPaintFact::Inert, is_inert(node))
        | fact(
            DomPaintFact::EditableOrEditingHost,
            is_editable_or_editing_host(main_thread, node),
        )
        | fact(
            DomPaintFact::InsideBlockingWheelEventHandler,
            is_inside_blocking_wheel_event_handler(node),
        );
    if class.is_a(NodeClassId::HTMLElement) {
        facts |= fact(
            DomPaintFact::NestedNavigableContainer,
            class.is_a(NodeClassId::NavigableContainer) && content_navigable(node).is_some(),
        ) | fact(DomPaintFact::DevolvableWidget, is_devolvable_widget(node))
            | fact(
                DomPaintFact::Placeholder,
                associated_shadow_host_pseudo_element(node) == Some(PseudoElementType::Placeholder),
            );
    }
    let is_rendered_in_top_layer = node
        .element_core()
        .is_some_and(|core| core.extra_flags() & ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER != 0);
    facts
        | fact(
            DomPaintFact::ViewTransitionLayer,
            is_rendered_in_top_layer
                && associated_shadow_host_pseudo_element(node) == Some(PseudoElementType::ViewTransition),
        )
        | fact(
            DomPaintFact::CapturedInAViewTransition,
            node.element_core()
                .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION)),
        )
}

/// Tells the style engine of the [`dom_paint_facts`] of the node that `style_node` names.
pub(crate) fn record_dom_paint_facts(host: &DocumentHost, style_node: StyleNodeID, facts: u8) {
    host.engine_memo().has_published_dom_paint_facts.set(true);
    let change = StyleChange::SetNodeDomPaintFacts {
        node: style_node,
        facts,
    };
    host.queue_change(ArenaChange::Style(change));
}

/// Publishes the facts about `node` that a box built for it paints, under the node's identity for the rows the build
/// has yet to stamp, and as a mark for the box the node already has.
pub(crate) fn publish_dom_paint_facts(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // NB: A node without an identity has nowhere to publish them, and publishes them as it arrives.
    let style_node = node.style_node_id();
    if style_node.is_none() && node.node_type() != NodeType::DOCUMENT_NODE {
        return;
    }
    let Some(host) = node.document_core().style_engine_host() else {
        return;
    };
    let facts = dom_paint_facts(main_thread, node);
    // A document where nothing is ever inert, editable or inside a wheel handler publishes nothing, which keeps a
    // node's arrival free there.
    if facts == 0 && !host.engine_memo().has_published_dom_paint_facts.get() {
        return;
    }
    // A shadow root has an identity for its tree, but never owns a box.
    if let Some(style_node) = style_node
        && !node.is_shadow_root()
    {
        record_dom_paint_facts(host, style_node, facts);
    }
    let marks = FfiBoxMarks {
        has_dom_paint_facts: true,
        dom_paint_facts: facts,
        ..Default::default()
    };
    mark_box(main_thread, node, marks);
}

pub(crate) fn set_needs_repaint(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let marks = FfiBoxMarks {
        repaint: true,
        ..Default::default()
    };
    mark_box(main_thread, node, marks);
}

/// Has `node` paint again as [`set_needs_repaint`] does, and what it answers hit tests with be recorded again too.
pub(crate) fn set_needs_repaint_and_hit_test(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let marks = FfiBoxMarks {
        repaint: true,
        repaint_hit_testing: true,
        ..Default::default()
    };
    mark_box(main_thread, node, marks);
}

pub(super) fn set_needs_to_record_display_list_and_hit_test(_: &mut MainThread<'_>, document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_set_needs_to_record_display_list_and_hit_test(document) };
}

/// Has the box of `node` and all those below it paint again and answer hit tests anew.
pub(super) fn set_subtree_needs_repaint(main_thread: &mut MainThread<'_>, node: NodeRef, backdrop: RepaintBackdrop) {
    let marks = FfiBoxMarks {
        repaint_subtree: true,
        repaint_backdrop: backdrop == RepaintBackdrop::Yes,
        ..Default::default()
    };
    mark_box(main_thread, node, marks);
}
