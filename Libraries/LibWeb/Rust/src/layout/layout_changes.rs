/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host writes of a document's layout, as typed changes its render state applies to the arena. The host names
//! a node by its slot or its identity and queues the change on the document's host; it does not reach the arena.

use super::LayoutNodeArena;
use super::math_formatting_context::MathAttributeFacts;
use super::node_data::{NodeFlag, NodeSlotId};
use super::svg_formatting_context::{FfiFloatPoint, FfiSvgTextPosition, SvgAttributeFacts};
use super::tree_mutation::{HostCalls, HostWorkDue, OwedHostWork};
use super::used_values::FfiCssPixelPoint;
use crate::css::css_pixels::CssPixelPoint;
use crate::css::style::NaturalSize;
use crate::css::style::tree::StyleNodeID;
use crate::painting::host::FfiNaturalSize;
use crate::render_state::{ArenaChange, DocumentHost, RenderWait};
use smallvec::SmallVec;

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
    /// See [`LayoutNodeArena::mark_boxes_with_position_options_for_layout`].
    RelayoutBoxesWithPositionOptions,
    /// The box takes `marks`.
    MarkBox {
        target: super::tree_update_marks::MarkedBox,
        marks: super::tree_update_marks::FfiBoxMarks,
    },
    /// The DOM node `node` names, or the document for `None`, was marked for the next layout tree build to rebuild,
    /// which its box takes as [`LayoutNodeArena::apply_layout_tree_update_mark`] says.
    ApplyLayoutTreeUpdateMark {
        node: Option<StyleNodeID>,
        mark: super::tree_update_marks::FfiLayoutTreeUpdateMark,
    },
    RecordPartialRelayoutEscape,
    /// https://drafts.csswg.org/css-anchor-position-1/#record-the-last-successful-position-option
    RecordLastSuccessfulPositionOptions,
    /// https://drafts.csswg.org/css-sizing-4/#last-remembered
    RecordLastRememberedSizes {
        skips_rows_enrolled_since_last_time: bool,
    },
    /// A rendering update whose style update flies began, so the rows that enroll to remember their size from now on
    /// enroll beside it.
    ForgetRowsEnrolledToRememberTheirSize,
    /// The DOM node identified by `old` took `new`. Its rows, and those of the pseudo-elements `generated_for` lists,
    /// take the new identity along with their bindings, and the old one leaves every row carrying it. The host clears the
    /// layout tree update marks the new one's previous holder left as it queues the change.
    StyleNodeChanged {
        old: StyleNodeID,
        new: Option<StyleNodeID>,
        generated_for: SmallVec<[u8; 4]>,
    },
    /// The elements registered under one anchor name in one tree scope, in tree order. The scope is named by the
    /// identity of its shadow host, or none for the document tree; no element forgets the name.
    SetAnchorNameElements {
        scope_host: Option<StyleNodeID>,
        anchor_name: usize,
        elements: Box<[StyleNodeID]>,
    },
    SetImplicitAnchorElement {
        element: StyleNodeID,
        anchor: Option<StyleNodeID>,
    },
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
    SetDocumentIsDecodedSvg(bool),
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
    /// The row takes the style record `record`, whose payloads `payloads` holds. Where the move changes what layout reads
    /// of the row's style, the sizes the row and its ancestors cached are measured again.
    SetNodeStyle {
        node: NodeSlotId,
        record: u64,
        payloads: Option<super::node_data::LayoutStyleRef>,
    },
    /// The style record of the box the node `style_node` is bound to, or of the box of its pseudo-element
    /// `generated_for`, stays readable once the node has left the document.
    PinBoundBoxStyleRecordForDetachment {
        style_node: StyleNodeID,
        generated_for: u8,
    },
    /// The host's readers of the row hold the style record `record` until the host releases it or the row is freed.
    PinNodeStyleRecordForHost {
        node: NodeSlotId,
        record: u64,
    },
    /// The host's readers of the row let go of the style record they held.
    ReleaseNodeStyleRecordPinForHost {
        node: NodeSlotId,
    },
    /// How the host learns what boxes a DOM node has, or none.
    SetBoxPresenceHost(Option<super::layout_node_arena::BoxPresenceHost>),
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
            | Self::ForgetRowsEnrolledToRememberTheirSize
            | Self::ForceParallelLayout
            | Self::VerifyReusedLayouts => RowWrite::None,
            Self::StyleNodeChanged { .. } => RowWrite::Identities,
            Self::SetNodeFlag { flag, .. } if *flag as u32 & NodeFlag::IDENTITY != 0 => RowWrite::Identities,
            Self::SetNodeStyle { .. } => RowWrite::NamedStyles,
            Self::SetNeedsLayoutUpdate { .. }
            | Self::RelayoutElementAfterStyleChange { .. }
            | Self::SetNeedsFullLayoutTreeUpdate
            | Self::RelayoutUsersOfFontLists { .. }
            | Self::RelayoutBoxesWithPositionOptions
            | Self::MarkBox { .. }
            | Self::ApplyLayoutTreeUpdateMark { .. }
            | Self::RecordPartialRelayoutEscape
            | Self::SetAnchorNameElements { .. }
            | Self::SetImplicitAnchorElement { .. }
            | Self::SetElementScrollOffset { .. }
            | Self::SetWritingSuggestion(_)
            | Self::SetPseudoElementScrollOffset { .. }
            | Self::SetIdentityInFocusedTextControl { .. }
            | Self::SvgAttributeFacts { .. }
            | Self::MathAttributeFacts { .. }
            | Self::SvgStyleReferences { .. }
            | Self::CssBoxMaskLayerReferences { .. }
            | Self::PseudoElementClipPathReferences { .. }
            | Self::SetDocumentIsDecodedSvg(_)
            | Self::SetNodeFlag { .. }
            | Self::HandOverOwnedProvider { .. }
            | Self::SetOwnedImageNaturalSize { .. }
            | Self::RestampTableSpans { .. }
            | Self::RestampFrameSetLayout { .. }
            | Self::SetNodeNeedsCompositorAnimationFrame { .. }
            | Self::PinBoundBoxStyleRecordForDetachment { .. }
            | Self::PinNodeStyleRecordForHost { .. }
            | Self::ReleaseNodeStyleRecordPinForHost { .. }
            | Self::SetBoxPresenceHost(_)
            | Self::BeginLayoutTrace { .. }
            | Self::NameLayoutTraceOwners(_)
            | Self::CounterStyles { .. } => RowWrite::Rows,
        }
    }

    /// Whether the change may move a fact the host knows of the render state (see
    /// [`crate::render_state::StateFacts`]). Noting which nodes sit in a focused text control, pinning a row's style
    /// record and tracing the layout never do.
    pub(crate) fn may_move_facts(&self) -> bool {
        match self {
            Self::MarkBox { marks, .. } => marks.may_lay_out(),
            Self::SetIdentityInFocusedTextControl { .. }
            | Self::InvalidateSearchableText
            | Self::RecordLastSuccessfulPositionOptions
            | Self::RecordLastRememberedSizes { .. }
            | Self::ForgetRowsEnrolledToRememberTheirSize
            | Self::PinBoundBoxStyleRecordForDetachment { .. }
            | Self::PinNodeStyleRecordForHost { .. }
            | Self::ReleaseNodeStyleRecordPinForHost { .. }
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
            Self::RelayoutBoxesWithPositionOptions => arena.mark_boxes_with_position_options_for_layout(),
            Self::MarkBox { target, marks } => marks.apply(arena, target),
            Self::ApplyLayoutTreeUpdateMark { node, mark } => arena.apply_layout_tree_update_mark(node, mark),
            Self::RecordPartialRelayoutEscape => arena.record_partial_relayout_escape(),
            Self::RecordLastSuccessfulPositionOptions => arena.record_last_successful_position_options(),
            Self::RecordLastRememberedSizes {
                skips_rows_enrolled_since_last_time,
            } => arena.record_last_remembered_sizes(skips_rows_enrolled_since_last_time),
            Self::ForgetRowsEnrolledToRememberTheirSize => arena.forget_rows_enrolled_to_remember_their_size(),
            Self::StyleNodeChanged {
                old,
                new,
                generated_for,
            } => {
                if let Some(new) = new {
                    arena.move_bound_rows_to_style_node(old, new);
                    for generated_for in generated_for {
                        arena.move_bound_pseudo_element_rows_to_style_node(old, generated_for, new);
                    }
                }
                arena.forget_style_node(old);
            }
            Self::SetAnchorNameElements {
                scope_host,
                anchor_name,
                elements,
            } => arena.set_anchor_name_elements(scope_host, anchor_name, elements.iter().copied()),
            Self::SetImplicitAnchorElement { element, anchor } => arena.set_implicit_anchor_element(element, anchor),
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
            Self::SetDocumentIsDecodedSvg(is_decoded_svg) => arena.set_document_is_decoded_svg(is_decoded_svg),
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
            Self::SetNodeStyle { node, record, payloads } => {
                let previous_record = arena.slot_is_live(node).then(|| arena.node_style_record(node));
                if arena.slot_is_live(node) && arena.node_style_record_is_derived(node) {
                    arena.install_style_record_in_place_of_derived_style(node, record, payloads);
                } else {
                    let previous_payloads = arena.slot_is_live(node).then(|| arena.data(node).style.get());
                    arena.install_style_record(node, record, payloads, previous_payloads);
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
            Self::PinBoundBoxStyleRecordForDetachment {
                style_node,
                generated_for,
            } => {
                let row = if generated_for == 0 {
                    arena.bound_row(style_node)
                } else {
                    arena.bound_pseudo_element_row(style_node, generated_for)
                };
                if !row.is_invalid() {
                    arena.pin_style_record_for_detachment(row);
                }
            }
            Self::PinNodeStyleRecordForHost { node, record } => arena.pin_node_style_record_for_host(node, record),
            Self::ReleaseNodeStyleRecordPinForHost { node } => arena.release_node_style_record_pin_for_host(node),
            Self::SetBoxPresenceHost(host) => arena.set_box_presence_host(host),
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
    /// The row takes the derived style record `record` its layout node made.
    AdoptDerivedNodeStyle { node: NodeSlotId, record: u64 },
    /// The anonymous rows below the row inherit its style again.
    ReinheritAnonymousDescendants { node: NodeSlotId },
    /// The anonymous boxes that give the text of a `display: contents` element its style take it again.
    ReinheritDisplayContentsText { element: StyleNodeID },
    /// Each `::first-letter` box whose element containing the letter took another style takes its style again.
    RefreshFirstLetterStyles,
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
            Self::AdoptDerivedNodeStyle { node, record } => {
                let derived = arena.with_style_engine(|engine| {
                    crate::css::style::layout_style::DerivedStyleRecord::pin(engine, record)
                });
                arena.apply_reinherited_style_record(host_calls, node, derived);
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
            Self::RefreshFirstLetterStyles => {
                arena.refresh_first_letter_styles(host_calls);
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

#[unsafe(no_mangle)]
pub extern "C" fn render_state_relayout_element_after_style_change(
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

/// Detaches what is left of the boxes of the `count` nodes `style_nodes` names as they leave the document (see
/// [`super::tree_builder::detach_remaining_rows_for_removal`]), as a write queued for the render state: the host pays what it owes
/// once the job that applies it is done. An identity of 0 names no node.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_detach_remaining_rows_for_removal(host: &DocumentHost, style_nodes: ak::Span<'_, u32>) {
    let style_nodes = style_nodes.as_slice();
    if style_nodes.is_empty() {
        return;
    }
    host.queue_change(ArenaChange::DetachForRemoval(style_nodes.into()));
}

/// Marks for layout every box whose text renders in one of the font cascades of `font_lists`, which loads filled faces
/// into in place.
pub(crate) fn relayout_users_of_font_lists(host: &DocumentHost, font_lists: Box<[u64]>) {
    queue(host, LayoutChange::RelayoutUsersOfFontLists { font_lists });
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_needs_full_layout_tree_update(host: &DocumentHost) {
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

#[unsafe(no_mangle)]
pub extern "C" fn render_state_record_partial_relayout_escape(host: &DocumentHost) {
    queue(host, LayoutChange::RecordPartialRelayoutEscape);
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_relayout_position_options_after_scroll(host: &DocumentHost) {
    relayout_position_options_after_scroll(host);
}

/// Marks the boxes laid out with position options for relayout where the host scrolled a box since the last layout
/// update. A scroll leaves layout up to date until then, or until a geometry read, as hit testing and painting clamp
/// scroll offsets after the layout they read.
pub(super) fn relayout_position_options_after_scroll(host: &DocumentHost) {
    if !host.take_scrolled_since_layout_update()
        || host
            .known_arena_facts()
            .is_some_and(|facts| !facts.may_have_position_options)
    {
        return;
    }
    queue(host, LayoutChange::RelayoutBoxesWithPositionOptions);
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
    // NB: The arena's known facts can predate the build of this rendering update, which may have enrolled the first
    //     element with auto in contain-intrinsic-size, so the arena tells whether there is anything to record.
    queue(
        host,
        LayoutChange::RecordLastRememberedSizes {
            skips_rows_enrolled_since_last_time,
        },
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_style_node_changed(
    host: &DocumentHost,
    old: u32,
    new: u32,
    generated_for: ak::Span<'_, u8>,
) {
    style_node_changed(
        host,
        StyleNodeID::from_raw(old),
        StyleNodeID::from_raw(new),
        generated_for.as_slice(),
    );
}

pub(crate) fn style_node_changed(
    host: &DocumentHost,
    old: Option<StyleNodeID>,
    new: Option<StyleNodeID>,
    generated_for: &[u8],
) {
    // A node getting its first identity has no bound rows to move or old identity to forget.
    // The new identity can still have marks left by a previous holder.
    if let Some(old) = old {
        queue(
            host,
            LayoutChange::StyleNodeChanged {
                old,
                new,
                generated_for: SmallVec::from_slice(generated_for),
            },
        );
    }
    if let Some(new) = new {
        host.write_marks(super::tree_update_marks::LayoutTreeUpdateMarkWrite::Clear(new));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_anchor_name_elements(
    host: &DocumentHost,
    scope_host: u32,
    anchor_name: usize,
    elements: ak::Span<'_, u32>,
) {
    let change = LayoutChange::SetAnchorNameElements {
        scope_host: StyleNodeID::from_raw(scope_host),
        anchor_name,
        elements: elements
            .as_slice()
            .iter()
            .copied()
            .filter_map(StyleNodeID::from_raw)
            .collect(),
    };
    queue(host, change);
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_implicit_anchor_element(host: &DocumentHost, element: u32, anchor: u32) {
    if let Some(element) = StyleNodeID::from_raw(element) {
        queue(
            host,
            LayoutChange::SetImplicitAnchorElement {
                element,
                anchor: StyleNodeID::from_raw(anchor),
            },
        );
    }
}

pub(crate) fn set_element_scroll_offset(host: &DocumentHost, element: StyleNodeID, offset: CssPixelPoint) {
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

#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_pseudo_element_scroll_offset(
    host: &DocumentHost,
    generator: u32,
    generated_for: u8,
    offset: FfiCssPixelPoint,
) {
    let Some(generator) = StyleNodeID::from_raw(generator) else {
        return;
    };
    let change = LayoutChange::SetPseudoElementScrollOffset {
        generator,
        generated_for,
        offset: offset.into(),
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

/// Publishes only the resources a graphics element's style names, leaving what its attributes parse to alone. Style
/// records are replaced far more often than an SVG attribute changes, and parsing every presentation attribute again
/// to carry four names would make every style change pay for it.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_svg_style_references(
    host: &DocumentHost,
    element: u32,
    mask: u32,
    clip_path: u32,
    fill: u32,
    stroke: u32,
) {
    let Some(element) = StyleNodeID::from_raw(element) else {
        return;
    };
    set_svg_style_references(host, element, [mask, clip_path, fill, stroke, 0, 0, 0]);
    // SAFETY: The host calls this on the main thread, for a live element.
    let references = unsafe { crate::svg::style_references::css_box_mask_layer_reference_atoms(host, element) };
    set_css_box_mask_layer_references(host, element, references);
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
#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_pseudo_element_clip_path_references(
    host: &DocumentHost,
    element: u32,
    before: u32,
    after: u32,
) {
    let Some(element) = StyleNodeID::from_raw(element) else {
        return;
    };
    let change = LayoutChange::PseudoElementClipPathReferences {
        element,
        references: [before, after],
    };
    queue(host, change);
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

#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_document_is_decoded_svg(host: &DocumentHost, is_decoded_svg: bool) {
    queue(host, LayoutChange::SetDocumentIsDecodedSvg(is_decoded_svg));
}

#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_node_flag(host: &DocumentHost, node: NodeSlotId, flag: NodeFlag, value: bool) {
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

#[unsafe(no_mangle)]
pub extern "C" fn render_state_restamp_table_spans(host: &DocumentHost, node: NodeSlotId) {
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
            .destroy_shells_and_invoke_callbacks(&crate::stage::MainThread::for_test());
        LayoutChange::SetNeedsLayoutUpdate { node: freed }
            .apply_owing(&mut arena)
            .pay(&crate::stage::MainThread::for_test());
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
            .pay(&crate::stage::MainThread::for_test());
        assert!(arena.node_needs_layout_update(node));
        arena
            .free_subtree(node)
            .destroy_shells_and_invoke_callbacks(&crate::stage::MainThread::for_test());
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
        written.host_work.pay(&crate::stage::MainThread::for_test());
        let written = LayoutWrite::DropSubtree { root: parent }.apply(&mut arena);
        assert!(!written.was_attached);
        written.host_work.pay(&crate::stage::MainThread::for_test());
        assert_eq!(arena.live_slot_count(), 0);
    }
}
