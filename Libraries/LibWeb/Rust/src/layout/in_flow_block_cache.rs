/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reuse of an in-flow block-level child of a block formatting context whose subtree did not change, moved to where
//! the flow now puts it. A block container that does not establish a formatting context is laid out inside its
//! parent's run, so the formatting context run cache cannot see it. Its contents collapse their margins in a margin
//! state of their own, so reuse collapses what they left there with the margins before the box again, as the flow does
//! after laying them out. A block with its own formatting context can also reuse its placement, but none of its
//! interior margins collapse with those of the parent flow.

use super::*;

/// Everything a block container hands each block-level child it lays out, apart from the flow position, the margins
/// before the child, the outside marker line and the floats. A container works it out once for each walk over its
/// children, and the layout kept of a child stands only while its container hands it the same. A reused child keeps
/// the placement its box committed, so what placing it reads of the container is here too.
///
/// NB: Reuse is exact only while this covers every read the layout of a child makes of its container and of the run.
///     A new such read must be added here.
#[derive(Clone, PartialEq)]
pub(super) struct ContainerKey {
    pub(super) child_space: block_formatting_context::ChildSpace,
    pub(super) containing_block_inline_size: CssPixels,
    /// What a table cell that the container is, or is an anonymous box in, has a child resolve percentages against.
    pub(super) table_cell_basis: Option<block_formatting_context::TableCellBasis>,
    pub(super) is_right_to_left: bool,
    pub(super) text_align: u8,
    pub(super) justify_items: (u8, u8),
    pub(super) run_root: Node,
    pub(super) treat_block_axis_percentage_insets_as_auto_beyond_root: bool,
    pub(super) initial_containing_block_size: (CssPixels, CssPixels),
    pub(super) document_in_quirks_mode: bool,
    pub(super) document_in_limited_quirks_mode: bool,
    pub(super) frame: geometry::Frame,
    /// What the percentage insets of a relatively positioned child resolve against in the block axis, where that is
    /// definite.
    pub(super) percentage_block_inset_basis: Option<CssPixels>,
    /// Whether the container lays its contents out against its own block size, which keeps a child from holding its
    /// place in the flow.
    pub(super) lays_out_content_against_its_own_block_size: bool,
    /// Which block margins of a child stretch-fit sizing keeps (see
    /// [`sizing_context::containing_block_keeps_stretch_fit_block_margins`]).
    pub(super) keeps_stretch_fit_block_margins: (bool, bool),
}

impl ContainerKey {
    pub(super) fn new(
        run: &FormattingContextRun<'_>,
        container: &block_formatting_context::BlockContainer,
        child_space: block_formatting_context::ChildSpace,
        table_cell_basis: Option<block_formatting_context::TableCellBasis>,
        lays_out_content_against_its_own_block_size: bool,
    ) -> Self {
        let container_style = StyleValues::for_node(&run.pass, container.node);
        Self {
            containing_block_inline_size: container.cells.content_inline_size,
            table_cell_basis,
            is_right_to_left: container_style.direction() == direction::RTL,
            text_align: container_style.text_align(),
            justify_items: (
                container_style.justify_items(),
                container_style.justify_items_overflow(),
            ),
            run_root: run.box_,
            treat_block_axis_percentage_insets_as_auto_beyond_root: run
                .treat_block_axis_percentage_insets_as_auto_beyond_root,
            initial_containing_block_size: (
                run.pass.initial_containing_block_inline_size,
                run.pass.initial_containing_block_block_size,
            ),
            document_in_quirks_mode: run.pass.document_in_quirks_mode,
            document_in_limited_quirks_mode: run.pass.document_in_limited_quirks_mode,
            frame: run.pass.frame,
            percentage_block_inset_basis: container
                .percentage_block_insets_have_definite_basis
                .then_some(container.cells.content_block_size),
            lays_out_content_against_its_own_block_size,
            keeps_stretch_fit_block_margins: sizing_context::containing_block_keeps_stretch_fit_block_margins(
                &run.pass,
                container.node,
                child_space.constraints.inline_basis(),
            ),
            child_space,
        }
    }
}

/// The key of the layout of a child: the stamp its container's walk keeps its children's layouts under, and what the
/// flow before the child hands it.
#[derive(Clone)]
pub(super) struct InFlowBlockKey {
    /// The stamp of the key of the walk of the container over its children (see [`InFlowBlockCacheStore::stamp_for`]).
    pub(super) container_stamp: u32,
    pub(super) incoming_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
    /// Whether the margins of the contents that collapse with the block-start margin of the box leave out the quirky
    /// ones, as those collapsing into the block start of a quirks-mode body or table cell do.
    pub(super) contents_ignore_quirky_margins: bool,
}

#[derive(Clone)]
pub(super) struct FloatsReadByContents {
    pub(super) margins_before_box: block_formatting_context::CollapsedMargins,
    pub(super) stored_in_open_top_margin_group: bool,
    /// Whether the contents read floats before their top margins settled, so that the margins before the box decide
    /// where they read them.
    pub(super) read_before_top_margins_settled: bool,
    pub(super) read_start_from_border_box: Option<CssPixels>,
    pub(super) floats_in_reach: smallvec::SmallVec<[block_formatting_context::FloatInReach; 2]>,
}

/// What the flow of a block container keeps of a block-level child it laid out and placed: enough to place the child
/// again without laying it out, while nothing in its subtree changed, its container hands it the same, and its box
/// still shows the fragment that layout placed. The fragment, its placement and the block-axis sizes come from the
/// link the box committed. Positions are not kept: placing the child again works them out from the flow with the
/// functions that place a child laid out.
#[derive(Clone)]
#[repr(align(64))]
pub(super) struct FlowMemo {
    /// The fragment the layout placed.
    pub(super) fragment_identity: u64,
    /// Shared, so that placing the child again copies the memo without an allocation.
    rare: Option<std::sync::Arc<RareFlowMemo>>,
    fragment_cache_epoch: u32,
    pub(super) container_stamp: u32,
    /// The inline offset of the child's content box in its containing block.
    pub(super) content_inline_offset: CssPixels,
    /// The first, last and inline-alignment baselines the child gives its container, from the block-start edge of its
    /// content box, where the flags say it has them.
    baselines_from_content_top: [CssPixels; 3],
    /// What the contents left in their margin state, where no quirky margin is among them: the largest positive and
    /// the most negative of the margins since the last reset, and of those of the top margin group. The flags hold the
    /// rest.
    contents_margins: [CssPixels; 4],
    // Even when no float reached the contents, a float placed later could. Keep
    // the start of the affected area here, with the actual floats out of line.
    float_read_start_from_border_box: CssPixels,
    // The top byte holds the slot generation, leaving room for another full length in this cache line.
    flags_and_generation: u32,
}

const _: () = assert!(size_of::<FlowMemo>() == 64);

/// What few memos need.
#[derive(Clone, Default)]
struct RareFlowMemo {
    incoming_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
    outgoing_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
    /// What the contents left in their margin state, where the compact form does not hold it.
    contents_margins: Option<block_formatting_context::BlockMarginState>,
    margins_before_box: block_formatting_context::CollapsedMargins,
    floats_in_reach: smallvec::SmallVec<[block_formatting_context::FloatInReach; 2]>,
    /// The floats the child's contents placed, relative to the child's content box.
    floats_placed: Vec<block_formatting_context::PlacedFloat>,
    /// The mirror shifts of the first and last baselines, where the lines that give them are mirrored.
    baseline_mirror_shifts: Option<(CssPixels, CssPixels, CssPixels)>,
}

impl RareFlowMemo {
    fn into_shared(self) -> Option<std::sync::Arc<Self>> {
        let is_needed = self.incoming_outside_marker_line.is_some()
            || self.outgoing_outside_marker_line.is_some()
            || self.contents_margins.is_some()
            || self.margins_before_box != Default::default()
            || !self.floats_in_reach.is_empty()
            || !self.floats_placed.is_empty()
            || self.baseline_mirror_shifts.is_some();
        is_needed.then(|| std::sync::Arc::new(self))
    }
}

impl crate::heap_size::HeapSize for RareFlowMemo {
    fn heap_size(&self, _: &mut crate::heap_size::HeapSizer) -> usize {
        crate::heap_size::vec_bytes(&self.floats_placed) + crate::heap_size::small_vec_bytes(&self.floats_in_reach)
    }
}

impl crate::heap_size::HeapSize for FlowMemo {
    fn heap_size(&self, sizer: &mut crate::heap_size::HeapSizer) -> usize {
        self.rare.as_ref().map_or(0, |rare| sizer.arc(rare))
    }
}

/// The facts a memo keeps as bits.
#[derive(Clone, Copy)]
pub(super) struct FlowMemoFlags(u32);

impl FlowMemoFlags {
    pub(super) const HAS_QUIRKY_BLOCK_START_MARGIN: u32 = 1 << 0;
    pub(super) const HAS_QUIRKY_BLOCK_END_MARGIN: u32 = 1 << 1;
    /// The child clears left or right floats, so it may get clearance where a float is placed on that side.
    pub(super) const CLEARS_LEFT_FLOATS: u32 = 1 << 2;
    pub(super) const CLEARS_RIGHT_FLOATS: u32 = 1 << 3;
    /// The box establishes an independent block formatting context and was placed without floats.
    pub(super) const INDEPENDENT_BLOCK: u32 = 1 << 4;
    /// The container derives its baselines from those of the child.
    pub(super) const GIVES_CONTAINER_BASELINES: u32 = 1 << 5;
    pub(super) const DEPENDS_ON_PERCENTAGE_BLOCK_SIZE: u32 = 1 << 6;
    /// Margins collapse through the child where placing it introduces no clearance.
    pub(super) const COLLAPSES_THROUGH_WITHOUT_CLEARANCE: u32 = 1 << 7;
    const HAS_FIRST_BASELINE: u32 = 1 << 8;
    const HAS_LAST_BASELINE: u32 = 1 << 9;
    const HAS_INLINE_ALIGNMENT_BASELINE: u32 = 1 << 10;
    const CONTENTS_IGNORE_QUIRKY_MARGINS: u32 = 1 << 11;
    /// The contents left their margins in the compact form (see [`block_formatting_context::BlockMarginState::compact`]).
    pub(super) const MARGINS_COMPACT: u32 = 1 << 12;
    pub(super) const MARGINS_CONTINUE_ENCLOSING: u32 = 1 << 13;
    pub(super) const MARGINS_HAVE_TOP_GROUP: u32 = 1 << 14;
    pub(super) const TOP_GROUP_JOINS_ENCLOSING: u32 = 1 << 15;
    pub(super) const TOP_GROUP_OPEN: u32 = 1 << 16;
    pub(super) const TOP_GROUP_PINNED_BY_CLEARANCE: u32 = 1 << 17;
    pub(super) const LAST_CHILD_MARGIN_BOTTOM_COLLAPSED: u32 = 1 << 18;
    pub(super) const MARGINS_IGNORE_QUIRKY: u32 = 1 << 19;
    /// The bits that hold the margin state the contents left.
    const MARGIN_STATE: u32 = ((1 << 20) - 1) & !((1 << 12) - 1);

    const HAS_FLOAT_READ_START: u32 = 1 << 20;
    pub(super) const READ_BEFORE_TOP_MARGINS_SETTLED: u32 = 1 << 21;
    pub(super) const STORED_IN_OPEN_TOP_MARGIN_GROUP: u32 = 1 << 22;
    pub(super) const RELATIVELY_POSITIONED: u32 = 1 << 23;
    const FLOAT_READS: u32 =
        Self::HAS_FLOAT_READ_START | Self::READ_BEFORE_TOP_MARGINS_SETTLED | Self::STORED_IN_OPEN_TOP_MARGIN_GROUP;

    /// The flags with each of `facts` that holds.
    pub(super) fn of(facts: &[(u32, bool)]) -> Self {
        Self(
            facts
                .iter()
                .filter(|(_, holds)| *holds)
                .fold(0, |bits, (fact, _)| bits | fact),
        )
    }

    pub(super) fn holds(self, fact: u32) -> bool {
        self.0 & fact != 0
    }
}

/// What a layout of an in-flow child leaves for a memo of it.
pub(super) struct FlowMemoParts {
    pub(super) key: InFlowBlockKey,
    pub(super) validity: fc_run_cache::FcRunCacheValidity,
    pub(super) fragment_identity: u64,
    /// What placing the child takes of its style, and whether it depends on a percentage block size and margins
    /// collapse through it without clearance.
    pub(super) flags: FlowMemoFlags,
    pub(super) content_inline_offset: CssPixels,
    pub(super) baselines_from_content_top: formatting_context::DerivedBaselines,
    /// None for an independent block, whose contents do not participate in this flow.
    pub(super) margins_left_by_contents: Option<block_formatting_context::BlockMarginState>,
    pub(super) floats_read_by_contents: FloatsReadByContents,
    pub(super) floats_placed_by_contents: Vec<block_formatting_context::PlacedFloat>,
    pub(super) outgoing_outside_marker_line: Option<block_formatting_context::OutsideMarkerLine>,
}

impl FlowMemo {
    const GENERATION_SHIFT: u32 = 24;
    const FLAG_MASK: u32 = (1 << Self::GENERATION_SHIFT) - 1;

    fn flags(&self) -> FlowMemoFlags {
        FlowMemoFlags(self.flags_and_generation & Self::FLAG_MASK)
    }

    pub(super) fn new(parts: FlowMemoParts) -> Self {
        let FlowMemoParts {
            key,
            validity,
            fragment_identity,
            flags,
            content_inline_offset,
            baselines_from_content_top: baselines,
            margins_left_by_contents,
            floats_read_by_contents,
            floats_placed_by_contents,
            outgoing_outside_marker_line,
        } = parts;
        let FloatsReadByContents {
            margins_before_box,
            stored_in_open_top_margin_group,
            read_before_top_margins_settled,
            read_start_from_border_box,
            floats_in_reach,
        } = floats_read_by_contents;
        let mut flags = FlowMemoFlags::of(&[
            (
                FlowMemoFlags::HAS_FLOAT_READ_START,
                read_start_from_border_box.is_some(),
            ),
            (
                FlowMemoFlags::READ_BEFORE_TOP_MARGINS_SETTLED,
                read_before_top_margins_settled,
            ),
            (
                FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP,
                stored_in_open_top_margin_group,
            ),
            (flags.0, true),
            (FlowMemoFlags::HAS_FIRST_BASELINE, baselines.first.is_some()),
            (FlowMemoFlags::HAS_LAST_BASELINE, baselines.last.is_some()),
            (
                FlowMemoFlags::HAS_INLINE_ALIGNMENT_BASELINE,
                baselines.inline_alignment.is_some(),
            ),
            (
                FlowMemoFlags::CONTENTS_IGNORE_QUIRKY_MARGINS,
                key.contents_ignore_quirky_margins,
            ),
        ]);
        let mut contents_margins = [CssPixels::default(); 4];
        let mut rare = RareFlowMemo {
            incoming_outside_marker_line: key.incoming_outside_marker_line,
            // NB: A child that gives its container a first baseline leaves no outside marker line waiting for one.
            outgoing_outside_marker_line: outgoing_outside_marker_line.filter(|_| baselines.first.is_none()),
            contents_margins: None,
            // Once the top margins have settled, reads depend only on the floats in reach.
            margins_before_box: if read_before_top_margins_settled {
                margins_before_box
            } else {
                Default::default()
            },
            floats_in_reach,
            floats_placed: floats_placed_by_contents,
            baseline_mirror_shifts: (baselines.first_mirror_shift != CssPixels::default()
                || baselines.last_mirror_shift != CssPixels::default()
                || baselines.inline_alignment_mirror_shift != CssPixels::default())
            .then_some((
                baselines.first_mirror_shift,
                baselines.last_mirror_shift,
                baselines.inline_alignment_mirror_shift,
            )),
        };
        if let Some(contents) = margins_left_by_contents {
            if let Some((margins, margin_flags)) = contents.compact() {
                contents_margins = margins;
                flags.0 |= margin_flags.0 | FlowMemoFlags::MARGINS_COMPACT;
            } else {
                rare.contents_margins = Some(contents);
            }
        } else {
            flags.0 |= FlowMemoFlags::INDEPENDENT_BLOCK;
        }
        debug_assert_eq!(flags.0 & !Self::FLAG_MASK, 0);
        Self {
            fragment_identity,
            rare: rare.into_shared(),
            fragment_cache_epoch: validity.fragment_cache_epoch,
            container_stamp: key.container_stamp,
            content_inline_offset,
            baselines_from_content_top: [
                baselines.first.unwrap_or_default(),
                baselines.last.unwrap_or_default(),
                baselines.inline_alignment.unwrap_or_default(),
            ],
            contents_margins,
            float_read_start_from_border_box: read_start_from_border_box.unwrap_or_default(),
            flags_and_generation: flags.0 | (u32::from(validity.slot_generation) << Self::GENERATION_SHIFT),
        }
    }

    /// Whether this memo stands for a layout of its child now: nothing in the child's subtree changed since, as
    /// `validity` says, and the layout had `key`.
    pub(super) fn stands_for(&self, validity: fc_run_cache::FcRunCacheValidity, key: &InFlowBlockKey) -> bool {
        self.validity() == validity
            && self.container_stamp == key.container_stamp
            && self.holds(FlowMemoFlags::CONTENTS_IGNORE_QUIRKY_MARGINS) == key.contents_ignore_quirky_margins
            && self.incoming_outside_marker_line() == key.incoming_outside_marker_line
    }

    fn validity(&self) -> fc_run_cache::FcRunCacheValidity {
        fc_run_cache::FcRunCacheValidity {
            slot_generation: (self.flags_and_generation >> Self::GENERATION_SHIFT) as u8,
            fragment_cache_epoch: self.fragment_cache_epoch,
        }
    }

    /// This memo, of a child placed as `fragment_identity` after the margins `margins_before_box`, in an open top margin
    /// group where `in_open_top_margin_group` says so.
    pub(super) fn placed_again(
        mut self,
        fragment_identity: u64,
        margins_before_box: block_formatting_context::CollapsedMargins,
        in_open_top_margin_group: bool,
    ) -> Self {
        self.fragment_identity = fragment_identity;
        if self.holds(FlowMemoFlags::READ_BEFORE_TOP_MARGINS_SETTLED) {
            if let Some(start) = self.float_read_start_after_margins(margins_before_box, in_open_top_margin_group) {
                self.float_read_start_from_border_box = start;
            }
            if in_open_top_margin_group {
                self.flags_and_generation |= FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP;
            } else {
                self.flags_and_generation &= !FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP;
            }
            if self.margins_before_box() != margins_before_box {
                let rare = self.rare.get_or_insert_default();
                std::sync::Arc::make_mut(rare).margins_before_box = margins_before_box;
            }
        }
        self
    }

    pub(super) fn holds(&self, fact: u32) -> bool {
        self.flags().holds(fact)
    }

    fn incoming_outside_marker_line(&self) -> Option<block_formatting_context::OutsideMarkerLine> {
        self.rare.as_ref().and_then(|rare| rare.incoming_outside_marker_line)
    }

    pub(super) fn outgoing_outside_marker_line(&self) -> Option<block_formatting_context::OutsideMarkerLine> {
        self.rare.as_ref().and_then(|rare| rare.outgoing_outside_marker_line)
    }

    pub(super) fn baselines_from_content_top(&self) -> formatting_context::DerivedBaselines {
        let [first, last, inline_alignment] = self.baselines_from_content_top;
        let (first_mirror_shift, last_mirror_shift, inline_alignment_mirror_shift) = self
            .rare
            .as_ref()
            .and_then(|rare| rare.baseline_mirror_shifts)
            .unwrap_or_default();
        formatting_context::DerivedBaselines {
            first: self.holds(FlowMemoFlags::HAS_FIRST_BASELINE).then_some(first),
            last: self.holds(FlowMemoFlags::HAS_LAST_BASELINE).then_some(last),
            inline_alignment: self
                .holds(FlowMemoFlags::HAS_INLINE_ALIGNMENT_BASELINE)
                .then_some(inline_alignment),
            first_mirror_shift,
            last_mirror_shift,
            inline_alignment_mirror_shift,
        }
    }

    /// Skip the interior margins when none joins the block-start margin and the block end resets the flow's margins.
    pub(super) fn adjoining_margins(&self, node: Node) -> Option<block_formatting_context::BlockMarginState> {
        let [_, _, group_positive, group_negative] = self.contents_margins;
        if self.holds(FlowMemoFlags::MARGINS_COMPACT)
            && !self.holds(
                FlowMemoFlags::COLLAPSES_THROUGH_WITHOUT_CLEARANCE | FlowMemoFlags::LAST_CHILD_MARGIN_BOTTOM_COLLAPSED,
            )
            && group_positive == CssPixels::default()
            && group_negative == CssPixels::default()
        {
            return None;
        }
        self.margins_left_by_contents(node)
    }

    /// What the contents of `node`, the child, left in their margin state.
    fn margins_left_by_contents(&self, node: Node) -> Option<block_formatting_context::BlockMarginState> {
        if self.holds(FlowMemoFlags::MARGINS_COMPACT) {
            return Some(block_formatting_context::BlockMarginState::of_compact(
                node,
                self.contents_margins,
                self.flags(),
            ));
        }
        if self.holds(FlowMemoFlags::INDEPENDENT_BLOCK) {
            return None;
        }
        Some(
            self.rare
                .as_ref()
                .and_then(|rare| rare.contents_margins.clone())
                .expect("a non-compact margin state is kept with the rare facts"),
        )
    }

    pub(super) fn float_read_start_from_border_box(&self) -> Option<CssPixels> {
        self.holds(FlowMemoFlags::HAS_FLOAT_READ_START)
            .then_some(self.float_read_start_from_border_box)
    }

    /// Where the contents start to read floats, relative to the border box, or further up, where the box now follows
    /// `margins_before_box`, in an open top margin group where `in_open_top_margin_group` says so. A read before the
    /// margins above the box are settled is further up from the box after smaller margins.
    pub(super) fn float_read_start_after_margins(
        &self,
        margins_before_box: block_formatting_context::CollapsedMargins,
        in_open_top_margin_group: bool,
    ) -> Option<CssPixels> {
        let start = self.float_read_start_from_border_box()?;
        if !self.holds(FlowMemoFlags::READ_BEFORE_TOP_MARGINS_SETTLED) {
            return Some(start);
        }
        // NB: The margins of an open group are not above the contents yet.
        let above_contents = |margins, is_open| if is_open { Default::default() } else { margins };
        let kept = above_contents(
            self.margins_before_box(),
            self.holds(FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP),
        );
        Some(start - kept.rise_of_reads_above_box(above_contents(margins_before_box, in_open_top_margin_group)))
    }

    pub(super) fn margins_before_box(&self) -> block_formatting_context::CollapsedMargins {
        self.rare
            .as_ref()
            .map(|rare| rare.margins_before_box)
            .unwrap_or_default()
    }

    pub(super) fn floats_in_reach(&self) -> &[block_formatting_context::FloatInReach] {
        self.rare.as_ref().map_or(&[], |rare| &rare.floats_in_reach)
    }

    /// The floats the child's contents placed, relative to the child's content box.
    pub(super) fn floats_placed_by_contents(&self) -> &[block_formatting_context::PlacedFloat] {
        self.rare.as_ref().map_or(&[], |rare| &rare.floats_placed)
    }

    /// What this memo keeps otherwise than `other`, a memo of `node`, apart from the fragment it placed and what the
    /// contents read of floats, which depends on where the child was placed.
    pub(super) fn differences_from(&self, other: &Self, node: Node) -> Vec<&'static str> {
        [
            ("validity", self.validity() == other.validity()),
            ("stamp", self.container_stamp == other.container_stamp),
            (
                // Margins are compared below. The float reads depend on the placement.
                "flags",
                self.flags().0 & !(FlowMemoFlags::MARGIN_STATE | FlowMemoFlags::FLOAT_READS)
                    == other.flags().0 & !(FlowMemoFlags::MARGIN_STATE | FlowMemoFlags::FLOAT_READS),
            ),
            (
                "inline offset",
                self.content_inline_offset == other.content_inline_offset,
            ),
            (
                "baselines given",
                self.baselines_from_content_top() == other.baselines_from_content_top(),
            ),
            (
                "margins",
                // NB: Whether the contents joined an open top margin group is decided anew where the child is placed.
                self.margins_left_by_contents(node)
                    .map(|margins| margins.joining_no_enclosing_group())
                    == other
                        .margins_left_by_contents(node)
                        .map(|margins| margins.joining_no_enclosing_group()),
            ),
            (
                "floats placed",
                self.floats_placed_by_contents() == other.floats_placed_by_contents(),
            ),
            (
                "incoming marker line",
                self.incoming_outside_marker_line() == other.incoming_outside_marker_line(),
            ),
            (
                "outgoing marker line",
                self.outgoing_outside_marker_line() == other.outgoing_outside_marker_line(),
            ),
        ]
        .into_iter()
        .filter_map(|(what, same)| (!same).then_some(what))
        .collect()
    }
}

/// The memos kept for one slot: the latest one, and the one whose layout the box committed, which a later layout whose
/// result is not committed must not displace, as a table cell lays its children out while its row is measured and
/// after. And where the box is a container, the keys of its latest two walks over its children, the latest first, with
/// the stamps its children's layouts are kept under: a table cell lays its children out against two keys in turn.
///
/// NB: A memo stands for the link its box committed where it placed that link's fragment, so a memo of the committed
///     fragment is only kept where its layout placed the fragment as the link does (see
///     [`InFlowBlockCacheStore::store`]).
#[derive(Clone, Default)]
struct FlowMemoSlot {
    memos: KeptMemos,
    children_keys: Option<Box<ChildrenKeys>>,
}

/// The keys of the latest two walks of a container over its children, with their stamps.
#[derive(Clone)]
struct ChildrenKeys {
    latest: (ContainerKey, u32),
    // Only a container walked with different inputs, such as a table cell, needs a second key.
    previous: Option<Box<(ContainerKey, u32)>>,
}

/// The latest memo kept of a box, and the one whose layout the box committed.
pub(super) type KeptMemos = [Option<Box<FlowMemo>>; 2];

/// Per-document store of the memos of block-level children, surviving across layout passes in the layout stage's
/// scratch.
#[derive(Default)]
pub(crate) struct InFlowBlockCacheStore {
    /// Written in place, while a fork of the arena reads them as they were when it was made.
    entries: super::pass_column::ForkSharedRows<FlowMemoSlot>,
    /// The last stamp given out, which a fork shares, so that no two keys of any containers get the same stamp.
    last_stamp: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl InFlowBlockCacheStore {
    /// The bytes of the slots and of the memos and keys they hold.
    pub(crate) fn heap_size(&self, sizer: &mut crate::heap_size::HeapSizer) -> usize {
        self.entries.heap_size(|slot| {
            slot.children_keys.as_deref().map_or(0, |keys| {
                size_of_val(keys) + keys.previous.as_deref().map_or(0, size_of_val)
            }) + slot
                .memos
                .iter()
                .flatten()
                .map(|memo| size_of::<FlowMemo>() + crate::heap_size::HeapSize::heap_size(&**memo, sizer))
                .sum::<usize>()
        })
    }

    pub(super) fn fork(&self) -> Self {
        Self {
            entries: self.entries.fork(),
            last_stamp: self.last_stamp.clone(),
        }
    }

    pub(super) fn cover_slots(&mut self, slot_count: usize) {
        // NB: A stamp that came round again could match a layout kept under it long ago. So once the stamps ran out,
        //     everything kept goes before they start again, where no fork reads the store.
        if self.last_stamp.load(std::sync::atomic::Ordering::Relaxed) == u32::MAX {
            *self = Self::default();
        }
        self.entries.cover_slots(slot_count);
    }

    /// The stamp the layouts of the children of `container` are kept under, while its walks over them have `key`: the
    /// stamp of one of its latest two walks that had the same key, and a new one otherwise. None once the stamps ran
    /// out, until the store is cleared before the next layout.
    pub(super) fn stamp_for(&self, container: Node, key: ContainerKey) -> Option<u32> {
        let slot = container.slot_index() as usize;
        let kept = self.entries.with_row(slot, |row| {
            let keys = row?.children_keys.as_deref()?;
            std::iter::once(&keys.latest)
                .chain(keys.previous.as_deref())
                .enumerate()
                .find_map(|(index, (kept, stamp))| (*kept == key).then_some((index, *stamp)))
        });
        let stamp = match kept {
            Some((0, stamp)) => return Some(stamp),
            Some((_, stamp)) => stamp,
            None => {
                self.last_stamp
                    .fetch_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |last| last.checked_add(1),
                    )
                    .ok()?
                    + 1
            }
        };
        self.entries.with_row_mut(slot, |row| {
            let latest = (key, stamp);
            let Some(keys) = &mut row.children_keys else {
                row.children_keys = Some(Box::new(ChildrenKeys { latest, previous: None }));
                return;
            };

            // Whether we found a stamp or issued one, the former latest key now comes second.
            let previous = std::mem::replace(&mut keys.latest, latest);
            match &mut keys.previous {
                Some(older) => **older = previous,
                empty => *empty = Some(Box::new(previous)),
            }
        });
        Some(stamp)
    }

    /// Use the latest memo only to group siblings for speculative layout. Reusing the layout
    /// itself also requires matching the container inputs.
    pub(super) fn laid_out_in_parent_flow(
        &self,
        slot: u32,
        validity: fc_run_cache::FcRunCacheValidity,
    ) -> Option<bool> {
        self.entries.with_row(slot as usize, |row| {
            let memo = row?.memos[0].as_deref()?;
            (memo.validity() == validity).then(|| !memo.holds(FlowMemoFlags::INDEPENDENT_BLOCK))
        })
    }

    /// The memo kept of the box in `slot` for which `stands` holds and that placed the fragment `fragment_identity`,
    /// which the box committed.
    pub(super) fn with_memo_shown_by<R>(
        &self,
        slot: u32,
        fragment_identity: u64,
        stands: impl Fn(&FlowMemo) -> bool,
        read: impl FnOnce(&FlowMemo) -> Option<R>,
    ) -> Option<R> {
        self.entries.with_row(slot as usize, |row| {
            row?.memos
                .iter()
                .flatten()
                .find(|memo| memo.fragment_identity == fragment_identity && stands(memo))
                .and_then(|memo| read(memo))
        })
    }

    /// Keeps `memo` as the latest memo of the box in `slot`, keeping the memo of the fragment the box committed,
    /// `committed_identity`.
    ///
    /// NB: A layout that placed the committed fragment otherwise than the link the box committed keeps no memo of it,
    ///     and must drop those kept with [`Self::remove_entry`] instead: the box may commit its placement next.
    pub(super) fn store(&self, slot: u32, memo: FlowMemo, committed_identity: Option<u64>) {
        self.entries.with_row_mut(slot as usize, |row| {
            let [latest, committed] = &mut row.memos;
            let is_shown = |memo: &Option<Box<FlowMemo>>| {
                memo.as_ref()
                    .is_some_and(|memo| Some(memo.fragment_identity) == committed_identity)
            };
            if is_shown(latest) {
                *committed = latest.take();
            } else if !is_shown(committed) {
                *committed = None;
            }
            match latest.as_deref_mut() {
                Some(latest) => *latest = memo,
                None => *latest = Some(Box::new(memo)),
            }
        });
    }

    /// The memos kept of the box in `slot`.
    pub(super) fn kept_memos(&self, slot: u32) -> KeptMemos {
        self.entries.with_row(slot as usize, |row| {
            row.map(|row| row.memos.clone()).unwrap_or_default()
        })
    }

    /// Keeps `memos` as the memos of the box in `slot`.
    pub(super) fn put_back_memos(&self, slot: u32, memos: KeptMemos) {
        self.entries.with_row_mut(slot as usize, |row| row.memos = memos);
    }

    /// Drops the keys of the walks of the box in `slot` over its children, which it no longer has as block-level
    /// children.
    pub(super) fn forget_children_key(&self, slot: u32) {
        self.entries.write_row_where(
            slot as usize,
            |row| row.children_keys.is_some(),
            |row| row.children_keys = None,
        );
    }

    /// Drops the memos kept of the box in `slot`. The keys of its walks over its children stay: a change below it hands
    /// them the same.
    pub(crate) fn remove_entry(&self, slot: u32) {
        self.entries.write_row_where(
            slot as usize,
            |row| row.memos.iter().any(Option::is_some),
            |row| row.memos = KeptMemos::default(),
        );
    }

    /// Drops all the store keeps of the box in `slot`, which left its committed subtree or the arena.
    pub(crate) fn remove_slot(&mut self, slot: u32) {
        self.entries.reset_row_where(slot as usize, |row| {
            row.memos.iter().any(Option::is_some) || row.children_keys.is_some()
        });
    }
}
