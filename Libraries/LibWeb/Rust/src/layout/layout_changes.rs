/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host writes of a document's layout, as typed changes its render state applies to the arena. The host names
//! a node by its slot or its identity and queues the change on the document's host; it does not reach the arena.

use super::LayoutNodeArena;
use super::math_formatting_context::MathAttributeFacts;
use super::node_data::{LayoutStyleRef, NodeFlag, NodeSlotId};
use super::svg_formatting_context::{FfiFloatPoint, FfiSvgTextPosition, SvgAttributeFacts};
use super::tree_mutation::{HostCalls, HostWorkDue, OwedHostWork};
use crate::css::css_pixels::CssPixelPoint;
use crate::css::style::NaturalSize;
use crate::css::style::bridge::host_record_identity;
use crate::css::style::pipeline::Record;
use crate::css::style::tree::StyleNodeID;
use crate::painting::host::FfiNaturalSize;
use crate::render_state::{ArenaChange, DocumentHost, RenderWait};
use smallvec::SmallVec;
use std::sync::Arc;

/// One write of the host to a document's layout marks or layout facts, which the render state applies to the arena
/// before anything that reads it.
pub(crate) enum LayoutChange {
    SetNeedsLayoutUpdate {
        node: NodeSlotId,
    },
    RelayoutElementAfterStyleChange {
        element: StyleNodeID,
        rebuilds_layout_tree: bool,
    },
    /// The whole layout tree is built again.
    SetNeedsFullLayoutTreeUpdate,
    /// See [`LayoutNodeArena::forces_parallel_layout`].
    ForceParallelLayout,
    /// See [`LayoutNodeArena::verifies_reused_layouts`].
    VerifyReusedLayouts,
    /// Loads filled faces into the font cascades of these addresses in place, so the styles naming them stay as they
    /// are: the boxes whose text renders in one of them lay out again.
    RelayoutUsersOfFontLists {
        font_lists: Box<[u64]>,
    },
    /// See [`LayoutNodeArena::mark_boxes_laid_out_by_scrolled_anchors_for_layout`].
    RelayoutBoxesLaidOutByScrolledAnchors,
    /// Whether the default anchor box of each positioned box is clipped by intervening boxes.
    SetDefaultAnchorsClipped(Box<[(NodeSlotId, bool)]>),
    /// The box takes `marks`.
    MarkBox {
        target: super::tree_update_marks::MarkedBox,
        marks: super::tree_update_marks::FfiBoxMarks,
    },
    /// The DOM node `node` names, or the document for `None`, was marked for the next layout tree build to rebuild,
    /// which its box takes as [`LayoutNodeArena::apply_layout_tree_update_mark`] says.
    ApplyLayoutTreeUpdateMark {
        node: Option<StyleNodeID>,
        mark: super::tree_update_marks::LayoutTreeUpdateMark,
    },
    RecordPartialRelayoutEscape,
    /// https://drafts.csswg.org/css-anchor-position-1/#record-the-last-successful-position-option
    RecordLastSuccessfulPositionOptions,
    /// https://drafts.csswg.org/css-sizing-4/#last-remembered
    /// The element of `node`, whose unique ID is `element`, leaves the document. See
    /// [`LayoutNodeArena::keep_last_remembered_size_of_departing_element`].
    KeepLastRememberedSizeOfDepartingElement {
        node: StyleNodeID,
        element: i64,
    },
    /// The element with the unique ID `element` arrives in the document as `node`.
    TakeBackLastRememberedSize {
        node: StyleNodeID,
        element: i64,
    },
    /// The element with the unique ID `element`, which left the document, moved to another document.
    ForgetLastRememberedSizeOfDepartedElement(i64),
    RecordLastRememberedSizes {
        skips_rows_enrolled_since_last_time: bool,
    },
    /// A rendering update whose style update flies began, so the rows that enroll to remember their size from now on
    /// enroll beside it.
    ForgetRowsEnrolledToRememberTheirSize,
    /// The nodes these identities named left the document, and other nodes may take the identities: they leave every
    /// row and table that carries them.
    ForgetStyleNodes(SmallVec<[StyleNodeID; 4]>),
    ChangeAnchorName {
        scope_host: Option<StyleNodeID>,
        anchor_name: usize,
        change: AnchorChange,
    },
    SetAnchorTreeScopes {
        element: StyleNodeID,
        scopes: super::AnchorTreeScopes,
    },
    RelayoutBoxAround {
        element: StyleNodeID,
    },
    SetImplicitAnchorElement {
        element: StyleNodeID,
        anchor: Option<StyleNodeID>,
    },
    /// https://drafts.csswg.org/css-contain-2/#relevant-to-the-user
    /// Whether each of these elements with content-visibility: auto is relevant to the user.
    SetElementsRelevantToTheUser(Box<[(StyleNodeID, bool)]>),
    /// A script reads the layout of the box `node`, which is in the contents of a box whose element skips them, so
    /// the next layout lays those out.
    LayOutSkippedContentsAround {
        node: NodeSlotId,
    },
    /// The layout that a script read skipped contents for is done, and the boxes skip their contents again.
    StopLayingOutSkippedContents,
    /// Nothing reads the layout of skipped contents anymore, so the next layout leaves them without.
    DiscardLayoutOfSkippedContents,
    /// What the element has scrolled to.
    SetElementScrollOffset {
        element: StyleNodeID,
        offset: CssPixelPoint,
    },
    /// The writing suggestion showing after the caret, or none.
    SetWritingSuggestion(Option<super::layout_node_arena::PublishedWritingSuggestion>),
    /// What the pseudo-element of kind `generated_for` on `generator` has scrolled to.
    SetPseudoElementScrollOffset {
        generator: StyleNodeID,
        generated_for: u8,
        offset: CssPixelPoint,
    },
    /// Whether the node sits in the user agent shadow tree of the focused text control.
    SetIdentityInFocusedTextControl {
        node: StyleNodeID,
        value: bool,
    },
    /// What the SVG element's presentation attributes parse to, with the points of a `<polyline>` or `<polygon>`.
    SvgAttributeFacts {
        element: StyleNodeID,
        facts: Box<SvgAttributeFacts>,
        points: Box<[FfiFloatPoint]>,
        text_positions: Box<[FfiSvgTextPosition]>,
    },
    /// The parsed MathML attributes a MathML element published, which its layout reads.
    MathAttributeFacts {
        element: StyleNodeID,
        facts: Box<MathAttributeFacts>,
    },
    /// The resources an SVG graphics element's style names: its mask, clip path, fill, stroke and markers.
    SvgStyleReferences {
        element: StyleNodeID,
        references: [u32; 7],
    },
    /// The masks the mask layers of a CSS box with more than one mask layer name, one per layer, or 0 for a layer that
    /// names none.
    CssBoxMaskLayerReferences {
        element: StyleNodeID,
        references: Box<[u32]>,
    },
    /// The clip paths the styles of an element's `::before` and `::after` name.
    PseudoElementClipPathReferences {
        element: StyleNodeID,
        references: [u32; 2],
    },
    /// Whether the document is an SVG file decoded as an image, which the layout of its SVG roots reads.
    /// A fact of the node's DOM node the host stamps into its row.
    SetNodeFlag {
        node: NodeSlotId,
        flag: NodeFlag,
        value: bool,
    },
    /// The host hands the image box the provider of the image it shows, which the box waited for.
    HandOverOwnedProvider {
        node: NodeSlotId,
    },
    /// The image the image box's own provider shows is of this natural size now.
    SetOwnedImageNaturalSize {
        node: NodeSlotId,
        natural_size: NaturalSize,
    },
    /// A layout committed: the text find in page searches is mapped again.
    InvalidateSearchableText,
    /// The frameset published another layout: the row it is bound to takes it, and lays out again where it changed.
    RestampFrameSetLayout {
        element: StyleNodeID,
    },
    /// The element the row was built for published other table spans: the row takes them, and lays out again where
    /// they changed.
    RestampTableSpans {
        node: NodeSlotId,
    },
    /// Whether the row needs a frame of the compositor's animation of `kind`.
    SetNodeNeedsCompositorAnimationFrame {
        node: NodeSlotId,
        kind: super::node_data::CompositorAnimationFrameKind,
        value: bool,
    },
    /// The row takes the style `style`. Where the move changes what layout reads of the row's style, the sizes the row
    /// and its ancestors cached are measured again.
    SetNodeStyle {
        node: NodeSlotId,
        style: Arc<Record>,
    },
    /// Whether the row keeps the style it shows, whatever its element holds, until the host gives it another.
    SetNodeKeepsStyle {
        node: NodeSlotId,
        keeps_style: bool,
    },
    /// The document's layout passes, and its layout tree builds where asked, are traced from now on.
    BeginLayoutTrace {
        tree_builds: bool,
    },
    /// The boxes of the traced events at these lines are named so.
    NameLayoutTraceOwners(Vec<(usize, String)>),
    /// The tree scope registers these counter styles now.
    CounterStyles {
        tree_scope: u32,
        scope: crate::css::counter_representation::CounterStyleScope,
    },
}

impl LayoutChange {
    /// How far the change may write the rows. Most write what a row holds alone, but for its style record: installing a
    /// style changes none of the flags that say what a row stands for. Mapping the text find in page searches again
    /// writes no row.
    pub(crate) fn row_write(&self) -> crate::render_state::RowWrite {
        use crate::render_state::RowWrite;
        match self {
            Self::InvalidateSearchableText
            | Self::RecordLastSuccessfulPositionOptions
            | Self::RecordLastRememberedSizes { .. }
            | Self::KeepLastRememberedSizeOfDepartingElement { .. }
            | Self::TakeBackLastRememberedSize { .. }
            | Self::ForgetLastRememberedSizeOfDepartedElement(_)
            | Self::ForgetRowsEnrolledToRememberTheirSize
            | Self::ForceParallelLayout
            | Self::VerifyReusedLayouts => RowWrite::None,
            Self::ForgetStyleNodes(_) => RowWrite::Identities,
            Self::SetNodeFlag { flag, .. } if *flag as u32 & NodeFlag::IDENTITY != 0 => RowWrite::Identities,
            Self::SetNodeStyle { .. } => RowWrite::NamedStyles,
            Self::SetNeedsLayoutUpdate { .. }
            | Self::RelayoutElementAfterStyleChange { .. }
            | Self::SetNeedsFullLayoutTreeUpdate
            | Self::RelayoutUsersOfFontLists { .. }
            | Self::RelayoutBoxesLaidOutByScrolledAnchors
            | Self::SetDefaultAnchorsClipped(_)
            | Self::MarkBox { .. }
            | Self::ApplyLayoutTreeUpdateMark { .. }
            | Self::RecordPartialRelayoutEscape
            | Self::ChangeAnchorName { .. }
            | Self::SetAnchorTreeScopes { .. }
            | Self::RelayoutBoxAround { .. }
            | Self::SetImplicitAnchorElement { .. }
            | Self::SetElementsRelevantToTheUser(_)
            | Self::LayOutSkippedContentsAround { .. }
            | Self::StopLayingOutSkippedContents
            | Self::DiscardLayoutOfSkippedContents
            | Self::SetElementScrollOffset { .. }
            | Self::SetWritingSuggestion(_)
            | Self::SetPseudoElementScrollOffset { .. }
            | Self::SetIdentityInFocusedTextControl { .. }
            | Self::SvgAttributeFacts { .. }
            | Self::MathAttributeFacts { .. }
            | Self::SvgStyleReferences { .. }
            | Self::CssBoxMaskLayerReferences { .. }
            | Self::PseudoElementClipPathReferences { .. }
            | Self::SetNodeFlag { .. }
            | Self::HandOverOwnedProvider { .. }
            | Self::SetOwnedImageNaturalSize { .. }
            | Self::RestampTableSpans { .. }
            | Self::RestampFrameSetLayout { .. }
            | Self::SetNodeNeedsCompositorAnimationFrame { .. }
            | Self::SetNodeKeepsStyle { .. }
            | Self::BeginLayoutTrace { .. }
            | Self::NameLayoutTraceOwners(_)
            | Self::CounterStyles { .. } => RowWrite::Rows,
        }
    }

    /// Whether the change may move a fact the host knows of the render state (see
    /// [`crate::render_state::StateFacts`]). Noting which nodes sit in a focused text control, having a row keep
    /// its style and tracing the layout never do.
    pub(crate) fn may_move_facts(&self) -> bool {
        match self {
            Self::MarkBox { marks, .. } => marks.may_lay_out(),
            Self::SetIdentityInFocusedTextControl { .. }
            | Self::InvalidateSearchableText
            | Self::RecordLastSuccessfulPositionOptions
            | Self::RecordLastRememberedSizes { .. }
            | Self::KeepLastRememberedSizeOfDepartingElement { .. }
            | Self::TakeBackLastRememberedSize { .. }
            | Self::ForgetLastRememberedSizeOfDepartedElement(_)
            | Self::ForgetRowsEnrolledToRememberTheirSize
            | Self::SetNodeKeepsStyle { .. }
            | Self::BeginLayoutTrace { .. }
            | Self::NameLayoutTraceOwners(_) => false,
            _ => true,
        }
    }

    /// Applies the change to `arena` as [`Self::apply`] does, owing the host what it hears of the boxes the change binds
    /// a node to, or unbinds it from, rather than telling it: a change streamed to the render state runs beside the
    /// host's task, whose tables are not safe to read beside it.
    pub(crate) fn apply_owing(self, arena: &mut LayoutNodeArena) -> HostWorkDue {
        arena.queue_box_presence();
        let host_work = OwedHostWork::default();
        self.apply(arena, HostCalls(&host_work));
        host_work.resolve(arena)
    }

    /// Applies the change to `arena`, the arena of the document it was queued for. A node freed since then has nothing
    /// left to change.
    fn apply(self, arena: &mut LayoutNodeArena, host_calls: HostCalls<'_>) {
        match self {
            Self::SetNeedsLayoutUpdate { node } => {
                if arena.slot_is_live(node) {
                    arena.set_needs_layout_update(node, true);
                }
            }
            Self::RelayoutElementAfterStyleChange {
                element,
                rebuilds_layout_tree,
            } => arena.mark_element_for_relayout_after_style_change(element, rebuilds_layout_tree),
            Self::SetNeedsFullLayoutTreeUpdate => arena.set_needs_full_layout_tree_update(true),
            Self::ForceParallelLayout => arena.force_parallel_layout(),
            Self::VerifyReusedLayouts => arena.verify_reused_layouts(),
            Self::RelayoutUsersOfFontLists { font_lists } => arena.relayout_users_of_font_lists(&font_lists),
            Self::RelayoutBoxesLaidOutByScrolledAnchors => arena.mark_boxes_laid_out_by_scrolled_anchors_for_layout(),
            Self::SetDefaultAnchorsClipped(boxes) => {
                for (positioned, is_clipped) in boxes {
                    arena.set_default_anchor_is_clipped(positioned, is_clipped);
                }
            }
            Self::MarkBox { target, marks } => marks.apply(arena, target),
            Self::ApplyLayoutTreeUpdateMark { node, mark } => arena.apply_layout_tree_update_mark(node, mark),
            Self::RecordPartialRelayoutEscape => arena.record_partial_relayout_escape(),
            Self::RecordLastSuccessfulPositionOptions => arena.record_last_successful_position_options(),
            Self::KeepLastRememberedSizeOfDepartingElement { node, element } => {
                arena.keep_last_remembered_size_of_departing_element(node, element);
            }
            Self::TakeBackLastRememberedSize { node, element } => arena.take_back_last_remembered_size(node, element),
            Self::ForgetLastRememberedSizeOfDepartedElement(element) => {
                arena.forget_last_remembered_size_of_departed_element(element);
            }
            Self::RecordLastRememberedSizes {
                skips_rows_enrolled_since_last_time,
            } => arena.record_last_remembered_sizes(skips_rows_enrolled_since_last_time),
            Self::ForgetRowsEnrolledToRememberTheirSize => arena.forget_rows_enrolled_to_remember_their_size(),
            Self::ForgetStyleNodes(style_nodes) => {
                for style_node in style_nodes {
                    arena.forget_style_node(style_node);
                }
            }
            Self::ChangeAnchorName {
                scope_host,
                anchor_name,
                change,
            } => arena.change_anchor_name(scope_host, anchor_name, change),
            Self::SetAnchorTreeScopes { element, scopes } => arena.set_anchor_tree_scopes(element, scopes),
            Self::RelayoutBoxAround { element } => arena.relayout_box_around(element),
            Self::SetImplicitAnchorElement { element, anchor } => arena.set_implicit_anchor_element(element, anchor),
            Self::LayOutSkippedContentsAround { node } => {
                if arena.slot_is_live(node) {
                    arena.lay_out_skipped_contents_around(node);
                }
            }
            Self::StopLayingOutSkippedContents => arena.stop_laying_out_skipped_contents(),
            Self::DiscardLayoutOfSkippedContents => arena.discard_layout_of_skipped_contents(),
            Self::SetElementsRelevantToTheUser(elements) => {
                for (element, relevant) in elements {
                    arena.set_element_relevant_to_the_user(element, relevant);
                }
            }
            Self::SetElementScrollOffset { element, offset } => arena.set_element_scroll_offset(element, offset),
            Self::SetWritingSuggestion(suggestion) => arena.set_writing_suggestion(suggestion),
            Self::SetPseudoElementScrollOffset {
                generator,
                generated_for,
                offset,
            } => arena.set_pseudo_element_scroll_offset(generator, generated_for, offset),
            Self::SetIdentityInFocusedTextControl { node, value } => {
                arena.set_identity_in_focused_text_control(node, value);
            }
            Self::SvgAttributeFacts {
                element,
                facts,
                points,
                text_positions,
            } => {
                arena.set_style_node_svg_attribute_facts(element, *facts, &points, &text_positions);
            }
            Self::MathAttributeFacts { element, facts } => arena.set_style_node_math_attribute_facts(element, *facts),
            Self::SvgStyleReferences { element, references } => {
                arena.set_style_node_svg_style_references(element, references);
            }
            Self::CssBoxMaskLayerReferences { element, references } => {
                arena.set_style_node_css_box_mask_layer_references(element, references);
            }
            Self::PseudoElementClipPathReferences { element, references } => {
                arena.set_style_node_pseudo_element_clip_path_references(element, references);
            }
            Self::SetNodeFlag { node, flag, value } => {
                if arena.slot_is_live(node) {
                    arena.set_node_flag(node, flag, value);
                }
            }
            Self::HandOverOwnedProvider { node } => arena.note_owned_provider_handed_over(node),
            Self::SetOwnedImageNaturalSize { node, natural_size } => {
                if arena.slot_is_live(node) {
                    arena.set_owned_image_natural_size(node, natural_size);
                }
            }
            Self::InvalidateSearchableText => arena.invalidate_searchable_text(),
            Self::RestampFrameSetLayout { element } => {
                let node = arena.bound_row(element);
                if arena.slot_is_live(node) && arena.restamp_frameset_layout(node) {
                    arena.set_needs_layout_update(node, true);
                }
            }
            Self::RestampTableSpans { node } => {
                if arena.slot_is_live(node) && arena.restamp_table_spans(node) {
                    arena.set_needs_layout_update(node, true);
                }
            }
            Self::SetNodeNeedsCompositorAnimationFrame { node, kind, value } => {
                arena.set_node_needs_compositor_animation_frame(node, kind, value);
            }
            Self::SetNodeStyle { node, style } => {
                let record = host_record_identity(&style);
                debug_assert_ne!(record, 0, "a record that is held keeps its slot");
                let payloads = Some(LayoutStyleRef::of(style.computed_values().record_groups()));
                let previous_record = arena.slot_is_live(node).then(|| arena.node_style_record(node));
                if arena.slot_is_live(node) && arena.node_style_record_is_derived(node) {
                    arena.install_style_record_in_place_of_derived_style(node, record, payloads);
                } else {
                    let previous_payloads = arena.slot_is_live(node).then(|| arena.data(node).style.get());
                    let implicit_anchor_changed_visibility = previous_payloads
                        .is_some_and(|previous| arena.implicit_anchor_changed_visibility(node, previous, payloads));
                    arena.install_style_record(node, record, payloads, previous_payloads);
                    if implicit_anchor_changed_visibility && let Some(style_node) = arena.node_style_node(node) {
                        arena.mark_row_for_relayout_after_style_change(style_node, node);
                    }
                }
                if let Some(previous_record) = previous_record {
                    arena.install_host_style_in_rows_sharing_dom_node_with(
                        host_calls,
                        node,
                        previous_record,
                        record,
                        payloads,
                    );
                }
            }
            Self::SetNodeKeepsStyle { node, keeps_style } => arena.set_node_keeps_style(node, keeps_style),
            Self::BeginLayoutTrace { tree_builds } => arena.layout_trace.begin(tree_builds),
            Self::NameLayoutTraceOwners(names) => arena.name_layout_trace_owners(names),
            Self::CounterStyles { tree_scope, scope } => arena.publish_counter_styles(tree_scope, scope),
        }
    }
}

/// A write the host waits for the render state to make, as it pays what the write owes it before it goes on.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LayoutWrite<'a> {
    /// Detaches the layout subtree `root` heads from its parent, if it has one, and frees it. The host prepared its rows
    /// for leaving the tree before.
    DropSubtree { root: NodeSlotId },
    /// Detaches what is left of the boxes of each node the style node identities name as the nodes leave the document,
    /// while the identities still name them: their synthetic pseudo-elements' boxes and their boxes' top layer
    /// placements go, and their boxes are cleared for the parent's rebuild to free. An identity of 0 names no node.
    DetachRemainingRowsForRemoval(&'a [u32]),
    /// The anonymous rows below the row inherit its style again.
    ReinheritAnonymousDescendants { node: NodeSlotId },
    /// The anonymous boxes that give the text of a `display: contents` element its style take it again.
    ReinheritDisplayContentsText { element: StyleNodeID },
    /// Each `::first-letter` box whose element containing the letter took another style, and the content of each line
    /// that rules for `::first-line` apply to, takes its style again.
    RefreshLineAndLetterStyles,
    /// The viewport and the boxes of the root element and its body take the styles viewport propagation gives them.
    PropagateRootStylesToViewport,
    /// Prepares every row of the subtree the row heads for leaving the layout tree.
    PrepareSubtreeForDetach { root: NodeSlotId },
    /// Prepares the rows of the subtree `root` heads for leaving the layout tree, detaches it and frees it.
    RetireSubtree { root: NodeSlotId },
}

/// What a write answers: whether the subtree it dropped was attached, and what it owes the host.
#[derive(Default)]
pub(crate) struct LayoutWritten {
    pub(crate) was_attached: bool,
    pub(crate) host_work: HostWorkDue,
}

impl LayoutWrite<'_> {
    /// Makes the write to the arena `arena` names, owing the host what it would have paid on its thread.
    pub(crate) fn apply(self, arena: &mut LayoutNodeArena) -> LayoutWritten {
        let host_work = OwedHostWork::default();
        let host_calls = HostCalls(&host_work);
        arena.queue_box_presence();
        let was_attached = match self {
            Self::DropSubtree { root } => {
                if arena.slot_is_live(root) {
                    let was_attached = arena.detach_from_parent(root);
                    host_calls.free_subtree(arena, root);
                    was_attached
                } else {
                    false
                }
            }
            Self::DetachRemainingRowsForRemoval(nodes) => {
                for node in nodes.iter().filter_map(|&node| StyleNodeID::from_raw(node)) {
                    super::tree_builder::detach_remaining_rows_for_removal(host_calls, arena, node);
                }
                false
            }
            Self::ReinheritAnonymousDescendants { node } => {
                arena.reinherit_anonymous_descendants(host_calls, node);
                false
            }
            Self::ReinheritDisplayContentsText { element } => {
                arena.reinherit_display_contents_text(host_calls, element);
                false
            }
            Self::RefreshLineAndLetterStyles => {
                arena.refresh_first_letter_styles(host_calls);
                arena.refresh_first_line_styles(host_calls);
                false
            }
            Self::PropagateRootStylesToViewport => {
                let viewport = arena.bound_viewport_row();
                if !viewport.is_invalid() {
                    super::viewport_propagation::propagate_root_styles_to_viewport(
                        host_calls,
                        arena,
                        viewport,
                        &super::viewport_propagation::viewport_propagation_facts(arena),
                    );
                }
                false
            }
            Self::PrepareSubtreeForDetach { root } => {
                super::layout_node_arena::prepare_subtree_for_detach(host_calls, arena, root);
                false
            }
            Self::RetireSubtree { root } => {
                if arena.slot_is_live(root) {
                    host_calls.retire_subtree(arena, root);
                }
                false
            }
        };
        LayoutWritten {
            was_attached,
            host_work: host_work.resolve(arena),
        }
    }
}

/// Has the render state of `host`'s document make `write`, spending `wait`, and answers what the write owes the host,
/// which the host pays before it goes on.
pub(crate) fn write(wait: impl RenderWait, host: &DocumentHost, write: LayoutWrite<'_>) -> LayoutWritten {
    host.run(wait, true, |state| write.apply(state.arena_mut()))
}

/// Queues `change` for the render state of `host`'s document.
pub(crate) fn queue(host: &DocumentHost, change: LayoutChange) {
    host.queue_change(ArenaChange::Layout(change));
}

pub(crate) fn render_state_set_needs_layout_update(host: &DocumentHost, node: NodeSlotId) {
    queue(host, LayoutChange::SetNeedsLayoutUpdate { node });
}

pub(crate) fn render_state_relayout_element_after_style_change(
    host: &DocumentHost,
    style_node: u32,
    rebuilds_layout_tree: bool,
) {
    let Some(element) = StyleNodeID::from_raw(style_node) else {
        return;
    };
    queue(
        host,
        LayoutChange::RelayoutElementAfterStyleChange {
            element,
            rebuilds_layout_tree,
        },
    );
}

/// Detaches what is left of the boxes of the nodes `style_nodes` names as they leave the document (see
/// [`super::tree_builder::detach_remaining_rows_for_removal`]), as a write queued for the render state: the host pays
/// what it owes once the job that applies it is done.
pub(crate) fn queue_detach_for_removal(host: &DocumentHost, style_nodes: Box<[u32]>) {
    if !style_nodes.is_empty() {
        host.queue_change(ArenaChange::DetachForRemoval(style_nodes));
    }
}

/// Marks for layout every box whose text renders in one of the font cascades of `font_lists`, which loads filled faces
/// into in place.
pub(crate) fn relayout_users_of_font_lists(host: &DocumentHost, font_lists: Box<[u64]>) {
    queue(host, LayoutChange::RelayoutUsersOfFontLists { font_lists });
}

pub(crate) fn set_needs_full_layout_tree_update(host: &DocumentHost) {
    queue(host, LayoutChange::SetNeedsFullLayoutTreeUpdate);
}

/// See [`LayoutNodeArena::forces_parallel_layout`].
pub(crate) fn force_parallel_layout(host: &DocumentHost) {
    queue(host, LayoutChange::ForceParallelLayout);
}

/// See [`LayoutNodeArena::verifies_reused_layouts`].
pub(crate) fn verify_reused_layouts(host: &DocumentHost) {
    queue(host, LayoutChange::VerifyReusedLayouts);
}

pub(crate) fn render_state_record_partial_relayout_escape(host: &DocumentHost) {
    queue(host, LayoutChange::RecordPartialRelayoutEscape);
}

/// Marks the boxes laid out by where their anchors are scrolled to for relayout where the host scrolled a box since the
/// last layout update. A scroll leaves layout up to date until then, or until a geometry read, as hit testing and
/// painting clamp scroll offsets after the layout they read.
pub(crate) fn relayout_anchored_boxes_after_scroll(host: &DocumentHost) {
    if !host.take_scrolled_since_layout_update()
        || host
            .known_arena_facts()
            .is_some_and(|facts| !facts.may_lay_out_boxes_by_scrolled_anchors)
    {
        return;
    }
    queue(host, LayoutChange::RelayoutBoxesLaidOutByScrolledAnchors);
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_record_last_successful_position_options(host: &DocumentHost) {
    // NB: A document that laid out no box with position options records nothing, which the host knows right after the
    //     round that laid it out.
    if host
        .known_arena_facts()
        .is_some_and(|facts| !facts.may_have_position_options)
    {
        return;
    }
    queue(host, LayoutChange::RecordLastSuccessfulPositionOptions);
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_note_rendering_update_flies(host: &DocumentHost) {
    queue(host, LayoutChange::ForgetRowsEnrolledToRememberTheirSize);
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_record_last_remembered_sizes(
    host: &DocumentHost,
    skips_rows_enrolled_since_last_time: bool,
) {
    if host
        .known_engine_facts()
        .is_none_or(|facts| facts.may_have_elements_remembering_size)
    {
        host.note_may_have_last_remembered_sizes();
    }
    // NB: The arena's known facts can predate the build of this rendering update, which may have enrolled the first
    //     element with auto in contain-intrinsic-size, so the arena tells whether there is anything to record.
    queue(
        host,
        LayoutChange::RecordLastRememberedSizes {
            skips_rows_enrolled_since_last_time,
        },
    );
}

pub(crate) enum AnchorChange {
    Add(StyleNodeID),
    Remove(StyleNodeID),
}

pub(crate) fn change_anchor_name(
    host: &DocumentHost,
    scope_host: Option<StyleNodeID>,
    anchor_name: usize,
    change: AnchorChange,
) {
    let change = LayoutChange::ChangeAnchorName {
        scope_host,
        anchor_name,
        change,
    };
    queue(host, change);
}

pub(crate) fn lay_out_skipped_contents_around(host: &DocumentHost, node: NodeSlotId) {
    queue(host, LayoutChange::LayOutSkippedContentsAround { node });
}

pub(crate) fn stop_laying_out_skipped_contents(host: &DocumentHost) {
    queue(host, LayoutChange::StopLayingOutSkippedContents);
    host.has_skipped_contents_laid_out().set(true);
}

/// Has the next layout discard what scripts had laid out in skipped contents, where they did.
pub(crate) fn discard_layout_of_skipped_contents(host: &DocumentHost) {
    if host.has_skipped_contents_laid_out().replace(false) {
        queue(host, LayoutChange::DiscardLayoutOfSkippedContents);
    }
}

pub(crate) fn set_default_anchors_clipped(host: &DocumentHost, boxes: Vec<(NodeSlotId, bool)>) {
    queue(host, LayoutChange::SetDefaultAnchorsClipped(boxes.into_boxed_slice()));
}

pub(crate) fn set_elements_relevant_to_the_user(host: &DocumentHost, elements: Vec<(StyleNodeID, bool)>) {
    if !elements.is_empty() {
        queue(
            host,
            LayoutChange::SetElementsRelevantToTheUser(elements.into_boxed_slice()),
        );
    }
}

pub(crate) fn set_anchor_tree_scopes(host: &DocumentHost, element: StyleNodeID, scopes: super::AnchorTreeScopes) {
    queue(host, LayoutChange::SetAnchorTreeScopes { element, scopes });
}

pub(crate) fn relayout_box_around(host: &DocumentHost, element: StyleNodeID) {
    queue(host, LayoutChange::RelayoutBoxAround { element });
}

pub(crate) fn set_implicit_anchor_element(host: &DocumentHost, element: StyleNodeID, anchor: Option<StyleNodeID>) {
    queue(host, LayoutChange::SetImplicitAnchorElement { element, anchor });
}

pub(crate) fn set_element_scroll_offset(host: &DocumentHost, element: StyleNodeID, offset: CssPixelPoint) {
    if offset != CssPixelPoint::default() {
        host.note_scrolled_box();
    }
    host.note_scrolled_since_layout_update();
    queue(host, LayoutChange::SetElementScrollOffset { element, offset });
}

/// Publishes the writing suggestion showing after the caret: `remainder` is what it would add at `offset` in the text
/// node `text`. No `text` publishes that none shows.
pub(crate) fn set_writing_suggestion(host: &DocumentHost, text: Option<StyleNodeID>, offset: usize, remainder: &[u16]) {
    let suggestion = text.map(|text| super::layout_node_arena::PublishedWritingSuggestion {
        text,
        offset,
        remainder: remainder.to_vec(),
    });
    queue(host, LayoutChange::SetWritingSuggestion(suggestion));
}

pub(crate) fn set_pseudo_element_scroll_offset(
    host: &DocumentHost,
    generator: StyleNodeID,
    generated_for: u8,
    offset: CssPixelPoint,
) {
    if offset != CssPixelPoint::default() {
        host.note_scrolled_box();
    }
    let change = LayoutChange::SetPseudoElementScrollOffset {
        generator,
        generated_for,
        offset,
    };
    host.note_scrolled_since_layout_update();
    queue(host, change);
}

/// Publishes whether the rows built for the node `node` sit in the user agent shadow tree of the focused text control.
pub(crate) fn set_identity_in_focused_text_control(host: &DocumentHost, node: StyleNodeID, value: bool) {
    queue(host, LayoutChange::SetIdentityInFocusedTextControl { node, value });
}

/// Publishes what the attributes of the SVG element `element` parse to, with the points of a `<polyline>` or
/// `<polygon>` and the length lists of a text positioning element beside them.
pub(crate) fn set_svg_attribute_facts(
    host: &DocumentHost,
    element: StyleNodeID,
    facts: SvgAttributeFacts,
    points: Box<[FfiFloatPoint]>,
    text_positions: Box<[FfiSvgTextPosition]>,
) {
    let change = LayoutChange::SvgAttributeFacts {
        element,
        facts: Box::new(facts),
        points,
        text_positions,
    };
    queue(host, change);
}

/// Publishes the masks the mask layers of a CSS box with more than one mask layer name, one per layer.
pub(crate) fn set_css_box_mask_layer_references(host: &DocumentHost, element: StyleNodeID, references: Box<[u32]>) {
    queue(host, LayoutChange::CssBoxMaskLayerReferences { element, references });
}

/// Publishes the resources the style of the element `element` names.
pub(crate) fn set_svg_style_references(host: &DocumentHost, element: StyleNodeID, references: [u32; 7]) {
    queue(host, LayoutChange::SvgStyleReferences { element, references });
}

/// Publishes the clip paths the styles of an element's `::before` and `::after` name.
pub(crate) fn set_pseudo_element_clip_path_references(host: &DocumentHost, element: StyleNodeID, references: [u32; 2]) {
    queue(
        host,
        LayoutChange::PseudoElementClipPathReferences { element, references },
    );
}

/// Publishes the MathML attributes of `element`, which the layout of its box reads.
pub(crate) fn set_math_attribute_facts(host: &DocumentHost, element: StyleNodeID, facts: MathAttributeFacts) {
    queue(
        host,
        LayoutChange::MathAttributeFacts {
            element,
            facts: Box::new(facts),
        },
    );
}

pub(crate) fn render_state_set_node_flag(host: &DocumentHost, node: NodeSlotId, flag: NodeFlag, value: bool) {
    queue(host, LayoutChange::SetNodeFlag { node, flag, value });
}

/// The image box `node` shows an image of generated content of the natural size `natural_size`.
pub(crate) fn set_owned_image_natural_size(host: &DocumentHost, node: NodeSlotId, natural_size: FfiNaturalSize) {
    let change = LayoutChange::SetOwnedImageNaturalSize {
        node,
        natural_size: natural_size.into(),
    };
    queue(host, change);
}

pub(crate) fn render_state_restamp_table_spans(host: &DocumentHost, node: NodeSlotId) {
    queue(host, LayoutChange::RestampTableSpans { node });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::node_data::NodeKind;

    #[test]
    fn a_change_to_a_freed_node_changes_nothing() {
        let mut arena = LayoutNodeArena::new();
        let node = arena.allocate_for_test();
        arena.write_shape(node.slot).set_kind(NodeKind::BlockContainer);
        let freed = node.slot;
        arena
            .free_subtree(freed)
            .tell_host(&crate::stage::MainThread::for_test());
        LayoutChange::SetNeedsLayoutUpdate { node: freed }
            .apply_owing(&mut arena)
            .pay(&mut crate::stage::MainThread::for_test());
        assert!(!arena.slot_is_live(freed));
    }

    #[test]
    fn a_layout_mark_reaches_the_arena() {
        let mut arena = LayoutNodeArena::new();
        let node = arena.allocate_for_test().slot;
        arena.write_shape(node).set_kind(NodeKind::BlockContainer);
        arena.reset_layout_update_flags_in_subtree(node);
        assert!(!arena.node_needs_layout_update(node));
        LayoutChange::SetNeedsLayoutUpdate { node }
            .apply_owing(&mut arena)
            .pay(&mut crate::stage::MainThread::for_test());
        assert!(arena.node_needs_layout_update(node));
        arena
            .free_subtree(node)
            .tell_host(&crate::stage::MainThread::for_test());
    }

    #[test]
    fn a_dropped_subtree_owes_the_host_its_freed_rows_until_it_is_paid() {
        let mut arena = LayoutNodeArena::new();
        let parent = arena.allocate_for_test().slot;
        let child = arena.allocate_for_test().slot;
        arena.insert_child(parent, child, NodeSlotId::INVALID);
        let written = LayoutWrite::DropSubtree { root: child }.apply(&mut arena);
        assert!(written.was_attached);
        assert!(!arena.slot_is_live(child));
        written.host_work.pay(&mut crate::stage::MainThread::for_test());
        let written = LayoutWrite::DropSubtree { root: parent }.apply(&mut arena);
        assert!(!written.was_attached);
        written.host_work.pay(&mut crate::stage::MainThread::for_test());
        assert_eq!(arena.live_slot_count(), 0);
    }
}
