/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use smallvec::{SmallVec, smallvec};

const MAXIMUM_BALANCING_ROUNDS: usize = 16;
const MAXIMUM_EARLY_BREAK_ATTEMPTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FragmentationStep {
    LayOut,
    Stop,
}

struct ColumnLayout {
    outcome: fragmentation::FragmentainerOutcome,
    consumed_block_size: CssPixels,
    baselines: formatting_context::DerivedBaselines,
    root_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
    contents: Option<fragment_tree::RunContents>,
}

#[derive(Clone, Copy)]
enum ColumnExtent {
    BlockSize(CssPixels),
    UntilForcedBreak,
    AllRemainingContent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnLayoutUse {
    ContentMeasurement,
    BalancingProbe,
    ContainerContent,
}

/// What the layout of a block-level box hands back to the loop over its parent's children, as the box stands once it is
/// placed.
struct BlockLevelBoxOutcome {
    /// The offset of the content box in the containing block, or the origin while the box is not placed.
    content_offset: FfiCssPixelPoint,
    is_placed: bool,
    /// The sizes and box sides of the box, in the frame of its containing block.
    cells: used_values::RootInputCells,
    /// The baselines of the contents of the box, relative to its content box.
    content_baselines: DerivedBaselines,
    collapses_through: bool,
    is_invisible_for_line_clamp: bool,
    can_break_inside: bool,
    broken_inside: Option<BrokenInside>,
    /// The baselines the box gives its containing block, relative to the containing block's content box.
    baselines_in_containing_block: DerivedBaselines,
    /// The block end of the margin box in the containing block, where the layout of the box found it.
    margin_box_block_end: Option<CssPixels>,
    /// For a box with clearance that margins collapse through: the collapsed margin between the clearance and the
    /// box. The margins of the box collapse with those after it from that far before its block end, rather than from
    /// its block end.
    collapsed_margin_after_clearance: Option<CssPixels>,
    /// A rendered legend, which its fieldset places once it knows the fieldset's block-start border. Boxed, as the
    /// outcome of every block-level box carries it through deeply nested layout.
    deferred_legend: Option<Box<DeferredLegend>>,
}

/// A rendered legend laid out in its fieldset's flow, which the fieldset places later: where the flow would put the
/// legend's content box, and what placing it takes.
struct DeferredLegend {
    flow_position: geometry::LogicalOffset,
    placed_child: formatting_context::PlacedChild,
    fragment_arrival: Option<fragment_tree::RunRootFragment>,
}

impl BlockLevelBoxOutcome {
    fn content_block_size(&self) -> CssPixels {
        self.cells.content_block_size
    }

    fn border_box_bottom(&self) -> CssPixels {
        self.cells.border_box_bottom(self.cells.uses_collapsing_borders_model)
    }

    fn border_box_block_size(&self) -> CssPixels {
        self.cells
            .border_box_block_size(self.cells.uses_collapsing_borders_model)
    }

    fn margin_bottom(&self) -> CssPixels {
        self.cells.margin_bottom
    }

    fn border_box_block_end(&self) -> CssPixels {
        self.content_offset.y + self.content_block_size() + self.border_box_bottom()
    }
}

/// A block-level box that continues in the next fragmentainer.
struct BrokenInside {
    token: std::rc::Rc<fragmentation::BlockBreakToken>,
    /// The block end of the content of the box, relative to its content box.
    block_end_of_content: CssPixels,
}

/// What a block-level box that interrupts the lines of inline content takes from them: the line box it shows on, if
/// any, and the offset the relative positioning of the fragmented inline boxes it interrupts gives its fragment.
#[derive(Clone, Copy)]
pub(crate) struct InterruptedInlineContent {
    line: Option<used_values::LineBoxFragmentCoordinate>,
    offset_from_relatively_positioned_inline_ancestors: FfiCssPixelPoint,
}

/// What the place of a block-level box of a flow depends on before the box is laid out.
#[derive(Clone, Copy)]
pub(crate) struct BlockLevelBoxInFlow<'input> {
    pub(crate) block_start_margin: CssPixels,
    pub(crate) containing_block_inline_size: CssPixels,
    /// What the box is laid out with.
    pub(crate) input: &'input LayoutInput,
}

/// A block container whose children a block formatting context lays out, with the cells the container is laid out with.
#[derive(Clone, Copy)]
pub(crate) struct BlockContainer {
    pub(crate) node: Node,
    pub(crate) cells: used_values::RootInputCells,
    /// Whether the block-axis percentage insets of the boxes laid out in the container resolve against a definite
    /// block size.
    pub(crate) percentage_block_insets_have_definite_basis: bool,
}

impl BlockContainer {
    /// The run's root, laid out with `root_cells`, as the block container of the boxes laid out in it.
    pub(crate) fn root_of(run: &FormattingContextRun<'_>, root_cells: used_values::RootInputCells) -> Self {
        Self {
            node: run.box_,
            cells: root_cells,
            percentage_block_insets_have_definite_basis: run
                .percentage_block_insets_of_root_children_have_definite_basis(&root_cells),
        }
    }

    /// `node`, laid out with `cells` in `containing_block`, as the block container of the boxes laid out in it.
    fn laid_out_in(
        pass: &LayoutPass<'_>,
        node: Node,
        cells: used_values::RootInputCells,
        containing_block: BlockContainer,
    ) -> Self {
        Self {
            node,
            cells,
            percentage_block_insets_have_definite_basis:
                formatting_context::percentage_block_insets_have_definite_basis_in(
                    pass,
                    node,
                    || cells.has_definite_block_size,
                    containing_block.percentage_block_insets_have_definite_basis,
                ),
        }
    }
}

/// A box as its layout left it, in the cells this flow keeps of it, with the baselines of its contents.
#[derive(Clone, Copy)]
pub(crate) struct LaidOutBox {
    pub(crate) cells: used_values::RootInputCells,
    pub(crate) baselines: DerivedBaselines,
}

impl LaidOutBox {
    fn of_layout(layout: &formatting_context::ChildLayout) -> Self {
        Self {
            cells: layout.cells(),
            baselines: layout.baselines(),
        }
    }
}

/// What the layout of a block-level box the parent flow holds leaves for its outcome.
struct LaidOutBlockLevelBox {
    broken_inside: Option<BrokenInside>,
    has_unbreakable_lines: bool,
    collapses_through: bool,
    /// The box as its layout left it: as a run of its own handed it back, or as this flow laid it out in cells its
    /// layout owns.
    laid_out_box: LaidOutBox,
    /// What this flow decided the box's fragment shows of it.
    fragment_facts: run_state::FragmentFactsDecidedByParent,
    /// The offset of the content box in the containing block, where this flow placed the box.
    content_offset: Option<FfiCssPixelPoint>,
    /// The block end of the margin box in the containing block, where this flow found it.
    margin_box_block_end: Option<CssPixels>,
    /// See [`BlockLevelBoxOutcome::collapsed_margin_after_clearance`].
    collapsed_margin_after_clearance: Option<CssPixels>,
    deferred_legend: Option<Box<DeferredLegend>>,
}

impl LaidOutBlockLevelBox {
    /// A box laid out as `laid_out_box` with `fragment_facts`, which neither broke inside nor let margins collapse
    /// through it, and which this flow did not place.
    fn of_box(laid_out_box: LaidOutBox, fragment_facts: run_state::FragmentFactsDecidedByParent) -> Self {
        Self {
            broken_inside: None,
            has_unbreakable_lines: false,
            collapses_through: false,
            laid_out_box,
            fragment_facts,
            content_offset: None,
            margin_box_block_end: None,
            collapsed_margin_after_clearance: None,
            deferred_legend: None,
        }
    }
}

/// What a flow settled about a block-level box before laying it out.
#[derive(Default)]
struct BlockLevelBoxLayoutPrelude {
    fragment_facts: run_state::FragmentFactsDecidedByParent,
    continuation: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    continuation_inner_size_excess: CssPixels,
    suppresses_fragmentation_inside: bool,
    suppresses_unforced_breaks_inside: bool,
    is_in_flow_candidate: bool,
    discards_block_start_margin: bool,
    introduced_clearance: bool,
    /// Where placing the box introduced clearance, the margins between the clearance and the box: its block-start
    /// margin, collapsed with those of its first children.
    margins_after_clearance: Option<CollapsedMargins>,
    /// The open top margin group before the child adds its block-start margin.
    top_margins_before_child: Option<CollapsedMargins>,
}

/// A block-level box its flow laid out and has yet to place.
struct UnplacedBlockLevelBox {
    child_to_place: formatting_context::PlacedChild,
    /// The offset of the content box in the containing block. A rendered legend waits for its offset instead.
    pending_position: Option<FfiCssPixelPoint>,
    legend_flow_position: Option<geometry::LogicalOffset>,
    fragment_arrival_of_child_with_own_formatting_context: Option<fragment_tree::RunRootFragment>,
    summary_of_children_laid_out_in_this_flow: Option<ChildrenSummary>,
    baselines_of_contents_laid_out_in_this_flow: Option<DerivedBaselines>,
    laid_out_box_handed_back_by_its_run: Option<LaidOutBox>,
    own_top_margin_group_of_contents: Option<TopMarginGroup>,
    depends_on_percentage_block_size: bool,
    /// Whether the run of a box with a formatting context of its own found that the box depends on the block size its
    /// percentages resolve against, which that run reported.
    run_reported_percentage_block_size_dependency: bool,
    /// The block start of the border box in the flow root, where the box has its position.
    border_box_block_start_in_root: Option<CssPixels>,
    has_unbreakable_lines: bool,
    broken_token_of_box: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    fragment_facts: run_state::FragmentFactsDecidedByParent,
    /// Whether placing the box introduced clearance.
    introduced_clearance: bool,
    /// See [`BlockLevelBoxLayoutPrelude::margins_after_clearance`].
    margins_after_clearance: Option<CollapsedMargins>,
}

/// The floats and margins of a block formatting context before finding where lines break changes them.
pub(crate) struct StateBeforeFindingLineBreaks {
    float_count: usize,
    bands: SmallVec<[FloatBand; 4]>,
    lowest_left_margin_edge: Option<CssPixels>,
    lowest_right_margin_edge: Option<CssPixels>,
    margin_state: BlockMarginState,
    deferred_float_sides: u8,
}

/// A float whose contents are laid out, which is yet to be positioned and placed.
pub(crate) struct FloatLaidOutAheadOfItsPosition {
    pub(crate) node: Node,
    placed_float: formatting_context::PlacedChild,
    pub(crate) cells: used_values::RootInputCells,
    laid_out_float_handed_back_by_its_run: Option<LaidOutBox>,
    pub(crate) fragment_arrival: Option<fragment_tree::RunRootFragment>,
}

/// A float's exclusion and layout, before its fragment is placed in the column that keeps it.
pub(crate) struct PositionedFloat {
    pub(crate) laid_out_float: FloatLaidOutAheadOfItsPosition,
    floating_box: FloatingBox,
    content_block_offset: CssPixels,
}

/// A box a block formatting context sizes, in cells the call laying the box out owns: the cells the context lays the
/// box out in, or the cells it sizes a child in ahead of the child's layout.
#[derive(Clone, Copy)]
pub(crate) struct ChildSizedHere<'sized> {
    pub(crate) node: Node,
    sized_in: SizedIn<'sized>,
}

#[derive(Clone, Copy)]
enum SizedIn<'sized> {
    LaidOutHere(&'sized Cell<used_values::RootInputCells>),
    CellsAheadOfItsRun(&'sized Cell<used_values::RootInputCells>),
}

impl<'sized> ChildSizedHere<'sized> {
    /// `node`, laid out in `cells`, which its layout owns.
    pub(crate) fn laid_out_in(node: Node, cells: &'sized Cell<used_values::RootInputCells>) -> Self {
        Self {
            node,
            sized_in: SizedIn::LaidOutHere(cells),
        }
    }

    /// `node`, a child sized in `cells` ahead of its layout, which takes them.
    pub(crate) fn ahead_of_its_run(node: Node, cells: &'sized Cell<used_values::RootInputCells>) -> Self {
        Self {
            node,
            sized_in: SizedIn::CellsAheadOfItsRun(cells),
        }
    }

    /// The cells the box is laid out in, if the context lays it out itself.
    fn cells_laid_out_here(self) -> Option<&'sized Cell<used_values::RootInputCells>> {
        match self.sized_in {
            SizedIn::LaidOutHere(cells) => Some(cells),
            SizedIn::CellsAheadOfItsRun(_) => None,
        }
    }
}

/// What laying out the children of a block container hands back to the layout of the container.
#[derive(Default)]
pub(crate) struct ChildrenSummary {
    pub(crate) baselines: DerivedBaselines,
    /// The lines laid out in the container, where an inline formatting context laid them out.
    pub(crate) lines: Option<used_values::LineData>,
    /// The break token of the container, where the fragmentainer stopped while its children were laid out.
    pub(crate) fragmentainer_stop_token: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    /// Whether the lines of the container are kept together in one fragmentainer.
    pub(crate) lines_are_unbreakable: bool,
    /// The last line laid out in the container.
    pub(crate) last_line: Option<inline_content::LineRecord>,
    /// The last in-flow child whose margins do not collapse through it.
    pub(crate) last_in_flow_child: Option<LastInFlowChild>,
    /// The lowest block end of the border box of a child placed in the container, in the container's content box.
    pub(crate) block_end_of_placed_children: Option<CssPixels>,
    /// Whether the children laid out include the outside marker of the container, which the container places after
    /// them.
    pub(crate) includes_list_item_marker: bool,
    /// The block size of the line box that the outside marker of the container creates, where the children laid out
    /// hold no line box for it.
    pub(crate) outside_marker_line_box_block_size: Option<CssPixels>,
    /// Whether margins do not collapse through one of the children laid out, which keeps them from collapsing through
    /// the container.
    pub(crate) has_child_whose_margins_do_not_collapse_through: bool,
    /// Whether no content of the container closed the top margin group its children collapse into, so the margins
    /// still pending after them collapse through the container's block-start edge.
    pub(crate) pending_margins_collapse_through_block_start: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct LastInFlowChild {
    /// The block end of the child's border box, in the container's content box.
    pub(crate) border_box_block_end: CssPixels,
    pub(crate) margin_bottom: CssPixels,
    /// See [`BlockLevelBoxOutcome::collapsed_margin_after_clearance`].
    pub(crate) collapsed_margin_after_clearance: Option<CssPixels>,
}

/// A child of the run's root that its flow laid out, as the automatic block size of the root reads it.
#[derive(Clone, Copy)]
pub(crate) struct RootFlowChild {
    pub(crate) node: Node,
    /// The block end of the child's border box, in the root's content box.
    pub(crate) border_box_block_end: CssPixels,
    pub(crate) margin_bottom: CssPixels,
    pub(crate) collapses_through: bool,
    pub(crate) is_invisible_for_line_clamp: bool,
    /// See [`BlockLevelBoxOutcome::collapsed_margin_after_clearance`].
    pub(crate) collapsed_margin_after_clearance: Option<CssPixels>,
}

impl RootFlowChild {
    fn of(node: Node, outcome: &BlockLevelBoxOutcome) -> Self {
        Self {
            node,
            border_box_block_end: outcome.border_box_block_end(),
            margin_bottom: outcome.margin_bottom(),
            collapses_through: outcome.collapses_through,
            is_invisible_for_line_clamp: outcome.is_invisible_for_line_clamp,
            collapsed_margin_after_clearance: outcome.collapsed_margin_after_clearance,
        }
    }
}

impl ChildrenSummary {
    fn has_in_flow_content_edge(&self) -> bool {
        self.last_line.is_some() || self.last_in_flow_child.is_some()
    }

    fn has_unbreakable_lines(&self) -> bool {
        self.lines_are_unbreakable && self.last_line.is_some()
    }

    /// The block end of the content of the container: of its last line, or of the lowest child placed in it.
    fn block_end_of_content(&self) -> CssPixels {
        match self.last_line {
            Some(last_line) => last_line.physical_vertical_end(),
            None => self.block_end_of_placed_children.unwrap_or_default(),
        }
    }

    fn include_placed_child(&mut self, border_box_block_end: CssPixels) {
        self.block_end_of_placed_children = Some(
            self.block_end_of_placed_children
                .map_or(border_box_block_end, |lowest| lowest.max(border_box_block_end)),
        );
    }
}

struct FragmentationState {
    container_content_box_block_start_in_root: CssPixels,
    /// The break token of the container, once the fragmentainer stops inside it.
    container_stop_token: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    resume: Option<fragmentation::BlockResume>,
    deferred_floats: Vec<Node>,
    fragmentainer_had_content_before_container: bool,
    fragmentainer_had_content_before_child: bool,
    truncate_next_block_start_margin: bool,
    previous_in_flow_child_forces_break_after: bool,
    previous_in_flow_child_avoids_break_after: Option<bool>,
    last_child_allowing_break_before: Option<Node>,
}

impl FragmentationState {
    fn new(
        incoming: Option<&fragmentation::BlockBreakToken>,
        container_content_box_block_start_in_root: CssPixels,
        fragmentainer_had_content_before_container: bool,
        block_start_margin_is_truncated: bool,
    ) -> Self {
        let truncate_next_block_start_margin = block_start_margin_is_truncated
            || matches!(
                incoming.map(|token| &token.resume),
                Some(fragmentation::BlockResume::BeforeChild {
                    after_forced_break: false,
                    ..
                })
            );
        Self {
            container_content_box_block_start_in_root,
            container_stop_token: None,
            resume: incoming.map(|token| token.resume.clone()),
            deferred_floats: incoming.map_or_else(Vec::new, |token| token.deferred_floats.clone()),
            fragmentainer_had_content_before_container,
            fragmentainer_had_content_before_child: false,
            truncate_next_block_start_margin,
            previous_in_flow_child_forces_break_after: false,
            previous_in_flow_child_avoids_break_after: None,
            last_child_allowing_break_before: None,
        }
    }
}

struct FloatAvoidanceProbe {
    opportunity: Option<CssPixels>,
    content_inline_size: Option<CssPixels>,
}

/// The sides whose floats the `clear` of a box names, or on which a scan of boxes found floats.
// FIXME: Honor writing-mode, direction and text-orientation.
#[derive(Clone, Copy, Default)]
struct FloatSides {
    left: bool,
    right: bool,
}

impl FloatSides {
    fn cleared_by(style: &StyleValues<'_>) -> Self {
        Self {
            left: matches!(style.clear(), clear::LEFT | clear::BOTH | clear::INLINE_START),
            right: matches!(style.clear(), clear::RIGHT | clear::BOTH | clear::INLINE_END),
        }
    }

    fn of_float(style: &StyleValues<'_>) -> Self {
        let is_left = matches!(style.float_(), float::LEFT | float::INLINE_START);
        Self {
            left: is_left,
            right: !is_left,
        }
    }

    fn any_of(self, sides: Self) -> bool {
        (self.left && sides.left) || (self.right && sides.right)
    }

    fn with(self, sides: Self) -> Self {
        Self {
            left: self.left || sides.left,
            right: self.right || sides.right,
        }
    }
}

/// What a scan of the contents of a box has found of the margins that collapse with the block-start margin of the box.
struct MarginsOfContents<'scan> {
    /// The margins that collapse with the block-start margin of the box, as far as the scan has found them.
    margins: CollapsedMargins,
    /// The sides of the floats among the boxes the scan went through.
    passed_floats: FloatSides,
    /// Answers whether one of the contents that clears the floats on the given sides would get clearance, where the
    /// given margins are those the scan found down to that one's own.
    gets_clearance: &'scan dyn Fn(FloatSides, CollapsedMargins) -> bool,
    /// Whether the margins the scan finds collapse into the block start of a quirks-mode body or table cell, which
    /// leaves out the quirky ones among them, as laying them out does.
    ignores_quirky_margins: bool,
}

impl MarginsOfContents<'_> {
    /// Adds a margin of a box, which is a quirky one where `is_quirky` says so.
    fn add_margin_of_box(&mut self, margin: CssPixels, is_quirky: bool) {
        if !(is_quirky && self.ignores_quirky_margins) {
            self.margins = self.margins.with_margin_of_box(margin, is_quirky);
        }
    }
}

/// Where the block-start border edge of a box would go if the box cleared no float.
#[derive(Clone, Copy)]
struct PositionWithoutClearance {
    /// The position among the flow positions of the box's block container, as that container stands now.
    flow_position: CssPixels,
    /// The block-start margin of the box, collapsed with those of its first children. Clearance goes above them.
    margins_of_box: CollapsedMargins,
    /// The block container whose contents the block-start margin of the box moves along with the box, and how far,
    /// where it collapses into the block-start margin of that container and moves it.
    moves_contents: Option<(Node, CssPixels)>,
}

/// Where the flow puts the content box of a block-level box in its containing block, past the floats the box avoids.
#[derive(Clone, Copy, PartialEq, Eq)]
struct InFlowBoxPlacement {
    content_inline_offset: CssPixels,
    content_block_offset: CssPixels,
    content_inline_size: CssPixels,
}

fn round_css_pixels(value: CssPixels) -> CssPixels {
    let half = CssPixels::from_raw(crate::layout::FIXED_POINT_DENOMINATOR >> 1);
    if value > CssPixels::default() {
        (value + half).floor()
    } else {
        (value - half).ceil()
    }
}

/// Margins that collapse together, kept as their largest positive and most negative margin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CollapsedMargins {
    largest_positive: CssPixels,
    most_negative: CssPixels,
    /// The largest of the quirky margins among them, which a quirks-mode body or table cell leaves out where they
    /// collapse into its block end (see `NodeFacts::ignores_quirky_margins_at_its_edges`).
    largest_quirky: CssPixels,
}

impl CollapsedMargins {
    fn with_margin(self, margin: CssPixels) -> Self {
        if margin < CssPixels::default() {
            Self {
                most_negative: margin.min(self.most_negative),
                ..self
            }
        } else {
            Self {
                largest_positive: margin.max(self.largest_positive),
                ..self
            }
        }
    }

    /// These margins with a margin of a box, which is a quirky one where `is_quirky` says so.
    fn with_margin_of_box(self, margin: CssPixels, is_quirky: bool) -> Self {
        if !is_quirky || margin < CssPixels::default() {
            return self.with_margin(margin);
        }
        Self {
            largest_quirky: margin.max(self.largest_quirky),
            ..self
        }
    }

    fn collapsed_with(self, other: Self) -> Self {
        Self {
            largest_positive: self.largest_positive.max(other.largest_positive),
            most_negative: self.most_negative.min(other.most_negative),
            largest_quirky: self.largest_quirky.max(other.largest_quirky),
        }
    }

    fn collapsed_margin(self) -> CssPixels {
        self.largest_positive.max(self.largest_quirky) + self.most_negative
    }

    /// The collapsed margin of these margins, leaving out the quirky ones.
    fn collapsed_margin_without_quirky_margins(self) -> CssPixels {
        self.largest_positive + self.most_negative
    }
}

/// The margins that collapse into the block-start margin of a block container while its contents are laid out, until
/// content of the container closes the group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TopMarginGroup {
    /// Whether the margins collapse into the group of the enclosing margin state, as the container has no block-start
    /// edge of its own to stop them, instead of into the container's own block-start margin.
    joins_enclosing_group: bool,
    /// The margins of the contents that joined the group, as of its last update.
    margins: CollapsedMargins,
    open: bool,
    pinned_by_clearance: bool,
}

/// The margins that collapse in the flow of one block container while its contents are laid out. The margins before the
/// container, and those its ancestors collapse, stay in the margin states of the enclosing containers, so the contents
/// read none of them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BlockMarginState {
    block_container: Node,
    margins_since_reset: CollapsedMargins,
    /// Whether the margins since the last reset continue those of the enclosing margin state: whether nothing in this
    /// one was reset yet.
    continues_enclosing_margins: bool,
    top_margin_group: Option<TopMarginGroup>,
    box_last_in_flow_child_margin_bottom_collapsed: bool,
    /// Whether the margins since the last reset collapse into the block start of a quirks-mode body or table cell,
    /// which leaves the quirky ones among them out (see `NodeFacts::ignores_quirky_margins_at_its_edges`).
    ignores_quirky_margins: bool,
}

impl CollapsedMargins {
    fn values(self) -> [CssPixels; 3] {
        [self.largest_positive, self.most_negative, self.largest_quirky]
    }
}

impl BlockMarginState {
    /// The margins the state holds, for [`within_shift_record_coordinate_limit`].
    fn margin_values(&self) -> impl Iterator<Item = CssPixels> {
        self.margins_since_reset
            .values()
            .into_iter()
            .chain(self.top_margin_group.iter().flat_map(|group| group.margins.values()))
    }
}

/// Collapses the block-start margin of a reused child whose contents left `margins_left_by_contents` with the margins in
/// `margin_state`, as laying the child out does where it is not floated and margins do not collapse through it, and
/// returns what separates its border box from the flow position. A child with clearance sits at the position clearance
/// gave it, which its contents collapse no margin past.
fn collapse_block_start_margin_of_reused_child(
    margin_state: &mut BlockMarginState,
    cells: &used_values::RootInputCells,
    margin_top_is_quirky: bool,
    margins_left_by_contents: &mut BlockMarginState,
    introduces_clearance: bool,
) -> CssPixels {
    margin_state.add_margin_of_box(cells.margin_top(), margin_top_is_quirky);
    if introduces_clearance {
        margin_state.reset();
    }
    margin_state.update_open_top_margin_group();
    if cells.border_top() > CssPixels::default() || cells.padding_top() > CssPixels::default() {
        let margin = margin_state.pending_margin_for_next_box();
        margin_state.reset();
        margin
    } else if margin_state.has_open_top_margin_group() {
        margins_left_by_contents.join_enclosing_top_margin_group();
        CssPixels::default()
    } else {
        let group = margins_left_by_contents
            .top_margin_group
            .take()
            .expect("the contents of a box collapse into a top margin group");
        if introduces_clearance {
            CssPixels::default()
        } else {
            margin_state.block_start_margin_collapsing(group)
        }
    }
}

impl BlockMarginState {
    fn of_flow_root(root: Node) -> Self {
        Self {
            block_container: root,
            margins_since_reset: CollapsedMargins::default(),
            continues_enclosing_margins: false,
            top_margin_group: None,
            box_last_in_flow_child_margin_bottom_collapsed: false,
            ignores_quirky_margins: false,
        }
    }

    /// This margin state, where the margins since its last reset collapse into the block start of a quirks-mode body or
    /// table cell if `ignores_quirky_margins` says so.
    fn ignoring_quirky_margins(self, ignores_quirky_margins: bool) -> Self {
        Self {
            ignores_quirky_margins,
            ..self
        }
    }

    /// The margin state of the contents of `block_container`, which a block-start border or padding separates from the
    /// margins before it.
    fn of_contents_after_block_start_edge(block_container: Node) -> Self {
        Self::of_flow_root(block_container)
    }

    /// The margin state of the contents of `block_container`, whose margins collapse into its own block-start margin.
    fn of_contents_collapsing_into_own_block_start_margin(block_container: Node, pinned_by_clearance: bool) -> Self {
        Self {
            continues_enclosing_margins: true,
            top_margin_group: Some(TopMarginGroup {
                joins_enclosing_group: false,
                margins: CollapsedMargins::default(),
                open: true,
                pinned_by_clearance,
            }),
            ..Self::of_flow_root(block_container)
        }
    }

    /// The margin state of the contents of `block_container`, whose margins join the open top margin group of the
    /// enclosing margin state.
    fn of_contents_joining_enclosing_group(block_container: Node) -> Self {
        Self {
            continues_enclosing_margins: true,
            top_margin_group: Some(TopMarginGroup {
                joins_enclosing_group: true,
                margins: CollapsedMargins::default(),
                open: true,
                pinned_by_clearance: false,
            }),
            ..Self::of_flow_root(block_container)
        }
    }

    /// The margin state of the contents of `block_container`, which keep collapsing the margins of `enclosing` that no
    /// open group holds.
    fn of_contents_continuing_margins_of(block_container: Node, enclosing: &Self) -> Self {
        Self {
            margins_since_reset: enclosing.margins_since_reset,
            ..Self::of_flow_root(block_container)
        }
    }

    /// Adds a margin of a box, which is a quirky one where `is_quirky` says so. A quirky margin that collapses into the
    /// block start of a quirks-mode body or table cell is left out.
    pub(crate) fn add_margin_of_box(&mut self, margin: CssPixels, is_quirky: bool) {
        if is_quirky && self.ignores_quirky_margins {
            return;
        }
        self.margins_since_reset = self.margins_since_reset.with_margin_of_box(margin, is_quirky);
    }

    /// Whether a quirky margin added now would be left out, as it collapses into the block start of a quirks-mode body
    /// or table cell.
    pub(crate) fn ignores_quirky_margins(&self) -> bool {
        self.ignores_quirky_margins
    }

    pub(crate) fn current_collapsed_margin(&self) -> CssPixels {
        self.margins_since_reset.collapsed_margin()
    }

    /// The collapsed margin that stays inside a block container at its block end, which leaves out the quirky margins
    /// there in a quirks-mode body or table cell (see `NodeFacts::ignores_quirky_margins_at_its_edges`).
    fn collapsed_margin_at_block_end_of(&self, facts: &NodeFacts<'_>) -> CssPixels {
        if facts.ignores_quirky_margins_at_its_edges() {
            self.margins_since_reset.collapsed_margin_without_quirky_margins()
        } else {
            self.current_collapsed_margin()
        }
    }

    pub(crate) fn has_open_top_margin_group(&self) -> bool {
        self.top_margin_group.is_some_and(|group| group.open)
    }

    pub(crate) fn pending_margin_for_next_box(&self) -> CssPixels {
        if self.has_open_top_margin_group() {
            return CssPixels::default();
        }
        self.current_collapsed_margin()
    }

    pub(crate) fn update_open_top_margin_group(&mut self) {
        if let Some(group) = self.top_margin_group.as_mut()
            && group.open
        {
            group.margins = self.margins_since_reset;
        }
    }

    pub(crate) fn reset(&mut self) {
        if let Some(group) = self.top_margin_group.as_mut() {
            group.open = false;
        }
        self.margins_since_reset = CollapsedMargins::default();
        self.continues_enclosing_margins = false;
        self.ignores_quirky_margins = false;
    }

    /// Takes in what the contents of a child left in their margin state, `contents`, once they are laid out.
    fn take_in_margins_left_by_contents(&mut self, contents: &Self) {
        self.margins_since_reset = if contents.continues_enclosing_margins {
            self.margins_since_reset.collapsed_with(contents.margins_since_reset)
        } else {
            contents.margins_since_reset
        };
        if let Some(joined) = contents.top_margin_group.filter(|group| group.joins_enclosing_group) {
            let group = self
                .top_margin_group
                .as_mut()
                .expect("contents join the top margin group of their enclosing margin state");
            group.margins = group.margins.collapsed_with(joined.margins);
            group.open &= joined.open;
        }
        if !contents.continues_enclosing_margins {
            self.continues_enclosing_margins = false;
        }
        // Contents that ended the margins collapsing into the block start of a quirks-mode body or table cell end
        // them here too.
        self.ignores_quirky_margins &= contents.ignores_quirky_margins;
    }

    /// Collapses the margins after a block-level box of the flow: what the contents of the box left in their margin
    /// state, `margins_left_by_contents`, where the box has contents in the flow, and its block-end margin. Returns the
    /// margin the flow leaves past the block end of the box: its block-end margin, collapsed with the margins of its
    /// contents that collapse through its block end. For a box that margins collapse through, which sits past the
    /// margins before it, that is how much its block-end margin adds to them.
    fn collapse_margins_after_block_level_box(
        &mut self,
        margins_left_by_contents: Option<&Self>,
        collapses_through: bool,
        continues_in_next_fragment: bool,
        margin_bottom: CssPixels,
        margin_bottom_is_quirky: bool,
    ) -> CssPixels {
        if let Some(contents) = margins_left_by_contents {
            self.take_in_margins_left_by_contents(contents);
        }
        let last_in_flow_child_margin_bottom_collapsed =
            margins_left_by_contents.is_some_and(|contents| contents.box_last_in_flow_child_margin_bottom_collapsed);
        if !collapses_through && (!last_in_flow_child_margin_bottom_collapsed || continues_in_next_fragment) {
            self.reset();
        }
        let margin_before_block_end_margin = self.current_collapsed_margin();
        self.add_margin_of_box(margin_bottom, margin_bottom_is_quirky);
        self.update_open_top_margin_group();
        if collapses_through {
            self.current_collapsed_margin() - margin_before_block_end_margin
        } else {
            self.current_collapsed_margin()
        }
    }

    /// Collapses the margins of a box with clearance that margins collapse through, which stay together across the
    /// box: `margins_after_clearance`, which lie between the clearance and the box, what the contents of the box left
    /// in their margin state, and its block-end margin. Returns how much of the collapsed margin lies past the block
    /// end of the box.
    // https://drafts.csswg.org/css2/#collapsing-margins
    // If the top and bottom margins of an element with clearance are adjoining, its margins collapse with the adjoining
    // margins of following siblings but that resulting margin does not collapse with the bottom margin of the parent
    // block.
    fn collapse_margins_through_box_with_clearance(
        &mut self,
        margins_after_clearance: CollapsedMargins,
        margins_left_by_contents: Option<&Self>,
        margin_bottom: CssPixels,
    ) -> CssPixels {
        let margins_of_contents =
            margins_left_by_contents.map_or_else(CollapsedMargins::default, |contents| contents.margins_since_reset);
        self.margins_since_reset = margins_after_clearance
            .collapsed_with(margins_of_contents)
            .with_margin(margin_bottom);
        self.continues_enclosing_margins = false;
        self.current_collapsed_margin() - margins_after_clearance.collapsed_margin()
    }

    /// The block-start margin of a block container in this margin state, whose contents collapsed `group` into it.
    fn block_start_margin_collapsing(&self, group: TopMarginGroup) -> CssPixels {
        self.margins_since_reset
            .collapsed_with(group.margins)
            .collapsed_margin()
    }

    fn take_own_top_margin_group(&mut self) -> TopMarginGroup {
        let group = self
            .top_margin_group
            .take()
            .expect("the contents of a box collapse into its own top margin group");
        debug_assert!(!group.joins_enclosing_group);
        group
    }

    /// Makes the margins these contents collapsed into their own block-start margin join the open top margin group of
    /// the enclosing margin state instead.
    fn join_enclosing_top_margin_group(&mut self) {
        self.top_margin_group
            .as_mut()
            .expect("the contents of a box collapse into a top margin group")
            .joins_enclosing_group = true;
    }

    /// These contents with `own_top_margin_group`, the group they collapsed into their own block-start margin once it
    /// was resolved, where they have one.
    fn with_own_top_margin_group(self, own_top_margin_group: Option<TopMarginGroup>) -> Self {
        Self {
            top_margin_group: own_top_margin_group.or(self.top_margin_group),
            ..self
        }
    }
}

/// What the probe for a stored in-flow layout found, and what storing the fresh layout needs.
#[expect(
    clippy::large_enum_variant,
    reason = "a probe result lives on the stack for one child's layout, which boxing would give an allocation"
)]
enum InFlowReuse {
    Ineligible,
    Hit {
        entry: std::sync::Arc<in_flow_block_cache::InFlowBlockEntry>,
        fragment: std::sync::Arc<fragment_tree::Fragment>,
    },
    Store {
        key: in_flow_block_cache::InFlowBlockKey,
        validity: fc_run_cache::FcRunCacheValidity,
        abspos_containing_block_info_contributions_received: u64,
        host_findings_noted_so_far: u64,
        float_reads_before_child: FloatReads,
        float_count_before_child: usize,
        margins_before_box: CollapsedMargins,
        in_open_top_margin_group: bool,
        introduced_clearance: bool,
        containing_block_position_in_root: FfiCssPixelPoint,
        lowest_column_content_block_end_before_child: Option<CssPixels>,
    },
}

/// An in-flow child placed from a stored layout or a layout made ahead.
struct ReusedInFlowChild {
    content_offset: FfiCssPixelPoint,
    margin_box_block_end: CssPixels,
    introduced_clearance: bool,
    collapses_through: bool,
    collapsed_margin_after_clearance: Option<CssPixels>,
    placed: Option<fragment_tree::PlacedFragment>,
}

/// The state of the flow before a child that the flow may keep a shift record of once it laid the child out.
struct FlowBeforeShiftableChild {
    margins: BlockMarginState,
    outside_marker_line: Option<OutsideMarkerLine>,
    flow_position: CssPixels,
    /// What the flow read of its floats before the child, which the reads the child makes are kept apart from.
    float_reads_before_child: FloatReads,
    abspos_containing_block_info_contributions_received: u64,
    host_findings_noted_so_far: u64,
}

/// What moving a clean child by its shift record does to the flow: the link it attaches, and the state of the flow and
/// the fold of the child past it.
struct ShiftOfCleanChild {
    link: fragment_tree::PendingLink,
    flow_after: CssPixels,
    margins_leaving: BlockMarginState,
    outside_marker_line_leaving: Option<OutsideMarkerLine>,
    float_reads: FloatReads,
    fold: in_flow_block_cache::ShiftedFold,
}

/// What the fold of a child changes in the summary of its container's children, as the debug check of a shift compares
/// it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FoldedChildFacts {
    baselines: DerivedBaselines,
    block_end_of_placed_children: Option<CssPixels>,
    has_child_whose_margins_do_not_collapse_through: bool,
    last_in_flow_child: Option<(CssPixels, CssPixels, Option<CssPixels>)>,
}

impl FoldedChildFacts {
    fn of(summary: &ChildrenSummary) -> Self {
        Self {
            baselines: summary.baselines,
            block_end_of_placed_children: summary.block_end_of_placed_children,
            has_child_whose_margins_do_not_collapse_through: summary.has_child_whose_margins_do_not_collapse_through,
            last_in_flow_child: summary.last_in_flow_child.map(|child| {
                (
                    child.border_box_block_end,
                    child.margin_bottom,
                    child.collapsed_margin_after_clearance,
                )
            }),
        }
    }
}

/// Whether `values` lie close enough to zero for a shift record to stand for a placement that reads them. Placing a box
/// adds a few coordinates and lengths at a time, and each sum saturates at the largest or the smallest coordinate,
/// which moving the box by a record does not repeat. Sums of up to eight such values cannot saturate, so a shift gives
/// what placing the box gives where the record and the shift read no value beyond this.
fn within_shift_record_coordinate_limit(values: impl IntoIterator<Item = CssPixels>) -> bool {
    const LIMIT: u32 = (i32::MAX / 8) as u32;
    values
        .into_iter()
        .all(|value| value.raw_value().unsigned_abs() <= LIMIT)
}

/// The shift records a container keeps of its in-flow children, which it takes out of the store while it lays them
/// out, and how far its walk over them got.
///
/// OPTIMIZATION: The walk keeps the records of the children it reached in front, before `next`, and the records it did
///               not reach yet behind, from `unread` on. The slots between are free: the records of children that left
///               the container go by moving `unread` past them, and a new record fills a free slot, so that a walk that
///               lets go of many records or makes many new ones moves each record at most once or twice. A walk that
///               changes nothing writes nothing.
struct ShiftRecordsOfWalk {
    records: std::sync::Arc<in_flow_block_cache::ContainerShiftRecords>,
    next: usize,
    unread: usize,
    /// The shape the walk named last.
    last_shape: Option<u8>,
}

impl ShiftRecordsOfWalk {
    /// How many records of children that moved the walk skips at most to reach the record of a child.
    const RECORDS_OF_MOVED_CHILDREN_SKIPPED: usize = 2;

    /// The index of the record of `child`, the child the walk reached, if it has one. The records of boxes that
    /// `is_child` says left the container go as the walk reaches them, and so do the few records the walk skips to
    /// reach the record of the child, which are of children that moved.
    fn find(&mut self, child: Node, is_child: impl Fn(Node) -> bool) -> Option<usize> {
        let slot = child.slot_index();
        let records = &self.records.records;
        self.unread += records[self.unread..]
            .iter()
            .take_while(|record| record.slot != slot && !is_child(Node::new(record.slot, record.slot_generation)))
            .count();
        let found = (self.unread..records.len())
            .take(Self::RECORDS_OF_MOVED_CHILDREN_SKIPPED + 1)
            .find(|&index| records[index].slot == slot)?;
        if found != self.next {
            std::sync::Arc::make_mut(&mut self.records)
                .records
                .swap(self.next, found);
        }
        self.unread = found + 1;
        self.next += 1;
        Some(self.next - 1)
    }

    /// The index of `shape` among the shapes of the records, which it joins where it is new and there is room.
    fn index_of_shape(&mut self, shape: in_flow_block_cache::ShiftShape) -> Option<u8> {
        // OPTIMIZATION: Children mostly share the shape of the child before them, which is looked at first.
        if let Some(last) = self.last_shape
            && self.records.shapes[usize::from(last)] == shape
        {
            return Some(last);
        }
        let index = self
            .records
            .index_of_shape(&shape)
            .or_else(|| std::sync::Arc::make_mut(&mut self.records).add_shape(shape))?;
        self.last_shape = Some(index);
        Some(index)
    }

    /// Puts `new_record`, the record of the child the walk reached last, in place of its old record at `record`, or
    /// lets go of the old one where the child has no record now.
    fn settle(&mut self, record: Option<usize>, new_record: Option<in_flow_block_cache::ShiftRecord>) {
        debug_assert!(record.is_none_or(|index| index + 1 == self.next));
        match (record, new_record) {
            (None, None) => {}
            (Some(index), Some(new_record)) => std::sync::Arc::make_mut(&mut self.records).records[index] = new_record,
            (None, Some(new_record)) => {
                let records = &mut std::sync::Arc::make_mut(&mut self.records).records;
                if self.next == self.unread {
                    // NB: The free slots opened here grow with the records before them, so that a walk that makes a
                    //     new record for every other child moves the records behind only a few times.
                    let free_slots = self.next.max(4).min(records.len() - self.unread).max(1);
                    records.splice(
                        self.next..self.next,
                        std::iter::repeat_n(new_record.clone(), free_slots),
                    );
                    self.unread += free_slots;
                }
                records[self.next] = new_record;
                self.next += 1;
            }
            (Some(_), None) => self.next -= 1,
        }
    }

    /// The records once the walk reached every child: those it did not reach are of children that left the
    /// container, and the free slots and the room the records grew into and do not fill go.
    fn finish(mut self) -> std::sync::Arc<in_flow_block_cache::ContainerShiftRecords> {
        let records = &self.records.records;
        if records.len() > self.next || records.capacity() > self.next + self.next / 8 + 4 {
            let records = &mut std::sync::Arc::make_mut(&mut self.records).records;
            records.truncate(self.next);
            records.shrink_to_fit();
        }
        self.records
    }
}

/// What laying out a child ahead of the walk over its siblings leaves of the child, which that walk places.
struct OutcomeOfChildLaidOutAhead {
    geometry: fragment_tree::FragmentGeometry,
    cells: used_values::RootInputCells,
    content_offset: FfiCssPixelPoint,
    baselines: DerivedBaselines,
    margins_left_by_contents: BlockMarginState,
    depends_on_percentage_block_size: bool,
    outgoing_outside_marker_line: Option<OutsideMarkerLine>,
}

/// An in-flow child to lay out ahead of the walk over its siblings, with what its layout reads from outside its subtree
/// besides floats.
struct InFlowChildJob {
    child: Node,
    run_root: Node,
    root_cells: used_values::RootInputCells,
    block_container: BlockContainer,
    input: LayoutInput,
    containing_block_inline_position_in_root: CssPixels,
    key: in_flow_block_cache::InFlowBlockKey,
    validity: fc_run_cache::FcRunCacheValidity,
}

/// What laying out an in-flow child ahead of the walk over its siblings leaves for that walk, as if no float were
/// placed before the child.
struct InFlowChildLaidOutAhead {
    node: Node,
    entry: in_flow_block_cache::InFlowBlockEntry,
    root: fragment_tree::RunRootFragment,
    host_findings: Option<Box<run_state::HostFindings>>,
}

/// A child to lay out ahead of the walk over its siblings.
enum ChildJobAhead {
    /// A float or a block-level box with a formatting context of its own, whose run goes in the run cache.
    Run(formatting_context::ChildRunShape),
    InFlow(Box<InFlowChildJob>),
}

impl ChildJobAhead {
    fn child(&self) -> Node {
        match self {
            Self::Run(shape) => shape.node,
            Self::InFlow(job) => job.child,
        }
    }

    fn lay_out(self, pass: LayoutPass<'_>) -> Option<InFlowChildLaidOutAhead> {
        match self {
            Self::Run(shape) => {
                formatting_context::lay_out_shape_for_its_result(pass, shape);
                None
            }
            Self::InFlow(job) => lay_out_in_flow_child_ahead(pass, *job),
        }
    }
}

/// Lays out an in-flow child in a flow of its own with no floats, at its true inline position and the block position
/// zero, and leaves it unplaced.
fn lay_out_in_flow_child_ahead(pass: LayoutPass<'_>, job: InFlowChildJob) -> Option<InFlowChildLaidOutAhead> {
    let InFlowChildJob {
        child,
        run_root,
        root_cells,
        block_container,
        input,
        containing_block_inline_position_in_root,
        key,
        validity,
    } = job;
    let treat_block_axis_percentage_insets_as_auto_beyond_root =
        key.treat_block_axis_percentage_insets_as_auto_beyond_root;
    let fragments = fragment_tree::RunFragmentBuilder::new(&pass, child, Some(block_container.node));
    RunState::with_root_building_fragments(
        pass,
        child,
        block_container.node,
        None,
        Some(fragments),
        |state, pass| {
            let run = FormattingContextRun::new(
                state,
                run_root,
                pass,
                formatting_context::RunMode::Commit { devtools: false },
                treat_block_axis_percentage_insets_as_auto_beyond_root,
                None,
            );
            let flow = BlockFormattingContext::new(&run, root_cells, None, None);
            flow.block_offset_of_current_block_container
                .set(Some(CssPixels::default()));
            let containing_block_position_in_root = FfiCssPixelPoint {
                x: containing_block_inline_position_in_root,
                y: CssPixels::default(),
            };
            let outcome = flow.lay_out_child_ahead_of_its_walk(
                &run,
                child,
                block_container,
                input,
                containing_block_position_in_root,
            );
            let fragments = run.fragments.expect(
                "a child is laid out ahead of the walk over its siblings only where that walk builds fragments",
            );
            // NB: The walk reuses this layout as a box whose margins do not collapse through it.
            if outcome.cells.border_box_block_size(false) == CssPixels::default()
                || !fragments.hands_everything_to_the_placement_of_its_root(&run.pass)
            {
                return None;
            }
            let float_reads = flow.float_reads.get();
            let (read_start_from_border_box, floats_in_reach) = flow.floats_in_reach_of_contents_laid_out_here(
                child,
                float_reads,
                0,
                &outcome.cells,
                outcome.content_offset,
                containing_block_position_in_root,
            );
            let root = fragments.take_run_contents(&run.pass).into_run_root_fragment(
                &run.pass,
                outcome.geometry,
                fragment_tree::PendingPayload::default(),
            );
            let entry = in_flow_block_cache::InFlowBlockEntry {
                key,
                validity,
                cells: outcome.cells,
                baselines: outcome.baselines,
                content_inline_offset: outcome.content_offset.x,
                margins_left_by_contents: outcome.margins_left_by_contents,
                floats_read_by_contents: in_flow_block_cache::FloatsReadByContents {
                    margins_before_box: CollapsedMargins::default(),
                    stored_in_open_top_margin_group: false,
                    introduced_clearance: false,
                    read_before_top_margins_settled: float_reads.before_top_margins_settled,
                    read_start_from_border_box,
                    floats_in_reach,
                },
                floats_placed_by_contents: flow.floats_placed_by_contents_since(
                    0,
                    outcome.content_offset,
                    containing_block_position_in_root,
                ),
                outgoing_outside_marker_line: outcome.outgoing_outside_marker_line,
                depends_on_percentage_block_size: outcome.depends_on_percentage_block_size,
                // NB: Margins collapse through no box whose border box has a block size.
                margins_collapse_through_without_clearance: false,
                fragment_identity: root.fragment.identity,
            };
            Some(InFlowChildLaidOutAhead {
                node: child,
                entry,
                root,
                host_findings: state.take_host_findings(),
            })
        },
    )
}

/// What a flow read of its floats so far.
#[derive(Clone, Copy, Default)]
struct FloatReads {
    block_start_in_root: Option<CssPixels>,
    /// Whether a read came while the margins of the block container it was made for could still grow, which places the
    /// read relative to the box by the margins before the box.
    before_top_margins_settled: bool,
}

impl FloatReads {
    fn including(self, other: Self) -> Self {
        Self {
            block_start_in_root: match (self.block_start_in_root, other.block_start_in_root) {
                (Some(own), Some(other)) => Some(own.min(other)),
                (own, other) => own.or(other),
            },
            before_top_margins_settled: self.before_top_margins_settled || other.before_top_margins_settled,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FloatSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FloatInReach {
    side: FloatSide,
    margin_box_rect_from_box: CssPixelRect,
    inline_intrusion_from_box: CssPixels,
}

#[derive(Clone, Copy)]
pub(crate) struct FloatingBox {
    box_: Node,
    side: FloatSide,

    // Offset from left/right edge to the left content edge of `box`.
    offset_from_edge: CssPixels,

    // Distance from the left margin edge of `box` to its left content edge.
    left_margin_edge_to_content_edge: CssPixels,

    // Distance from the left content edge of `box` to its right margin edge.
    left_content_edge_to_right_margin_edge: CssPixels,

    // Bottom margin edge of `box`.
    bottom_margin_edge: CssPixels,

    margin_box_rect_in_root_coordinate_space: CssPixelRect,
    containing_block_rect_in_root_coordinate_space: CssPixelRect,
    percentage_basis_inline_size: Option<CssPixels>,
}

impl FloatingBox {
    fn translated(mut self, x: CssPixels, y: CssPixels) -> Self {
        self.margin_box_rect_in_root_coordinate_space = self.margin_box_rect_in_root_coordinate_space.translated(x, y);
        self.containing_block_rect_in_root_coordinate_space =
            self.containing_block_rect_in_root_coordinate_space.translated(x, y);
        self
    }

    fn margin_box_left_in_root_coordinate_space(&self) -> CssPixels {
        let containing_block_rect = self.containing_block_rect_in_root_coordinate_space;
        if self.side == FloatSide::Left {
            containing_block_rect.x + self.offset_from_edge - self.left_margin_edge_to_content_edge
        } else {
            containing_block_rect.right() - self.offset_from_edge - self.left_margin_edge_to_content_edge
        }
    }

    fn inline_intrusion_into_root(&self, root_content_inline_size: CssPixels) -> CssPixels {
        let containing_block_rect = self.containing_block_rect_in_root_coordinate_space;
        if self.side == FloatSide::Left {
            containing_block_rect.x + self.offset_from_edge + self.left_content_edge_to_right_margin_edge
        } else {
            (root_content_inline_size - containing_block_rect.right())
                + self.offset_from_edge
                + self.left_margin_edge_to_content_edge
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FloatBand {
    pub(crate) block_start: CssPixels,
    // NB: None means that no float on this side touches the band. A float can intrude by zero or a negative amount
    //     when it lies entirely outside the root, and it must still push later floats on the same side.
    pub(crate) left_intrusion: Option<CssPixels>,
    pub(crate) right_intrusion: Option<CssPixels>,
}

impl FloatBand {
    /// The first band of a flow, which starts above every position in the flow and which no float touches until one is
    /// placed at its start.
    fn above_every_float() -> Self {
        Self {
            block_start: CssPixels::from_raw(i32::MIN),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FloatPlacement {
    block_start: CssPixels,
    offset_from_edge: CssPixels,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BreakMode {
    AllBreaks,
    ForcedBreaksOnly,
    NoBreaks,
}

/// The extents of an outside marker around its first baseline.
// https://drafts.csswg.org/css-lists-3/#list-style-position-outside
// The size or contents of the marker box may affect the height of the principal block box and/or the height of its
// first line box, and in some cases may cause the creation of a new line box; this interaction is also not defined.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OutsideMarkerLine {
    pub(crate) ascent: CssPixels,
    pub(crate) descent: CssPixels,
}

impl OutsideMarkerLine {
    fn enclosing(self, other: Self) -> Self {
        Self {
            ascent: self.ascent.max(other.ascent),
            descent: self.descent.max(other.descent),
        }
    }
}

/// An outside marker laid out before the contents of its list item, which is placed once they are laid out.
struct LaidOutOutsideMarker {
    marker: Node,
    layout: formatting_context::ChildLayout,
}

impl LaidOutOutsideMarker {
    fn line(&self) -> Option<OutsideMarkerLine> {
        let baseline = self.layout.baselines().first?;
        Some(OutsideMarkerLine {
            ascent: baseline,
            descent: self.layout.cells().content_block_size() - baseline,
        })
    }
}

// https://www.w3.org/TR/css-display/#block-formatting-context
pub(crate) struct BlockFormattingContext<'pass> {
    run: FormattingContextRun<'pass>,
    /// The cells of the run's root, in the frame its contents are laid out in. The root does not change while its
    /// contents are laid out.
    root_cells: used_values::RootInputCells,
    /// The lines the stored run of the root laid out, which inline layout of the root's own lines may reuse a prefix of.
    pub(super) previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
    block_offset_of_current_block_container: Cell<Option<CssPixels>>,
    /// The parent that the flow last placed a box of, and whether the containing block of its in-flow boxes lays
    /// its contents out against its own block size.
    parent_last_placed_in: Cell<Option<(Node, bool)>>,
    /// The margin states of the block containers whose contents this flow is laying out, the innermost last.
    margin_states: RefCell<Vec<BlockMarginState>>,
    /// The outside markers of the list items whose first line box is yet to be laid out.
    outside_marker_line: Cell<Option<OutsideMarkerLine>>,
    /// The block size of the line box that the outside marker of the root creates, where its contents hold no line
    /// box for it.
    outside_marker_line_box_block_size_of_root: Cell<Option<CssPixels>>,
    floats: RefCell<Vec<FloatingBox>>,
    deferred_float_sides: Cell<u8>,
    bands: RefCell<SmallVec<[FloatBand; 4]>>,
    lowest_left_margin_edge: Cell<Option<CssPixels>>,
    lowest_right_margin_edge: Cell<Option<CssPixels>>,
    lowest_floating_descendant_bottom_margin_edge: Cell<Option<CssPixels>>,
    /// The block size that laying out a box that avoids floats gave its border box, while the flow places the box
    /// again with it: the floats beside the box are those beside all of it.
    laid_out_block_size_of_box_avoiding_floats: Cell<Option<(Node, CssPixels)>>,
    float_reads: Cell<FloatReads>,
    /// The in-flow children laid out ahead of the walks over them that are in progress, by slot.
    in_flow_children_laid_out_ahead: RefCell<HashMap<u32, InFlowChildLaidOutAhead>>,
    /// The box the flow placed last by a path whose result a shift record may stand for: a box whose layout reads
    /// nothing from outside its subtree but what its container hands it, the floats and the margins before it, and
    /// whose placement hands nothing past the box.
    shiftable_placement: Cell<Option<Node>>,
    derived_baselines_of_root_box: Cell<DerivedBaselines>,
    /// The collapsed margin that the run's in-flow children leave at its end, and the last of them that margins don't
    /// collapse through, where there's one.
    trailing_collapsed_margin: Cell<Option<(Option<usize>, CssPixels)>>,
    table_box_in_wrapper_border_box_inline_size: Cell<Option<CssPixels>>,
    table_box_in_wrapper_border_box_block_size: Cell<Option<CssPixels>>,
    /// The inline layout of the table box inside a table wrapper child, as sizing the wrapper last found it, which the
    /// child's run can reuse.
    table_inline_layout_of_child: Cell<Option<(Node, std::sync::Arc<table_formatting_context::TableInlineLayout>)>>,
    is_line_clamp_container: bool,
    clamped_content_is_scrollable_overflow: bool,
    max_lines: Cell<Option<usize>>,
    line_clamp_point_found: Cell<bool>,
    line_clamp_line_count: Cell<usize>,
    automatic_line_clamp_block_size: Cell<Option<CssPixels>>,
    automatic_line_clamp_max_lines: Cell<Option<usize>>,
    automatic_line_clamp_block_size_exceeded: Cell<bool>,
    laying_out_invisible_line_clamp_content: Cell<bool>,
    break_mode: Cell<BreakMode>,
    column_inline_items: OnceCell<std::rc::Rc<inline_level_iterator::InlineItemCache>>,
    column_box_layouts: OnceCell<std::rc::Rc<fragmentation::ColumnBoxLayouts>>,
    /// The lowest block end in the root, among the contents laid out so far, that a column tests against its own end.
    lowest_column_content_block_end_in_root: Cell<Option<CssPixels>>,
    /// The children of the run's root that its flow laid out, in tree order.
    root_flow_children: RefCell<Vec<RootFlowChild>>,
    /// The lines laid out in the run's root, which the run finishes once it has sized the root.
    root_lines: RefCell<used_values::LineDataState>,
    column_early_breaks: RefCell<ColumnEarlyBreaks>,
    multicol_automatic_content_block_size: Cell<Option<CssPixels>>,
    /// The columns of a multi-column root, which its fragment shows.
    multicol_layout_data: Cell<Option<std::sync::Arc<fragmentation::MulticolLayoutData>>>,
    discard_block_start_margin_of_next_child: Cell<bool>,
    fragmentainer_has_content: Cell<bool>,
    propagated_break_values: RefCell<HashMap<(Node, bool), u8>>,
    pending_continuation_token: RefCell<Option<std::rc::Rc<fragmentation::BlockBreakToken>>>,
    incoming_container_token: RefCell<Option<std::rc::Rc<fragmentation::BlockBreakToken>>>,
    break_before_child_is_avoided: Cell<Option<Node>>,
}

#[derive(Default)]
struct ColumnEarlyBreaks {
    block_size: Option<CssPixels>,
    columns: Vec<Option<ColumnEarlyBreak>>,
}

#[derive(Clone)]
struct ColumnEarlyBreak {
    incoming: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    early_break_before: Option<Node>,
    allows_early_break_requests: bool,
}

impl ColumnEarlyBreaks {
    fn seed(
        &self,
        block_size: Option<CssPixels>,
        column_index: usize,
        incoming: Option<&fragmentation::BlockBreakToken>,
    ) -> Option<(Option<Node>, bool)> {
        if self.block_size != block_size {
            return None;
        }
        let column = self.columns.get(column_index)?.as_ref()?;
        (column.incoming.as_deref() == incoming)
            .then_some((column.early_break_before, column.allows_early_break_requests))
    }

    fn record(
        &mut self,
        block_size: Option<CssPixels>,
        column_index: usize,
        incoming: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
        seed: (Option<Node>, bool),
    ) {
        if self.block_size != block_size {
            self.block_size = block_size;
            self.columns.clear();
        }
        if self.columns.len() <= column_index {
            self.columns.resize(column_index + 1, None);
        }
        self.columns[column_index] = Some(ColumnEarlyBreak {
            incoming,
            early_break_before: seed.0,
            allows_early_break_requests: seed.1,
        });
    }
}

pub(crate) fn root_lays_out_content_against_its_own_block_size(
    sizing: &sizing_context::SizingContext<'_, '_>,
    root: Node,
) -> bool {
    let facts = sizing.facts(root);
    let outside_marker = facts.list_item_marker();
    let marker_resolves_against_list_item_block_size = facts.is_list_item_box()
        && !outside_marker.is_invalid()
        && !sizing.facts(outside_marker).list_marker_is_inside()
        && sizing.own_style_depends_on_percentage_block_size(outside_marker);
    facts.is_fieldset_box()
        || facts.lays_out_in_columns()
        || is_line_clamp_container(sizing.pass(), root)
        || facts.uses_button_layout()
        || facts.is_text_input()
        || facts.is_anonymous_button_content_wrapper()
        || facts.is_anonymous_button_content_box()
        || facts.is_table_wrapper()
        || marker_resolves_against_list_item_block_size
        || aligns_content_in_block_axis(&facts)
}

pub(crate) fn aligns_content_in_block_axis(facts: &NodeFacts<'_>) -> bool {
    facts.is_block_container()
        && !facts.has_fieldset_content_wrapper()
        && !facts.is_table_wrapper()
        && !facts.lays_out_in_columns()
        && facts
            .computed_values_view_if_styled()
            .is_some_and(|style| style.align_content() != align_content::NORMAL && !style.display().is_table_cell())
}

pub(crate) fn content_alignment_offset(style: ComputedValuesView<'_>, free_space: CssPixels) -> CssPixels {
    // https://drafts.csswg.org/css-align-3/#auto-safety
    // UAs that have not implemented the “smart” default behavior must behave as safe for align-content on block
    // containers and unsafe otherwise.
    box_alignment::block_container_content_alignment(style).offset(free_space, box_alignment::OverflowSafety::Safe)
}

impl<'pass> formatting_context::FormattingContextAlgorithm<'pass> for BlockFormattingContext<'pass> {
    fn lay_out(
        &mut self,
        run: &FormattingContextRun<'pass>,
        input: formatting_context::AlgorithmInput<'_>,
    ) -> formatting_context::AlgorithmOutput {
        self.lay_out_root_contents(run, input.body_input);
        let laid_out_content_block_size = self.block_size_of_contents(false);
        let mut result = formatting_context::ChildLayoutResult {
            automatic_content_block_size: self.automatic_content_block_size(),
            automatic_line_clamp_max_lines: self
                .automatic_line_clamp_max_lines()
                .map(|lines| u32::try_from(lines).unwrap_or(u32::MAX)),
            baselines: self.derived_baselines_of_root_box(),
            table_wrapper_content_inline_size: self.table_box_in_wrapper_border_box_inline_size.get(),
            table_box_in_wrapper_border_box_block_size: self.table_box_in_wrapper_border_box_block_size.get(),
            ..formatting_context::ChildLayoutResult::default()
        };
        let mut root_cells = input.root_cells;
        let mut root_payload = fragment_tree::PendingPayload::default();
        if let Some(multicol_layout_data) = self.multicol_layout_data.take() {
            root_payload.set(fragment_tree::FcPayload::Multicol(multicol_layout_data));
        }
        let has_line_clamp_point = self.line_clamp_point_found.get();
        if has_line_clamp_point || self.clamped_content_is_scrollable_overflow {
            root_payload.line_clamp = fragment_tree::LineClampFacts {
                has_line_clamp_point,
                clamped_content_is_scrollable_overflow: self.clamped_content_is_scrollable_overflow,
            };
        }
        // https://w3c.github.io/mathml-core/#layout-of-operators
        // NB: An operator lays out its text in a block formatting context, unless it is drawn with a stretched or large
        //     glyph.
        if self.facts(run.box_).display().is_math_inside()
            && let Some(paint_data) =
                math_formatting_context::layout_operator(run, input.root_input, &mut result, &mut root_cells)
        {
            root_payload.set(fragment_tree::FcPayload::Math(paint_data));
        }
        formatting_context::AlgorithmOutput {
            result,
            root_cells,
            // NB: The lines are taken after the last read of the automatic content block size, which reads the last of
            //     them.
            root_lines: std::mem::take(&mut *self.root_lines.borrow_mut()),
            laid_out_content_block_size: Some(laid_out_content_block_size),
            root_payload,
        }
    }
}

impl<'pass> BlockFormattingContext<'pass> {
    pub(crate) fn new(
        run: &FormattingContextRun<'pass>,
        root_cells: used_values::RootInputCells,
        previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
        inline_layout_of_child_table_box: Option<std::sync::Arc<table_formatting_context::TableInlineLayout>>,
    ) -> Self {
        let style = StyleValues::for_node(&run.pass, run.box_);
        let computed_continue = style.continue_();
        let is_line_clamp_container = is_line_clamp_container(&run.pass, run.box_);
        // AD-HOC: Content after a -webkit-legacy clamp point stays scrollable overflow, matching other engines. Sites
        //         detect clamped text by comparing scrollHeight with clientHeight.
        let clamped_content_is_scrollable_overflow =
            is_line_clamp_container && computed_continue == continue_value::_WEBKIT_LEGACY;
        Self {
            run: run.clone(),
            root_cells,
            previous_line_data: previous_line_data
                .filter(|_| !aligns_content_in_block_axis(&NodeFacts::new(&run.pass, run.box_))),
            block_offset_of_current_block_container: Cell::new(None),
            margin_states: RefCell::new(vec![BlockMarginState::of_flow_root(run.box_).ignoring_quirky_margins(
                NodeFacts::new(&run.pass, run.box_).ignores_quirky_margins_at_its_edges(),
            )]),
            outside_marker_line: Cell::new(None),
            outside_marker_line_box_block_size_of_root: Cell::new(None),
            floats: RefCell::new(Vec::new()),
            parent_last_placed_in: Cell::new(None),
            deferred_float_sides: Cell::new(0),
            bands: RefCell::new(smallvec![FloatBand::above_every_float()]),
            lowest_left_margin_edge: Cell::new(None),
            lowest_right_margin_edge: Cell::new(None),
            lowest_floating_descendant_bottom_margin_edge: Cell::new(None),
            laid_out_block_size_of_box_avoiding_floats: Cell::new(None),
            float_reads: Cell::new(FloatReads::default()),
            in_flow_children_laid_out_ahead: RefCell::new(HashMap::default()),
            shiftable_placement: Cell::new(None),
            derived_baselines_of_root_box: Cell::new(DerivedBaselines::default()),
            trailing_collapsed_margin: Cell::new(None),
            table_box_in_wrapper_border_box_inline_size: Cell::new(None),
            table_box_in_wrapper_border_box_block_size: Cell::new(None),
            // NB: A table wrapper's run hands the inline layout of its table box on to the run of that box.
            table_inline_layout_of_child: Cell::new(
                inline_layout_of_child_table_box.map(|layout| (layout.table_box(), layout)),
            ),
            is_line_clamp_container,
            clamped_content_is_scrollable_overflow,
            // NB: Measurements at a definite inline size need the clamped block size, just like committed layout.
            max_lines: Cell::new(
                ((run.fragments.is_some() || root_cells.has_definite_inline_size)
                    && is_line_clamp_container
                    && style.max_lines() > 0)
                    .then_some(style.max_lines() as usize),
            ),
            line_clamp_point_found: Cell::new(false),
            line_clamp_line_count: Cell::new(0),
            automatic_line_clamp_block_size: Cell::new(None),
            automatic_line_clamp_max_lines: Cell::new(None),
            automatic_line_clamp_block_size_exceeded: Cell::new(false),
            laying_out_invisible_line_clamp_content: Cell::new(false),
            break_mode: Cell::new(BreakMode::AllBreaks),
            column_inline_items: OnceCell::new(),
            column_box_layouts: OnceCell::new(),
            lowest_column_content_block_end_in_root: Cell::new(None),
            root_flow_children: RefCell::new(Vec::new()),
            root_lines: RefCell::new(used_values::LineDataState::Empty),
            column_early_breaks: RefCell::new(ColumnEarlyBreaks::default()),
            multicol_automatic_content_block_size: Cell::new(None),
            multicol_layout_data: Cell::new(None),
            discard_block_start_margin_of_next_child: Cell::new(false),
            fragmentainer_has_content: Cell::new(false),
            propagated_break_values: RefCell::new(HashMap::default()),
            pending_continuation_token: RefCell::new(None),
            incoming_container_token: RefCell::new(None),
            break_before_child_is_avoided: Cell::new(None),
        }
    }

    pub(crate) fn register_line_for_line_clamp(
        &self,
        container: Node,
        line: &mut line_box::LineBoxData,
        has_immediate_continuation: bool,
        line_block_end_in_bfc_root: CssPixels,
    ) -> bool {
        // https://drafts.csswg.org/css-overflow-4/#max-lines
        // If the box is a line-clamp container, its line-based clamp point is set to the first possible clamp point
        // after its Nth descendant in-flow line box.
        if self.line_clamp_point_found.get() || !self.is_line_clamp_container {
            return false;
        }
        let line_count = self.line_clamp_line_count.get() + 1;
        self.line_clamp_line_count.set(line_count);

        if let Some(automatic_block_size) = self.automatic_line_clamp_block_size.get() {
            if !self.automatic_line_clamp_block_size_exceeded.get() {
                if line_block_end_in_bfc_root <= automatic_block_size {
                    self.automatic_line_clamp_max_lines.set(Some(line_count));
                } else {
                    self.automatic_line_clamp_block_size_exceeded.set(true);
                    if self.automatic_line_clamp_max_lines.get().is_none() {
                        self.automatic_line_clamp_max_lines.set(Some(0));
                    }
                }
            }
            return false;
        }

        let Some(max_lines) = self.max_lines.get() else {
            return false;
        };
        if line_count != max_lines {
            return false;
        }
        let clamp_anchor = line
            .visible_fragments()
            .next_back()
            .map_or(container, |fragment| fragment.layout_node);
        let future_content = self.line_clamp_has_future_content(clamp_anchor);
        if has_immediate_continuation || future_content.is_some() {
            self.line_clamp_point_found.set(true);
        }
        has_immediate_continuation || future_content == Some(true)
    }
    pub(crate) fn has_line_clamp(&self) -> bool {
        self.is_line_clamp_container
    }
    pub(crate) fn clamped_content_is_scrollable_overflow(&self) -> bool {
        self.clamped_content_is_scrollable_overflow
    }
    pub(crate) fn line_clamp_reached(&self) -> bool {
        let reached = self.has_line_clamp() && self.line_clamp_point_found.get();
        reached && !self.laying_out_invisible_line_clamp_content.get()
    }

    #[inline]
    fn facts(&self, node: Node) -> NodeFacts<'_> {
        NodeFacts::new(&self.run.pass, node)
    }

    #[inline]
    fn style(&self, node: Node) -> StyleValues<'pass> {
        StyleValues::for_node(&self.run.pass, node)
    }

    /// Keeps `layout`, the inline layout of the table box inside `child`, for the run of `child`.
    fn keep_table_inline_layout_of(&self, child: Node, layout: table_formatting_context::TableInlineLayout) {
        self.table_inline_layout_of_child
            .set(Some((child, std::sync::Arc::new(layout))));
    }

    /// The inline layout of the table box inside `child` this formatting context keeps for the run of `child`, if any.
    pub(crate) fn take_table_inline_layout_of(
        &self,
        child: Node,
    ) -> Option<std::sync::Arc<table_formatting_context::TableInlineLayout>> {
        take_table_inline_layout_kept_for(&self.table_inline_layout_of_child, child)
    }

    /// The run's root, as the block container of the boxes laid out in it.
    fn root_block_container(&self) -> BlockContainer {
        BlockContainer::root_of(&self.run, self.root_cells)
    }

    fn next_sibling(&self, node: Node) -> Node {
        self.run.pass.next_sibling(node)
    }

    fn containing_block(&self, node: Node) -> Node {
        self.run.pass.in_flow_containing_block(node)
    }

    /// The boxes among the children of `node`.
    fn children(&self, node: Node) -> impl Iterator<Item = Node> + '_ {
        self.run.pass.children(node).filter(|&child| self.facts(child).is_box())
    }

    fn is_ancestor_of(&self, ancestor: Node, node: Node) -> bool {
        self.run.pass.is_ancestor(ancestor, node, self.run.box_)
    }

    fn is_inclusive_ancestor_of(&self, ancestor: Node, node: Node) -> bool {
        ancestor == node || self.is_ancestor_of(ancestor, node)
    }

    /// The margin state of the innermost block container whose contents this flow is laying out.
    fn margin_state(&self) -> std::cell::Ref<'_, BlockMarginState> {
        std::cell::Ref::map(self.margin_states.borrow(), |states| {
            states.last().expect("the flow of the run's root has a margin state")
        })
    }

    fn margin_state_mut(&self) -> std::cell::RefMut<'_, BlockMarginState> {
        std::cell::RefMut::map(self.margin_states.borrow_mut(), |states| {
            states
                .last_mut()
                .expect("the flow of the run's root has a margin state")
        })
    }

    fn enter_margin_state_of_contents(&self, contents: BlockMarginState) {
        self.margin_states.borrow_mut().push(contents);
    }

    /// Leaves the margin state of the contents of `block_container`, and returns what they left in it.
    fn leave_margin_state_of_contents(&self, block_container: Node) -> BlockMarginState {
        let mut states = self.margin_states.borrow_mut();
        assert!(states.len() > 1, "the flow of the run's root keeps its margin state");
        let contents = states.pop().expect("a block container's contents have a margin state");
        debug_assert!(contents.block_container == block_container);
        contents
    }

    /// Collapses the margins after a block-level box of this flow: what the contents of the box left in their margin
    /// state, where the box has contents in this flow, and its block-end margin.
    fn collapse_margins_after_block_level_box(
        &self,
        margins_left_by_contents: Option<&BlockMarginState>,
        collapses_through: bool,
        continues_in_next_fragment: bool,
        margin_bottom: CssPixels,
        margin_bottom_is_quirky: bool,
    ) {
        self.margin_state_mut().collapse_margins_after_block_level_box(
            margins_left_by_contents,
            collapses_through,
            continues_in_next_fragment,
            margin_bottom,
            margin_bottom_is_quirky,
        );
    }

    /// Moves the flow past a block-level box whose border box ends at `border_box_block_end`, and collapses the
    /// margins after it. Margins that collapse through the box leave the flow where it is. And where they would but
    /// for its clearance, the flow goes on from where the margins of the box began, `margins_after_clearance` before
    /// its block end.
    #[allow(clippy::too_many_arguments)]
    fn move_flow_past_block_level_box(
        &self,
        border_box_block_end: CssPixels,
        margins_left_by_contents: Option<&BlockMarginState>,
        collapses_through: bool,
        margins_after_clearance: Option<CollapsedMargins>,
        continues_in_next_fragment: bool,
        margin_bottom: CssPixels,
        margin_bottom_is_quirky: bool,
    ) {
        if let Some(margins_after_clearance) = margins_after_clearance {
            self.block_offset_of_current_block_container
                .set(Some(border_box_block_end - margins_after_clearance.collapsed_margin()));
            self.margin_state_mut().collapse_margins_through_box_with_clearance(
                margins_after_clearance,
                margins_left_by_contents,
                margin_bottom,
            );
            return;
        }
        if !collapses_through {
            self.block_offset_of_current_block_container
                .set(Some(border_box_block_end));
        }
        self.collapse_margins_after_block_level_box(
            margins_left_by_contents,
            collapses_through,
            continues_in_next_fragment,
            margin_bottom,
            margin_bottom_is_quirky,
        );
    }

    /// The margin this flow leaves past the block end of a block-level box, which collapsing the margins after the box
    /// answers (see [`BlockMarginState::collapse_margins_after_block_level_box`]), before they are collapsed.
    /// `contents_are_in_this_flow` says if the innermost margin state is that of the box's contents.
    fn block_end_margin_collapsed_after_block_level_box(
        &self,
        contents_are_in_this_flow: bool,
        collapses_through: bool,
        margins_after_clearance: Option<CollapsedMargins>,
        continues_in_next_fragment: bool,
        margin_bottom: CssPixels,
        margin_bottom_is_quirky: bool,
    ) -> CssPixels {
        let states = self.margin_states.borrow();
        let (enclosing, margins_left_by_contents) = if contents_are_in_this_flow {
            let [.., enclosing, contents] = states.as_slice() else {
                panic!("a block container's contents have a margin state of their own");
            };
            (enclosing, Some(contents))
        } else {
            (states.last().expect("a flow has a margin state"), None)
        };
        let mut margin_state = enclosing.clone();
        match margins_after_clearance {
            Some(margins_after_clearance) => margin_state.collapse_margins_through_box_with_clearance(
                margins_after_clearance,
                margins_left_by_contents,
                margin_bottom,
            ),
            None => margin_state.collapse_margins_after_block_level_box(
                margins_left_by_contents,
                collapses_through,
                continues_in_next_fragment,
                margin_bottom,
                margin_bottom_is_quirky,
            ),
        }
    }

    /// Takes out the top margin group of the innermost margin state, whose margins collapse into the block-start margin
    /// of its block container, and returns it with that margin, collapsed with the margins before the container.
    fn resolve_own_top_margin_group(&self) -> (TopMarginGroup, CssPixels) {
        let mut states = self.margin_states.borrow_mut();
        let [.., enclosing, contents] = states.as_mut_slice() else {
            panic!("a block container's contents have a margin state of their own");
        };
        let group = contents.take_own_top_margin_group();
        (group, enclosing.block_start_margin_collapsing(group))
    }

    #[inline]
    pub(crate) fn sizing(&self) -> sizing_context::SizingContext<'pass, '_> {
        sizing_context::SizingContext::new(self.run.state, self.run.pass)
    }

    /// The sizes, size constraints and box sides of `child`, a box this block formatting context sizes.
    fn metrics_of(&self, child: ChildSizedHere<'_>) -> used_values::RootInputCells {
        match child.sized_in {
            SizedIn::LaidOutHere(cells) | SizedIn::CellsAheadOfItsRun(cells) => cells.get(),
        }
    }

    fn update_cells_of(&self, child: ChildSizedHere<'_>, update: impl FnOnce(&mut used_values::RootInputCells)) {
        match child.sized_in {
            SizedIn::LaidOutHere(cells) | SizedIn::CellsAheadOfItsRun(cells) => cells.update_cells(update),
        }
    }

    /// The cells `child` is laid out in, a box this block formatting context lays out itself.
    #[track_caller]
    fn cells_laid_out_here<'cells>(&self, child: ChildSizedHere<'cells>) -> &'cells Cell<used_values::RootInputCells> {
        child
            .cells_laid_out_here()
            .unwrap_or_else(|| panic!("{:?} is sized ahead of its run, not laid out here", child.node))
    }

    /// `child`, a box this block formatting context lays out itself, as a box its sizing steps size there.
    #[track_caller]
    fn sized_cells_of<'cells>(&self, child: ChildSizedHere<'cells>) -> sizing_context::SizedCells<'cells> {
        sizing_context::SizedCells::new(child.node, self.cells_laid_out_here(child), self.run.pass.frame)
    }

    fn register_contained_abspos_child(&self, node: Node, block_offset: CssPixels, block_container: BlockContainer) {
        let coordinate_space_box = block_container.node;
        // https://drafts.csswg.org/css-position-3/#staticpos-rect
        // The static-position rectangle is a zero-thickness rectangle spanning between the inline-axis sides of the
        // box’s static-position containing block and positioned at its block-start static position (see CSS2§10.6.4).
        let static_position = abspos_inputs::StaticPositionRect {
            rect: geometry::LogicalRect {
                offset: geometry::LogicalOffset {
                    inline_offset: CssPixels::default(),
                    block_offset,
                },
                size: geometry::LogicalSize {
                    inline_size: block_container.cells.content_inline_size,
                    block_size: CssPixels::default(),
                },
            },
            inline_alignment: if self.style(coordinate_space_box).direction() == direction::RTL {
                AxisEdge::End
            } else {
                AxisEdge::Start
            },
            block_alignment: AxisEdge::Start,
            alignment_derives_from_own_computed_values: false,
        };
        formatting_context::register_contained_abspos_child(
            &self.run.pass,
            self.run.fragments,
            coordinate_space_box,
            node,
            static_position,
            None,
        );
    }

    /// Folds what `block_container` takes from `child` into the summary of the children laid out before it.
    fn fold_in_child(
        &self,
        summary: &mut ChildrenSummary,
        block_container: Node,
        child: Node,
        outcome: Option<&BlockLevelBoxOutcome>,
    ) {
        let container_facts = self.facts(block_container);
        if container_facts.is_list_item_box() && container_facts.list_item_marker() == child {
            summary.includes_list_item_marker = true;
        }
        let Some(outcome) = outcome else {
            return;
        };
        if block_container == self.run.box_ {
            self.root_flow_children
                .borrow_mut()
                .push(RootFlowChild::of(child, outcome));
        }
        if formatting_context::child_gives_container_baselines(&self.run.pass, block_container, child) {
            summary
                .baselines
                .fold_in_later_child(outcome.baselines_in_containing_block);
        }
        if outcome.is_placed {
            summary.include_placed_child(outcome.border_box_block_end());
        }
        let child_facts = self.facts(child);
        if !child_facts.is_floating_or_absolutely_positioned() && !outcome.collapses_through {
            summary.has_child_whose_margins_do_not_collapse_through = true;
        }
        // https://drafts.csswg.org/css-overflow-4/#line-clamp-containers
        // If a block container contains a clamp point, within itself or in any of its descendants, its automatic block
        // size will not take into account any invisible boxes, nor any clipped float.
        if !child_facts.is_absolutely_positioned()
            && !child_facts.is_floating()
            && !child_facts.is_list_item_marker_box()
            && !outcome.is_invisible_for_line_clamp
            && !outcome.collapses_through
        {
            summary.last_in_flow_child = Some(LastInFlowChild {
                border_box_block_end: outcome.border_box_block_end(),
                margin_bottom: outcome.margin_bottom(),
                collapsed_margin_after_clearance: outcome.collapsed_margin_after_clearance,
            });
        }
    }

    fn record_derived_baselines_of_root_box(&self, baselines: DerivedBaselines) {
        self.derived_baselines_of_root_box.set(baselines);
    }

    fn derived_baselines_of_root_box(&self) -> DerivedBaselines {
        self.derived_baselines_of_root_box.get()
    }

    /// Resolves the insets of `node`, an in-flow child of `block_container`, keeps them for the box and returns them.
    fn compute_inset(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        block_container: BlockContainer,
    ) -> abspos_engine::InFlowBoxInsets {
        let block_container_cells = block_container.cells;
        abspos_engine::compute_inset_native(
            run,
            node,
            &block_container_cells,
            geometry::LogicalSize {
                inline_size: block_container_cells.content_inline_size,
                block_size: block_container_cells.content_block_size,
            },
            block_container.percentage_block_insets_have_definite_basis,
        )
    }

    fn containing_block_rect(&self, block_container: BlockContainer, position: FfiCssPixelPoint) -> CssPixelRect {
        let cells = block_container.cells;
        CssPixelRect {
            x: position.x,
            y: position.y,
            width: cells.content_inline_size,
            height: cells.content_block_size,
        }
    }

    fn margin_box_rect(metrics: &impl BoxMetricCells) -> CssPixelRect {
        // NB: Negative margins shrink the margin box, down to no width or height at all, so that it intrudes on
        //     nothing.
        let left = metrics.margin_left() + metrics.border_box_left(false);
        let right = metrics.margin_right() + metrics.border_box_right(false);
        let block_start = -metrics.margin_box_top(false);
        let block_end = (metrics.content_block_size() + metrics.margin_box_bottom(false)).max(block_start);
        CssPixelRect {
            x: -left,
            y: block_start,
            width: left + metrics.content_inline_size() + right,
            height: block_end - block_start,
        }
    }

    fn resolve_vertical_box_model_metrics(
        &self,
        sized_child: ChildSizedHere<'_>,
        containing_block_inline_size: CssPixels,
        constraints: ContainingBlockConstraints,
    ) {
        let node = sized_child.node;
        let style = self.style(node);
        let padding_basis = self.padding_percentage_basis(node, &style, containing_block_inline_size, constraints);
        self.update_cells_of(sized_child, |cells| {
            cells.resolve_vertical_box_model(&style, containing_block_inline_size);
            if padding_basis != containing_block_inline_size {
                cells.padding_top = style.padding_top().to_px(padding_basis);
                cells.padding_bottom = style.padding_bottom().to_px(padding_basis);
            }
        });
    }

    /// The inline size that percentages on the padding of `node` resolve against. A table box takes its padding
    /// percentages from the table wrapper box's containing block, whose constraints the wrapper passes through to it,
    /// rather than from the wrapper itself.
    fn padding_percentage_basis(
        &self,
        node: Node,
        style: &StyleValues<'_>,
        containing_block_inline_size: CssPixels,
        constraints: ContainingBlockConstraints,
    ) -> CssPixels {
        if style.display().is_table_inside()
            && self.facts(self.containing_block(node)).is_table_wrapper()
            && let Some(basis) = constraints.percentage_basis_inline_size
        {
            return basis;
        }
        containing_block_inline_size
    }

    fn box_should_avoid_floats_because_it_establishes_fc(&self, node: Node) -> bool {
        box_avoids_floats_because_it_establishes_formatting_context(&self.run.pass, node)
    }

    /// The definite inline space left for this box after the float bands that intrude at its position are subtracted,
    /// including the negative-margin adjustment; None when the space is not definite or the box may overlap floats.
    /// This is the parent-owned half of block-level inline sizing — it needs the flow position and the live float
    /// bands. With `measure_over_border_box`, `content_position_in_root` is the box's own content position, and the
    /// floats beside its border box count, as the check that moves it below them measures them.
    fn float_reduced_inline_opportunity(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        content_position_in_root: FfiCssPixelPoint,
        measure_over_border_box: bool,
    ) -> Option<CssPixels> {
        let node = sized_child.node;
        if !matches!(available_space.inline_size, AvailableSize::Definite(_))
            || !self.box_should_avoid_floats_because_it_establishes_fc(node)
        {
            return None;
        }
        let style = self.style(node);
        let available_inline_size = available_space.inline_size.to_px_or_zero();
        let metrics = self.metrics_of(sized_child);
        let (border_box_block_size, block_size_is_unresolved) = self.block_extent_of_box_avoiding_floats(sized_child);
        let box_in_root_rect = if measure_over_border_box {
            CssPixelRect {
                x: content_position_in_root.x,
                y: content_position_in_root.y - metrics.border_box_top(false),
                width: available_inline_size,
                height: border_box_block_size,
            }
        } else {
            CssPixelRect {
                x: content_position_in_root.x,
                y: content_position_in_root.y,
                width: available_inline_size,
                height: metrics.content_block_size(),
            }
        };
        // NB: The box avoids every float beside it, so this takes the deepest intrusions over its block size.
        let band = if measure_over_border_box {
            self.band_beside_border_box(
                box_in_root_rect.y,
                box_in_root_rect.bottom(),
                content_position_in_root.y,
                block_size_is_unresolved,
            )
        } else {
            self.merged_band(box_in_root_rect.y, box_in_root_rect.bottom())
        };
        let intrusion = self.intrusions_for_band_into_rect(band, box_in_root_rect);
        if intrusion.left <= CssPixels::default() && intrusion.right <= CssPixels::default() {
            return Some(available_inline_size);
        }
        // INTEROP: Like Chrome, the margins of the box may overlap the floats, so only the part of a positive margin
        //          that reaches past a float narrows the space next to it. Negative margins do not create additional
        //          space next to a float. The space for resolving an automatic inline size is the space next to the
        //          floats plus the margins, so that the resulting border box fills the space next to the floats.
        let zero = CssPixels::default();
        let margin_left = style.margin_left().to_px(available_inline_size);
        let margin_right = style.margin_right().to_px(available_inline_size);
        let opportunity = (available_inline_size
            - intrusion.left.max(margin_left.max(zero))
            - intrusion.right.max(margin_right.max(zero)))
        .max(zero);
        Some((opportunity + margin_left + margin_right).max(zero))
    }

    fn compute_inline_size(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        content_position_in_root: FfiCssPixelPoint,
    ) {
        let float_avoidance_inline_size =
            self.float_reduced_inline_opportunity(sized_child, available_space, content_position_in_root, false);
        let content_inline_size = self.resolve_root_inline_metrics_and_content_size(
            sized_child,
            available_space,
            constraints,
            float_avoidance_inline_size,
        );
        if let Some(content_inline_size) = content_inline_size {
            self.update_cells_of(sized_child, |cells| cells.set_content_inline_size(content_inline_size));
        }
    }

    /// Resolves the inline size and the inline box model of `sized_child`, a block-level box in the flow that no float
    /// moves. Where the box avoids floats, `float_avoidance_inline_size` is the space it gets. Also notes whether the
    /// size follows from the style of the box and its layout input alone.
    fn resolve_inline_size_of_in_flow_box(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        float_avoidance_inline_size: Option<CssPixels>,
    ) {
        let content_sizes_asked_for_before = self.run.state.content_sizes_asked_for();
        let Some(content_inline_size) = self.resolve_root_inline_metrics_and_content_size(
            sized_child,
            available_space,
            constraints,
            float_avoidance_inline_size,
        ) else {
            return;
        };
        let follows_layout_input = self.inline_size_follows_layout_input(
            sized_child,
            available_space,
            float_avoidance_inline_size.is_some(),
            content_sizes_asked_for_before,
        );
        // NB: Without a float beside the box, the second answer is the first.
        let follows_layout_input_and_floats = follows_layout_input
            || float_avoidance_inline_size.is_some()
                && self.inline_size_follows_layout_input(
                    sized_child,
                    available_space,
                    false,
                    content_sizes_asked_for_before,
                );
        self.update_cells_of(sized_child, |cells| {
            cells.set_content_inline_size(content_inline_size);
            cells.note_size_follows_layout_input(fragment_tree::SizeHeld::INLINE, follows_layout_input);
            cells.note_size_follows_layout_input(
                fragment_tree::SizeHeld::INLINE_BESIDE_FLOATS,
                follows_layout_input_and_floats,
            );
        });
    }

    /// Whether the inline size this flow resolved for `node`, a block-level box in the flow, follows from the style of
    /// the box and its layout input alone:
    /// - Resolving it asked for no size of its contents. `content_sizes_asked_for_before` is the count of such asks
    ///   from before the size was resolved.
    /// - The floats beside the box had no say in it. `avoids_floats` says that it was resolved for the space beside
    ///   them.
    /// - The box takes its inline size the usual way. A table wrapper takes that of its table, a replaced box its
    ///   natural size, and a box with a preferred aspect ratio may take it from its block size.
    fn inline_size_follows_layout_input(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        avoids_floats: bool,
        content_sizes_asked_for_before: u64,
    ) -> bool {
        let node = sized_child.node;
        let facts = self.facts(node);
        let style = self.style(node);
        let sizing = self.sizing();
        // NB: The space beside floats gives a box its automatic inline size, and is what a stretch size fills. The
        //     box that the viewport lays out is the root of the document, and no box is beside it.
        let floats_have_no_say = !avoids_floats
            || self.facts(self.run.pass.parent(node)).is_viewport()
            || !(sizing.should_treat_inline_size_as_auto(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space,
            ) || style.width().is_stretch()
                || style.min_width().is_stretch()
                || style.max_width().is_stretch());
        floats_have_no_say
            && matches!(available_space.inline_size, AvailableSize::Definite(_))
            && self.run.state.content_sizes_asked_for() == content_sizes_asked_for_before
            && !facts.is_table_wrapper()
            && !facts.is_table_box()
            && !facts.is_replaced_box()
            && !facts.has_preferred_aspect_ratio()
            && !sizing.establishes_orthogonal_flow(node)
    }

    /// What the layout of the contents of `node`, and of the boxes after it, cannot change. `node` is a box that this
    /// flow places in its flow with the cells `metrics`. It holds the sizes that its sizing steps took from its style
    /// and layout input alone, and its place where `keeps_margins_apart` says that no margin collapses through it.
    /// Only a horizontal flow that is not fragmented holds anything.
    fn size_held_by_in_flow_box(
        &self,
        sized_child: ChildSizedHere<'_>,
        metrics: &used_values::RootInputCells,
        keeps_margins_apart: bool,
        depends_on_percentage_block_size: bool,
        border_box_block_start_in_root: Option<CssPixels>,
    ) -> fragment_tree::SizeHeld {
        use fragment_tree::SizeHeld;
        let node = sized_child.node;
        if self.run.pass.frame != geometry::Frame::PHYSICAL || self.run.fragmentainer.is_some() {
            return SizeHeld::NONE;
        }
        let facts = self.facts(node);
        if facts.is_floating() || facts.is_absolutely_positioned() {
            return SizeHeld::NONE;
        }
        // NB: `metrics` are the cells that the run of the box handed back, with what its own sizing steps found. This
        //     flow sized the box in its own cells before that. What it found then holds for each size the run kept.
        let sized_here = self.metrics_of(sized_child);
        let found_here = sized_here.sizes_following_layout_input();
        let mut held = metrics.sizes_following_layout_input();
        if sized_here.content_inline_size == metrics.content_inline_size {
            for inline_size in [SizeHeld::INLINE, SizeHeld::INLINE_BESIDE_FLOATS] {
                if found_here.holds(inline_size) {
                    held = held.with(inline_size);
                }
            }
        }
        if found_here.holds(SizeHeld::BLOCK) && sized_here.content_block_size == metrics.content_block_size {
            held = held.with(SizeHeld::BLOCK);
        }
        let style = self.style(node);
        if depends_on_percentage_block_size || self.own_style_takes_in_block_size_of_containing_block(node) {
            held = held.with(SizeHeld::TAKES_IN_BLOCK_SIZE_OF_CONTAINING_BLOCK);
        }
        let avoids_floats = self.box_should_avoid_floats_because_it_establishes_fc(node);
        if avoids_floats {
            held = held.with(SizeHeld::SEALED);
        }
        // NB: A box that avoids floats goes where its block size fits beside them, and takes its inline size from the
        //     space it finds there. So where a float ends at or past its block start, its contents have a say in its
        //     place and its inline size.
        let contents_have_a_say_in_place =
            avoids_floats && !held.holds(SizeHeld::BLOCK) && self.a_float_ends_past(border_box_block_start_in_root);
        if contents_have_a_say_in_place {
            held = held.without(SizeHeld::INLINE_BESIDE_FLOATS);
            if style.width().is_auto() {
                held = held.without(SizeHeld::INLINE);
            }
        }
        // NB: A box that lays its contents out against its own block size may move them once it knows that size.
        if keeps_margins_apart
            && !contents_have_a_say_in_place
            && !self.containing_block_lays_out_content_against_its_own_block_size(node)
        {
            held = held.with(SizeHeld::PLACE_IN_FLOW);
        }
        held
    }

    /// Whether the containing block of the in-flow box `node` lays its contents out against its own block size.
    fn containing_block_lays_out_content_against_its_own_block_size(&self, node: Node) -> bool {
        // OPTIMIZATION: The in-flow boxes of one parent have one containing block, and a flow places them one after
        //               the other. So the answer for the last parent is kept.
        let parent = self.run.pass.parent(node);
        if let Some((last_parent, answer)) = self.parent_last_placed_in.get()
            && last_parent == parent
        {
            return answer;
        }
        let answer = root_lays_out_content_against_its_own_block_size(&self.sizing(), self.containing_block(node));
        self.parent_last_placed_in.set(Some((parent, answer)));
        answer
    }

    /// Whether the style of `node` has a size or a place take in the block size of its containing block: a percentage
    /// or a stretch block size, or a percentage inset in the block axis, which moves a relatively positioned box.
    fn own_style_takes_in_block_size_of_containing_block(&self, node: Node) -> bool {
        let style = self.style(node);
        // OPTIMIZATION: This runs for every box that a flow places. So it reads the sizes as the style gives them,
        //               which no anchor resolves for a box in the flow or a float, and it looks at the insets only
        //               where the box is positioned.
        let is_positioned = self
            .facts(node)
            .computed_values_view_if_styled()
            .is_some_and(|style| style.position() != crate::css::css_enums::positioning::STATIC);
        self.sizing().own_style_depends_on_percentage_block_size(node)
            || [
                style.unresolved_height(),
                style.unresolved_min_height(),
                style.unresolved_max_height(),
            ]
            .iter()
            .any(|size| size.is_stretch() || size.calc_size().is_some())
            || (is_positioned
                && (style.inset_top().contains_percentage() || style.inset_bottom().contains_percentage()))
    }

    /// Whether a float of this flow root ends at or past `block_start_in_root`. A box that avoids floats may have
    /// moved down to where a float ends, and would go back up if it were shorter. Where no block start is given,
    /// whether the root has a float at all.
    fn a_float_ends_past(&self, block_start_in_root: Option<CssPixels>) -> bool {
        self.floats.borrow().iter().any(|floating_box| {
            block_start_in_root.is_none_or(|block_start| {
                floating_box.margin_box_rect_in_root_coordinate_space.bottom()
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_)
                    >= block_start
            })
        })
    }

    fn resolve_root_inline_metrics_and_content_size(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        float_avoidance_inline_size: Option<CssPixels>,
    ) -> Option<CssPixels> {
        let node = sized_child.node;
        let facts = self.facts(node);
        let style = self.style(node);
        let mut remaining_available_space = available_space;
        if let Some(remaining_inline_size) = float_avoidance_inline_size {
            remaining_available_space.inline_size = AvailableSize::definite(remaining_inline_size);
        }

        let sizing = self.sizing();
        let available_inline_size = available_space.inline_size.to_px_or_zero();
        let calculate_inner_inline_size = |size: &ComputedSize| {
            if size.is_stretch()
                && let Some(remaining_inline_size) = float_avoidance_inline_size
            {
                // https://drafts.csswg.org/css-sizing-3/#stretch-fit-sizing
                // For in-flow block-level boxes that form an independent formatting context, use the space available
                // to line boxes (i.e. excluding floats) in place of the containing block's inline size.
                let stretch_fit_size = sizing.stretch_fit_inner_size(
                    sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                    SizingAxis::Inline,
                    remaining_inline_size,
                    constraints,
                );
                return sizing.resolve_calc_size(
                    sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                    SizingAxis::Inline,
                    size,
                    stretch_fit_size,
                    constraints.percentage_basis_inline_size,
                );
            }
            sizing.calculate_inner_inline_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space.inline_size,
                size,
                constraints,
            )
        };
        let sized_as_replaced = sizing.box_is_sized_as_replaced_element(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
            constraints,
        );
        let replaced_inline_size = sized_as_replaced.then(|| {
            // 10.3.4 Block-level, replaced elements in normal flow:
            // the used value of 'width' is determined as for inline replaced
            // elements; the non-replaced rules below then resolve the
            // margins. Replaced sizing consults the box's own used metrics,
            // so they are written first.
            self.update_cells_of(sized_child, |cells| {
                cells.resolve_horizontal_box_model(&style, available_inline_size);
            });
            // NB: Replaced element sizing does not know about the floats a stretch inline size avoids.
            if style.width().is_stretch() && float_avoidance_inline_size.is_some() {
                return calculate_inner_inline_size(style.width());
            }
            sizing.compute_inline_size_for_replaced_element(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space,
                constraints,
            )
        });
        if sized_as_replaced && facts.is_floating() {
            // 10.3.6 Floating, replaced elements:
            // https://www.w3.org/TR/CSS22/visudet.html#float-replaced-width
            return replaced_inline_size;
        }

        if facts.is_floating() {
            // 10.3.5 Floating, non-replaced elements:
            // https://www.w3.org/TR/CSS22/visudet.html#float-width
            return Some(self.compute_floating_root_inline_sizes(sized_child, available_space, constraints));
        }

        let mut margin_left_is_auto = style.margin_left().is_auto();
        let mut margin_right_is_auto = style.margin_right().is_auto();
        let mut margin_left = style.margin_left().to_px(available_inline_size);
        let mut margin_right = style.margin_right().to_px(available_inline_size);
        let padding_basis = self.padding_percentage_basis(node, &style, available_inline_size, constraints);
        let padding_left = style.padding_left().to_px(padding_basis);
        let padding_right = style.padding_right().to_px(padding_basis);
        let border_left_width = style.border_left_width();
        let border_right_width = style.border_right_width();
        self.update_cells_of(sized_child, |cells| {
            cells.margin_left = margin_left;
            cells.margin_right = margin_right;
            cells.border_left = border_left_width;
            cells.border_right = border_right_width;
            cells.padding_left = padding_left;
            cells.padding_right = padding_right;
        });
        // An auto margin that is not honoured resolves to zero and stops taking part in the remaining steps.
        fn zero_out_auto_margin(margin: &mut CssPixels, is_auto: &mut bool) {
            if *is_auto {
                *margin = CssPixels::default();
                *is_auto = false;
            }
        }

        let remaining_inline_size = remaining_available_space.inline_size.to_px_or_zero();
        let containing_block = self.containing_block(node);
        let containing_block_direction = self.style(containing_block).direction();
        let is_auto_sized_legend = style.width().is_auto()
            && self.facts(containing_block).is_fieldset_box()
            && self.facts(containing_block).rendered_legend() == node;
        let computed_margin_left = style.margin_left();
        let computed_margin_right = style.margin_right();
        // NB: A box that establishes an orthogonal flow and has an automatic inline size is sized to its content, not
        //     over-constrained: its margins keep their values, unless the line-right margin has to place it at the
        //     inline start of a right-to-left containing block.
        let is_content_sized_orthogonal_flow = sizing.establishes_orthogonal_flow(node)
            && sizing.should_treat_inline_size_as_auto(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space,
            );
        let compute = |input: Option<CssPixels>,
                       margin_left: &mut CssPixels,
                       margin_right: &mut CssPixels,
                       margin_left_is_auto: &mut bool,
                       margin_right_is_auto: &mut bool|
         -> Option<CssPixels> {
            *margin_left = computed_margin_left.to_px(available_inline_size);
            *margin_right = computed_margin_right.to_px(available_inline_size);
            *margin_left_is_auto = computed_margin_left.is_auto();
            *margin_right_is_auto = computed_margin_right.is_auto();
            let mut inline_size = input;
            let mut total = border_left_width
                + border_right_width
                + *margin_left
                + padding_left
                + inline_size.unwrap_or_default()
                + padding_right
                + *margin_right;

            // NB: The table box of an inline-level table keeps its inline-level display, but its wrapper holds it as a
            //     block-level box, so it takes the wrapper's inline size as one would.
            let sized_as_block_level = !facts.is_inline()
                || (facts.is_table_box() && matches!(available_space.inline_size, AvailableSize::Definite(_)));
            if sized_as_block_level {
                // 10.3.3 Block-level, non-replaced elements in normal flow
                // If 'width' is not 'auto' and 'border-left-width' + 'padding-left' + 'width' + 'padding-right' +
                // 'border-right-width' (plus any of 'margin-left' or 'margin-right' that are not 'auto') is larger than the
                // width of the containing block, then any 'auto' values for 'margin-left' or 'margin-right' are, for the
                // following rules, treated as zero.
                if inline_size.is_some() && total > remaining_inline_size {
                    zero_out_auto_margin(margin_left, margin_left_is_auto);
                    zero_out_auto_margin(margin_right, margin_right_is_auto);
                    total = border_left_width
                        + border_right_width
                        + *margin_left
                        + padding_left
                        + inline_size.unwrap_or_default()
                        + padding_right
                        + *margin_right;
                }

                // 10.3.3 cont'd.
                let underflow = remaining_inline_size - total;
                if inline_size.is_none() {
                    zero_out_auto_margin(margin_left, margin_left_is_auto);
                    zero_out_auto_margin(margin_right, margin_right_is_auto);
                    debug_assert!(matches!(available_space.inline_size, AvailableSize::Definite(_)));
                    inline_size = Some(underflow.max(CssPixels::default()));
                } else if !*margin_left_is_auto && !*margin_right_is_auto {
                    if containing_block_direction == direction::RTL {
                        *margin_left += underflow;
                    } else if !is_content_sized_orthogonal_flow && !is_auto_sized_legend {
                        *margin_right += underflow;
                    }
                } else if !*margin_left_is_auto && *margin_right_is_auto {
                    *margin_right = underflow;
                    *margin_right_is_auto = false;
                } else if *margin_left_is_auto && !*margin_right_is_auto {
                    *margin_left = underflow;
                    *margin_left_is_auto = false;
                } else {
                    let half = underflow / 2;
                    *margin_left = half;
                    *margin_right = half;
                    *margin_left_is_auto = false;
                    *margin_right_is_auto = false;
                }
            }
            inline_size
        };

        let input_inline_size = if sized_as_replaced {
            // NOTE: Replaced elements had their inline size calculated independently above.
            //       We use that inline size as the input here to ensure that margins get resolved.
            replaced_inline_size
        } else if is_auto_sized_legend {
            // https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements
            // If the computed value of 'inline-size' is 'auto', then the used value is the fit-content inline size.
            Some(sizing.calculate_fit_content_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                SizingAxis::Inline,
                remaining_available_space,
                constraints,
            ))
        } else if facts.is_table_wrapper() {
            // NB: An auto-width table shrinks to fit the space next to floats. A table with a specified width does not,
            //     so its percentages resolve against the containing block instead. Either way, the wrapper reports the
            //     real size of the table, so that a table too wide for the space next to floats is placed below them.
            let table_has_specified_inline_size = !self.style(sizing.table_box_inside_wrapper(node)).width().is_auto();
            let (inline_size, table_inline_layout) = sizing.compute_table_box_inline_size_inside_wrapper(
                node,
                remaining_available_space,
                constraints,
                table_has_specified_inline_size.then_some(available_inline_size),
                formatting_context::TableWrapperInlineSizeMode::ShrinkToAvailableInlineSize,
            );
            if node != self.run.box_ {
                self.keep_table_inline_layout_of(node, table_inline_layout);
            }
            Some(inline_size)
        } else if facts.uses_button_layout() && style.width().is_auto() {
            // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
            // If the computed value of 'inline-size' is 'auto', then the used value is the fit-content inline size.
            Some(sizing.calculate_fit_content_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                SizingAxis::Inline,
                available_space,
                constraints,
            ))
        } else if is_content_sized_orthogonal_flow {
            // https://drafts.csswg.org/css-writing-modes-4/#orthogonal-shrink-to-fit
            // Note that this section requires that when a child box auto-sized in its block axis establishes an
            // orthogonal flow, the used block size of the child is calculated to fit its content
            Some(sizing.calculate_fit_content_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                SizingAxis::Inline,
                remaining_available_space,
                constraints,
            ))
        } else if sizing.should_treat_inline_size_as_auto(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
        ) {
            None
        } else {
            Some(calculate_inner_inline_size(style.width()))
        };

        // 1. The tentative used width is calculated (without 'min-width' and 'max-width')
        let mut used_inline_size = compute(
            input_inline_size,
            &mut margin_left,
            &mut margin_right,
            &mut margin_left_is_auto,
            &mut margin_right_is_auto,
        );

        // NB: A calc-size() with an auto basis resolves against the inline size auto gives the box.
        if style.width().is_auto()
            && style.width().calc_size().is_some()
            && let Some(auto_inline_size) = used_inline_size
        {
            let inline_size = sizing.resolve_calc_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                SizingAxis::Inline,
                style.width(),
                auto_inline_size,
                constraints.percentage_basis_inline_size,
            );
            used_inline_size = compute(
                Some(inline_size),
                &mut margin_left,
                &mut margin_right,
                &mut margin_left_is_auto,
                &mut margin_right_is_auto,
            );
        }

        // 2. The tentative used width is greater than 'max-width', the rules above are applied again,
        //    but this time using the computed value of 'max-width' as the computed value for 'width'.
        if !sizing.should_treat_max_inline_size_as_none(node, available_space.inline_size, constraints) {
            let max_inline_size = calculate_inner_inline_size(style.max_width());
            if used_inline_size.unwrap_or_default() > max_inline_size {
                used_inline_size = compute(
                    Some(max_inline_size),
                    &mut margin_left,
                    &mut margin_right,
                    &mut margin_left_is_auto,
                    &mut margin_right_is_auto,
                );
            }
        }

        if !sized_as_replaced
            && let Some(value) = used_inline_size
            && let Some(limits) = sizing.transferred_inline_size_limits(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space,
                constraints,
            )
        {
            let limited = limits.clamp(value);
            if limited != value {
                used_inline_size = compute(
                    Some(limited),
                    &mut margin_left,
                    &mut margin_right,
                    &mut margin_left_is_auto,
                    &mut margin_right_is_auto,
                );
            }
        }

        // 3. If the resulting width is smaller than 'min-width', the rules above are applied again,
        //    but this time using the value of 'min-width' as the computed value for 'width'.
        let min_width = style.min_width();
        if !crate::layout::sizing_context::is_plain_auto(min_width)
            && let Some(value) = used_inline_size
        {
            let min_inline_size = calculate_inner_inline_size(min_width);
            if value < min_inline_size {
                used_inline_size = compute(
                    Some(min_inline_size),
                    &mut margin_left,
                    &mut margin_right,
                    &mut margin_left_is_auto,
                    &mut margin_right_is_auto,
                );
            }
        }

        self.update_cells_of(sized_child, |cells| {
            cells.margin_left = margin_left;
            cells.margin_right = margin_right;
        });
        if sized_as_replaced {
            replaced_inline_size
        } else {
            used_inline_size
        }
    }

    fn compute_floating_root_inline_sizes(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
    ) -> CssPixels {
        let node = sized_child.node;
        // 10.3.5 Floating, non-replaced elements
        let style = self.style(node);
        let containing_block_inline_size = available_space.inline_size.to_px_or_zero();

        // If 'margin-left', or 'margin-right' are computed as 'auto', their used value is '0'.
        let margin_left = style.margin_left().to_px(containing_block_inline_size);
        let margin_right = style.margin_right().to_px(containing_block_inline_size);
        let padding_left = style.padding_left().to_px(containing_block_inline_size);
        let padding_right = style.padding_right().to_px(containing_block_inline_size);
        self.update_cells_of(sized_child, |cells| {
            cells.padding_left = padding_left;
            cells.padding_right = padding_right;
            cells.margin_left = margin_left;
            cells.margin_right = margin_right;
            cells.border_left = style.border_left_width();
            cells.border_right = style.border_right_width();
        });
        let sizing = self.sizing();
        let compute = |input: Option<CssPixels>| -> CssPixels {
            if let Some(value) = input {
                return value;
            }
            // If 'width' is computed as 'auto', the used value is the "shrink-to-fit" width.
            if matches!(available_space.inline_size, AvailableSize::Definite(_)) {
                // Find the available inline size: in this case, this is the inline size of the containing
                // block minus the used values of 'margin-left', 'border-left-width', 'padding-left',
                // 'padding-right', 'border-right-width', 'margin-right', and the widths of any relevant scroll bars.
                let available_inline_size = available_space.inline_size.to_px_or_zero()
                    - margin_left
                    - style.border_left_width()
                    - padding_left
                    - padding_right
                    - style.border_right_width()
                    - margin_right;
                // Then the shrink-to-fit inline size is:
                // min(max(preferred minimum inline size, available inline size), preferred inline size).
                let preferred = sizing.calculate_max_content_inline_size(
                    sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                    constraints,
                );
                if preferred <= available_inline_size {
                    preferred
                } else {
                    sizing
                        .calculate_min_content_inline_size(
                            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                            constraints,
                        )
                        .max(available_inline_size)
                        .min(preferred)
                }
            } else {
                // Fold the shrink-to-fit formula for an indefinite available inline size.
                sizing.calculate_max_content_inline_size(
                    sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                    constraints,
                )
            }
        };

        let input = if sizing.should_treat_inline_size_as_auto(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
        ) {
            None
        } else {
            Some(sizing.calculate_inner_inline_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space.inline_size,
                style.width(),
                constraints,
            ))
        };
        // 1. The tentative used width is calculated (without 'min-width' and 'max-width')
        let mut inline_size = compute(input);
        // 2. The tentative used width is greater than 'max-width', the rules above are applied again,
        //    but this time using the computed value of 'max-width' as the computed value for 'width'.
        if !sizing.should_treat_max_inline_size_as_none(node, available_space.inline_size, constraints) {
            let maximum = sizing.calculate_inner_inline_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space.inline_size,
                style.max_width(),
                constraints,
            );
            if inline_size > maximum {
                inline_size = compute(Some(maximum));
            }
        }
        if let Some(limits) = sizing.transferred_inline_size_limits(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
            constraints,
        ) {
            let limited = limits.clamp(inline_size);
            if limited != inline_size {
                inline_size = compute(Some(limited));
            }
        }
        // 3. If the resulting width is smaller than 'min-width', the rules above are applied again,
        //    but this time using the value of 'min-width' as the computed value for 'width'.
        if !crate::layout::sizing_context::is_plain_auto(style.min_width()) {
            let minimum = sizing.calculate_inner_inline_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space.inline_size,
                style.min_width(),
                constraints,
            );
            if inline_size < minimum {
                inline_size = compute(Some(minimum));
            }
        }
        inline_size
    }

    pub(crate) fn resolve_used_block_size_if_not_treated_as_auto(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
    ) {
        let node = sized_child.node;
        let resolved = self.sizing().used_block_size_if_not_treated_as_auto(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
            constraints,
        );
        if let Some(resolved) = resolved {
            self.update_cells_of(sized_child, |cells| resolved.apply_to_cells(cells));
        }
    }

    /// Resolves the block size of the box `sized_child` sizes where it is treated as automatic. `children` sums up the
    /// children of the box this flow laid out, where it laid them out. Returns the automatic block size it computed
    /// for the box, if it computed one.
    pub(crate) fn resolve_used_block_size_if_treated_as_auto(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        child_automatic_block_size: Option<CssPixels>,
        children: Option<&ChildrenSummary>,
    ) -> Option<CssPixels> {
        let node = sized_child.node;
        let automatic_block_size = Cell::new(None);
        let resolved = self.sizing().used_block_size_if_treated_as_auto(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
            constraints,
            child_automatic_block_size,
            || {
                let block_size = self.compute_automatic_block_size_for_block_level_element(
                    sized_child,
                    self.metrics_of(sized_child)
                        .available_inner_space_or_constraints_from(available_space),
                    constraints,
                    None,
                    children,
                );
                automatic_block_size.set(Some(block_size));
                block_size
            },
        );
        if let Some(resolved) = resolved {
            self.update_cells_of(sized_child, |cells| resolved.apply_to_cells(cells));
        }
        automatic_block_size.get()
    }

    fn band_index_at(&self, block_offset: CssPixels) -> usize {
        let bands = self.bands.borrow();
        assert!(!bands.is_empty());
        let mut index = 0;
        for (candidate, band) in bands.iter().enumerate().skip(1) {
            if band.block_start > block_offset {
                break;
            }
            index = candidate;
        }
        index
    }

    fn band_at(&self, block_offset: CssPixels) -> FloatBand {
        self.bands.borrow()[self.band_index_at(block_offset)]
    }

    fn note_float_read_from(&self, block_position_in_root: CssPixels) {
        let reads = self.float_reads.get();
        self.float_reads.set(FloatReads {
            block_start_in_root: Some(reads.block_start_in_root.map_or(block_position_in_root, |block_start| {
                block_start.min(block_position_in_root)
            })),
            before_top_margins_settled: reads.before_top_margins_settled
                || self.margin_state().has_open_top_margin_group(),
        });
    }

    fn note_float_read_before_top_margins_settled(&self) {
        self.float_reads.set(FloatReads {
            before_top_margins_settled: true,
            ..self.float_reads.get()
        });
    }

    pub(crate) fn next_float_band_block_start_after(&self, block_offset_in_root: CssPixels) -> Option<CssPixels> {
        self.note_float_read_from(block_offset_in_root);
        self.bands
            .borrow()
            .iter()
            .find(|band| band.block_start > block_offset_in_root)
            .map(|band| band.block_start)
    }

    /// The deepest intrusion on each side of the bands between the two block offsets.
    /// The floats beside the border box of a box that avoids floats. While the box's block size is unresolved and its
    /// border box ends at its content edge, the floats at that edge count too, since the box's content may still reach
    /// the floats that start there.
    fn band_beside_border_box(
        &self,
        border_box_block_start_in_root: CssPixels,
        border_box_block_end_in_root: CssPixels,
        content_block_start_in_root: CssPixels,
        block_size_is_unresolved: bool,
    ) -> FloatBand {
        let mut band = self.merged_band(border_box_block_start_in_root, border_box_block_end_in_root);
        if !block_size_is_unresolved || border_box_block_end_in_root > content_block_start_in_root {
            return band;
        }
        let at_content_edge = self.merged_band(content_block_start_in_root, content_block_start_in_root);
        band.left_intrusion = band.left_intrusion.max(at_content_edge.left_intrusion);
        band.right_intrusion = band.right_intrusion.max(at_content_edge.right_intrusion);
        band
    }

    fn merged_band(&self, block_start_in_root: CssPixels, block_end_in_root: CssPixels) -> FloatBand {
        self.note_float_read_from(block_start_in_root);
        let bands = self.bands.borrow();
        assert!(!bands.is_empty());
        let first_index = self.band_index_at(block_start_in_root);
        if block_end_in_root <= block_start_in_root {
            return bands[first_index];
        }
        let mut merged = FloatBand {
            block_start: block_start_in_root,
            ..FloatBand::default()
        };
        for band in bands.iter().skip(first_index) {
            if band.block_start >= block_end_in_root {
                break;
            }
            merged.left_intrusion = merged.left_intrusion.max(band.left_intrusion);
            merged.right_intrusion = merged.right_intrusion.max(band.right_intrusion);
        }
        merged
    }

    fn intrusions_for_band_into_rect(
        &self,
        band: FloatBand,
        rect_in_root: CssPixelRect,
    ) -> inline_formatting_context::SpaceUsedByFloats {
        let root_content_inline_size = self.root_cells.content_inline_size;
        inline_formatting_context::SpaceUsedByFloats {
            left: band.left_intrusion.map_or(CssPixels::default(), |intrusion| {
                (intrusion - rect_in_root.x).max(CssPixels::default())
            }),
            right: band.right_intrusion.map_or(CssPixels::default(), |intrusion| {
                (intrusion - (root_content_inline_size - rect_in_root.right())).max(CssPixels::default())
            }),
        }
    }

    pub(crate) fn intrusion_by_floats_into_rect(
        &self,
        box_in_root_rect: FfiCssPixelRect,
        block_start_in_box: CssPixels,
        block_end_in_box: CssPixels,
    ) -> inline_formatting_context::SpaceUsedByFloats {
        let rect = CssPixelRect {
            x: box_in_root_rect.x,
            y: box_in_root_rect.y,
            width: box_in_root_rect.width,
            height: box_in_root_rect.height,
        };
        let band = self.merged_band(rect.y + block_start_in_box, rect.y + block_end_in_box);
        self.intrusions_for_band_into_rect(band, rect)
    }

    fn place_float(
        &self,
        side: FloatSide,
        float_box: &impl BoxMetricCells,
        available_space: AvailableSpace,
        containing_block_rect_in_root: CssPixelRect,
        ceiling_in_root: CssPixels,
    ) -> FloatPlacement {
        let margin_box_inline_size = float_box.margin_box_inline_size(false);
        let mut candidate_block_start = ceiling_in_root;
        loop {
            let band = self.band_at(candidate_block_start);
            let intrusions = self.intrusions_for_band_into_rect(band, containing_block_rect_in_root);
            let available_inline_size =
                available_space.inline_size.to_px_or_zero() - intrusions.left - intrusions.right;
            let has_floats_present = band.left_intrusion.is_some() || band.right_intrusion.is_some();
            let fits = available_space.inline_size == AvailableSize::Indefinite
                || margin_box_inline_size <= available_inline_size
                || !has_floats_present;
            if !fits && let Some(next) = self.next_float_band_block_start_after(candidate_block_start) {
                candidate_block_start = next;
                continue;
            }
            let offset_from_edge = if side == FloatSide::Left {
                intrusions.left + float_box.margin_left() + float_box.border_box_left(false)
            } else {
                intrusions.right
                    + float_box.content_inline_size()
                    + float_box.margin_right()
                    + float_box.border_box_right(false)
            };
            return FloatPlacement {
                block_start: candidate_block_start,
                offset_from_edge,
            };
        }
    }

    fn ensure_band_boundary(&self, block_start: CssPixels) {
        let mut bands = self.bands.borrow_mut();
        assert!(!bands.is_empty());
        for index in 0..bands.len() {
            if bands[index].block_start == block_start {
                return;
            }
            if bands[index].block_start > block_start {
                let mut band = bands[index - 1];
                band.block_start = block_start;
                bands.insert(index, band);
                return;
            }
        }
        let mut band = *bands.last().unwrap();
        band.block_start = block_start;
        bands.push(band);
    }

    fn add_float_to_bands(&self, floating_box: FloatingBox) {
        let pending_adjustment =
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_);
        let margin_box_rect = floating_box
            .margin_box_rect_in_root_coordinate_space
            .translated(CssPixels::default(), pending_adjustment);
        let block_start = margin_box_rect.y;
        let block_end = margin_box_rect.bottom();
        if floating_box.side == FloatSide::Left {
            self.lowest_left_margin_edge
                .set(self.lowest_left_margin_edge.get().max(Some(block_end)));
        } else {
            self.lowest_right_margin_edge
                .set(self.lowest_right_margin_edge.get().max(Some(block_end)));
        }
        if block_end <= block_start {
            return;
        }
        // NB: A float that takes up no inline space only moves later floats and clearance down, which the lowest
        //     margin edges above track. It leaves the bands alone, so that it does not push later floats past it.
        if margin_box_rect.width <= CssPixels::default() {
            return;
        }
        self.ensure_band_boundary(block_start);
        self.ensure_band_boundary(block_end);
        let intrusion = floating_box.inline_intrusion_into_root(self.root_cells.content_inline_size);
        for band in self.bands.borrow_mut().iter_mut() {
            if band.block_start < block_start {
                continue;
            }
            if band.block_start >= block_end {
                break;
            }
            if floating_box.side == FloatSide::Left {
                band.left_intrusion = band.left_intrusion.max(Some(intrusion));
            } else {
                band.right_intrusion = band.right_intrusion.max(Some(intrusion));
            }
        }
    }

    fn rebuild_float_bands(&self) {
        {
            let mut bands = self.bands.borrow_mut();
            bands.clear();
            bands.push(FloatBand::above_every_float());
        }
        self.lowest_left_margin_edge.set(None);
        self.lowest_right_margin_edge.set(None);
        let floats = self.floats.borrow();
        for &floating_box in floats.iter() {
            self.add_float_to_bands(floating_box);
        }
    }

    fn update_lowest_floating_descendant_bottom_margin_edge(&self) {
        let lowest = self
            .floats
            .borrow()
            .iter()
            .map(|floating_box| floating_box.margin_box_rect_in_root_coordinate_space.bottom())
            .max();
        self.lowest_floating_descendant_bottom_margin_edge.set(lowest);
    }

    fn translate_floats_in_subtree(&self, ancestor: Node, delta: FfiCssPixelPoint) {
        if (delta.x == CssPixels::default() && delta.y == CssPixels::default()) || !self.has_floating_boxes() {
            return;
        }
        let mut any_float_moved = false;
        for floating_box in self.floats.borrow_mut().iter_mut() {
            if !self.is_ancestor_of(ancestor, floating_box.box_) {
                continue;
            }
            *floating_box = floating_box.translated(delta.x, delta.y);
            any_float_moved = true;
        }
        if !any_float_moved {
            return;
        }
        self.update_lowest_floating_descendant_bottom_margin_edge();
        self.rebuild_float_bands();
    }

    /// The left edge of the border box, relative to the containing block, for float avoidance and final placement.
    fn normal_flow_border_box_left(
        &self,
        node: Node,
        metrics: &impl BoxMetricCells,
        alignment: Option<box_alignment::SelfAlignment>,
        float_insets: Option<inline_formatting_context::SpaceUsedByFloats>,
        border_box_inline_size: CssPixels,
        available_inline_size: CssPixels,
    ) -> CssPixels {
        use box_alignment::{OverflowSafety, SelfPosition};

        let style = self.style(node);
        if let Some(alignment) = alignment {
            let space = float_insets.unwrap_or_default();
            let margin_left = style.margin_left().to_px(available_inline_size);
            let margin_right = style.margin_right().to_px(available_inline_size);
            // Align the margin box in the space between floats. The start margin can overlap a float on its side.
            let free =
                available_inline_size - space.left - space.right - border_box_inline_size - margin_left - margin_right;
            // https://drafts.csswg.org/css-align-3/#baseline-values
            // AD-HOC: CSS Align specifies safe self-start for first baseline, but prefixed text alignment uses
            // the container's start edge for compatibility when a block requests baseline alignment.
            let edge = match alignment.position_for(free, OverflowSafety::Unsafe) {
                SelfPosition::Edge(edge) => edge,
                _ => alignment.container_start,
            };
            if alignment.container_start == box_alignment::AxisEdge::End {
                let right = Self::border_box_inset_beside_floats(false, margin_right, space.right, space.left);
                return available_inline_size - right - border_box_inline_size - edge.reversed().offset(free);
            }
            let left = Self::border_box_inset_beside_floats(false, margin_left, space.left, space.right);
            return left + edge.offset(free);
        }
        let Some(space_used_by_floats) = float_insets else {
            return metrics.margin_left();
        };
        // NB: A box placed from its right edge has its right margin and the floats on the right decide where it goes, as
        //     the left ones do for a box placed from its left edge.
        if self.box_avoiding_floats_is_placed_from_right(node) {
            let border_box_right_inset = Self::border_box_inset_beside_floats(
                style.margin_right().is_auto(),
                metrics.margin_right(),
                space_used_by_floats.right,
                space_used_by_floats.left,
            );
            return available_inline_size - border_box_right_inset - border_box_inline_size;
        }
        Self::border_box_inset_beside_floats(
            style.margin_left().is_auto(),
            metrics.margin_left(),
            space_used_by_floats.left,
            space_used_by_floats.right,
        )
    }

    /// Whether a box that avoids floats is placed from the right edge of its containing block: In a right-to-left one,
    /// unless a legacy alignment value (from an HTML align attribute, e.g.) on the containing block places it instead.
    fn box_avoiding_floats_is_placed_from_right(&self, node: Node) -> bool {
        let containing_block_style = self.style(self.containing_block(node));
        containing_block_style.direction() == direction::RTL
            && !matches!(
                containing_block_style.text_align(),
                text_align::_WEBKIT_CENTER
                    | text_align::_LIBWEB_INHERIT_OR_CENTER
                    | text_align::_WEBKIT_LEFT
                    | text_align::_WEBKIT_RIGHT
            )
    }

    /// How far the border box of a box that avoids floats sits from the edge of its containing block it's placed from,
    /// given its margin on that side and the floats intruding there: A margin can overlap the floats on its own side.
    fn border_box_inset_beside_floats(
        margin_is_auto: bool,
        margin: CssPixels,
        intrusion_on_this_side: CssPixels,
        intrusion_on_other_side: CssPixels,
    ) -> CssPixels {
        if margin_is_auto {
            return intrusion_on_this_side + margin;
        }
        if margin >= CssPixels::default() {
            return intrusion_on_this_side.max(margin);
        }
        if intrusion_on_this_side > CssPixels::default() || intrusion_on_other_side > CssPixels::default() {
            return intrusion_on_this_side;
        }
        intrusion_on_this_side + margin
    }

    /// Whether a border box at `border_rect`, in the root's coordinate space, overlaps the margin box of a float.
    fn border_box_overlaps_floats(&self, border_rect: CssPixelRect) -> bool {
        self.floats.borrow().iter().any(|floating_box| {
            let adjustment = self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_);
            let margin_rect = floating_box
                .margin_box_rect_in_root_coordinate_space
                .translated(CssPixels::default(), adjustment);
            // A zero-area overlap deliberately does not clear.
            margin_rect.intersects(border_rect)
        })
    }

    /// The block size of the border box of `sized_child`, a box that avoids floats, which the floats beside it are
    /// measured over, and whether its contents may still grow it. A box that was laid out has the block size that gave
    /// it (see [`Self::laid_out_block_size_of_box_avoiding_floats`]).
    fn block_extent_of_box_avoiding_floats(&self, sized_child: ChildSizedHere<'_>) -> (CssPixels, bool) {
        if let Some((node, block_size)) = self.laid_out_block_size_of_box_avoiding_floats.get()
            && node == sized_child.node
        {
            return (block_size, false);
        }
        let metrics = self.metrics_of(sized_child);
        (metrics.border_box_block_size(false), !metrics.has_definite_block_size())
    }

    /// Places the box past floats, removing its margin from the parent's top margin group if it has to move down.
    #[allow(clippy::too_many_arguments)]
    fn place_in_flow_box_past_floats(
        &self,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: &LayoutInput,
        content_block_offset: CssPixels,
        containing_block_rect_in_root_now: &mut CssPixelRect,
        top_margins_before_child: &mut Option<CollapsedMargins>,
    ) -> InFlowBoxPlacement {
        let placement = self.compute_in_flow_box_placement(
            sized_child,
            block_container,
            input,
            content_block_offset,
            *containing_block_rect_in_root_now,
        );
        if placement.content_block_offset <= content_block_offset {
            return placement;
        }
        let Some(margins) = top_margins_before_child.take() else {
            return placement;
        };

        // A box pushed down by floats stops collapsing its top margin into its parent. Keep the margins that joined
        // the group before this child, and place the box past floats from the parent's position without its margin.
        let node = sized_child.node;
        let previous_adjustment = self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node);
        {
            let mut margin_state = self.margin_state_mut();
            margin_state
                .top_margin_group
                .as_mut()
                .expect("the child's margin joined a top margin group")
                .margins = margins;
            margin_state.reset();
        }
        containing_block_rect_in_root_now.y +=
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node) - previous_adjustment;
        self.rebuild_float_bands();
        self.compute_in_flow_box_placement(
            sized_child,
            block_container,
            input,
            content_block_offset,
            *containing_block_rect_in_root_now,
        )
    }

    /// Finds where `sized_child`, a block-level box of this flow, goes from `content_block_offset` on, past the floats
    /// it avoids, and the inline size it takes there, which its cells take.
    #[allow(clippy::too_many_arguments)]
    fn compute_in_flow_box_placement(
        &self,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: &LayoutInput,
        content_block_offset: CssPixels,
        containing_block_rect_in_root_now: CssPixelRect,
    ) -> InFlowBoxPlacement {
        let node = sized_child.node;
        let available_space = input.available_space;
        let content_position_in_root_now = |content_block_offset: CssPixels| FfiCssPixelPoint {
            x: containing_block_rect_in_root_now.x,
            y: containing_block_rect_in_root_now.y + content_block_offset,
        };
        let opportunity = self.float_reduced_inline_opportunity(
            sized_child,
            available_space,
            content_position_in_root_now(content_block_offset),
            true,
        );
        let content_sizes_asked_for_before = self.run.state.content_sizes_asked_for();
        let mut probe = FloatAvoidanceProbe {
            opportunity,
            content_inline_size: self.resolve_root_inline_metrics_and_content_size(
                sized_child,
                available_space,
                input.containing_block_constraints,
                opportunity,
            ),
        };
        let content_block_offset = self.avoid_float_intrusions(
            sized_child,
            available_space,
            input.containing_block_constraints,
            content_block_offset,
            containing_block_rect_in_root_now,
            &mut probe,
        );
        let facts = self.facts(node);
        let mut forced_by_table_wrapper = false;
        if let Some(forced) = input.sizing.forced_table_box_border_box_inline_size.get()
            && self.facts(block_container.node).is_table_wrapper()
            && self.style(node).display().is_table_inside()
        {
            // NB: A flex container sized the wrapper of this table box along its inline axis, and the table box takes
            //     that size (see TableFormattingContext::used_table_inline_size).
            let metrics = self.metrics_of(sized_child);
            let offsets = metrics.border_box_left(false) + metrics.border_box_right(false);
            probe.content_inline_size = Some((forced - offsets).max(CssPixels::default()));
            forced_by_table_wrapper = true;
        }
        if let Some(content_inline_size) = probe.content_inline_size {
            let avoids_floats = opportunity.is_some() || probe.opportunity.is_some();
            let follows_layout_input = !forced_by_table_wrapper
                && self.inline_size_follows_layout_input(
                    sized_child,
                    available_space,
                    avoids_floats,
                    content_sizes_asked_for_before,
                );
            let follows_layout_input_and_floats = follows_layout_input
                || !forced_by_table_wrapper
                    && avoids_floats
                    && self.inline_size_follows_layout_input(
                        sized_child,
                        available_space,
                        false,
                        content_sizes_asked_for_before,
                    );
            self.update_cells_of(sized_child, |cells| {
                cells.set_content_inline_size(content_inline_size);
                cells.note_size_follows_layout_input(fragment_tree::SizeHeld::INLINE, follows_layout_input);
                cells.note_size_follows_layout_input(
                    fragment_tree::SizeHeld::INLINE_BESIDE_FLOATS,
                    follows_layout_input_and_floats,
                );
            });
        } else {
            debug_assert!(
                formatting_context::formatting_context_type_created_by_box(facts).is_none()
                    || !facts.is_table_wrapper(),
                "a block-level table wrapper arrives at its run with the inline size its parent resolved for it"
            );
        }
        let content_inline_size = probe
            .content_inline_size
            .unwrap_or_else(|| self.metrics_of(sized_child).content_inline_size());
        let content_inline_offset = self.compute_normal_flow_inline_offset(
            sized_child,
            available_space,
            content_position_in_root_now(content_block_offset),
            content_inline_size,
        );
        InFlowBoxPlacement {
            content_inline_offset,
            content_block_offset,
            content_inline_size,
        }
    }

    fn avoid_float_intrusions(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        mut content_block_offset: CssPixels,
        containing_block_rect_in_root: CssPixelRect,
        probe: &mut FloatAvoidanceProbe,
    ) -> CssPixels {
        let node = sized_child.node;
        if !matches!(available_space.inline_size, AvailableSize::Definite(_))
            || !self.box_should_avoid_floats_because_it_establishes_fc(node)
        {
            return content_block_offset;
        }
        let alignment = self.prefixed_block_alignment(node);
        // https://drafts.csswg.org/css2/#floats
        // If necessary, implementations should clear the said element by placing it below any preceding floats, but may
        // place it adjacent to such floats if there is sufficient space.
        loop {
            let metrics = self.metrics_of(sized_child);
            let (border_box_block_size, block_size_is_unresolved) =
                self.block_extent_of_box_avoiding_floats(sized_child);
            let candidate_border_box_inline_size = probe
                .content_inline_size
                .unwrap_or_else(|| metrics.content_inline_size())
                + metrics.border_box_left(false)
                + metrics.border_box_right(false);
            let border_box_block_offset_in_root =
                containing_block_rect_in_root.y + content_block_offset - metrics.border_box_top(false);
            let band_rect = CssPixelRect {
                y: border_box_block_offset_in_root,
                height: border_box_block_size,
                ..containing_block_rect_in_root
            };
            let space = self.intrusions_for_band_into_rect(
                self.band_beside_border_box(
                    border_box_block_offset_in_root,
                    band_rect.bottom(),
                    border_box_block_offset_in_root + metrics.border_box_top(false),
                    block_size_is_unresolved,
                ),
                band_rect,
            );
            let constrained = space.left > CssPixels::default() || space.right > CssPixels::default();
            let available_inline_size = available_space.inline_size.to_px_or_zero();
            let border_box_left = self.normal_flow_border_box_left(
                node,
                &metrics,
                alignment,
                Some(space),
                candidate_border_box_inline_size,
                available_inline_size,
            );
            // NB: The box has to clear the floats if its border box is too wide for the space beside them, or if where
            //     it's placed overlaps the floats on either side. A margin may still carry it past an edge with no float.
            let mut must_clear = constrained
                && (candidate_border_box_inline_size > available_inline_size - space.left - space.right
                    || (space.left > CssPixels::default() && border_box_left < space.left)
                    || (space.right > CssPixels::default()
                        && border_box_left + candidate_border_box_inline_size > available_inline_size - space.right));
            if !must_clear {
                must_clear = self.border_box_overlaps_floats(CssPixelRect {
                    x: band_rect.x + border_box_left,
                    y: border_box_block_offset_in_root,
                    width: candidate_border_box_inline_size,
                    height: border_box_block_size,
                });
            }
            if !must_clear {
                break;
            }
            let Some(next) = self.next_float_band_block_start_after(border_box_block_offset_in_root) else {
                break;
            };
            content_block_offset += next - border_box_block_offset_in_root;
            let position = FfiCssPixelPoint {
                x: containing_block_rect_in_root.x,
                y: containing_block_rect_in_root.y + content_block_offset,
            };
            // Deliberately re-run inline sizing after every band descent,
            // without committing: only the winning candidate is committed.
            probe.opportunity = self.float_reduced_inline_opportunity(sized_child, available_space, position, true);
            probe.content_inline_size = self.resolve_root_inline_metrics_and_content_size(
                sized_child,
                available_space,
                constraints,
                probe.opportunity,
            );
        }
        content_block_offset
    }

    pub(crate) fn block_offset_adjustment_from_pending_ancestor_block_start_margins(&self, node: Node) -> CssPixels {
        self.block_offset_adjustment_from_pending_ancestor_block_start_margins_where_innermost_group_holds(node, None)
    }

    /// As [`Self::block_offset_adjustment_from_pending_ancestor_block_start_margins`], with
    /// `margins_of_innermost_group` as what the open top margin group of the innermost margin state holds, where it
    /// has one and they are given.
    fn block_offset_adjustment_from_pending_ancestor_block_start_margins_where_innermost_group_holds(
        &self,
        node: Node,
        margins_of_innermost_group: Option<CollapsedMargins>,
    ) -> CssPixels {
        let states = self.margin_states.borrow();
        let mut adjustment = CssPixels::default();
        // NB: Contents that join the top margin group of their enclosing margin state hold their margins until they are
        //     laid out, so the group they join collapses theirs too.
        let mut margins_joining_enclosing_group = CollapsedMargins::default();
        for (index, state) in states.iter().enumerate().rev() {
            let Some(mut group) = state.top_margin_group else {
                continue;
            };
            if index + 1 == states.len()
                && group.open
                && let Some(margins) = margins_of_innermost_group
            {
                group.margins = margins;
            }
            if group.joins_enclosing_group {
                margins_joining_enclosing_group = margins_joining_enclosing_group.collapsed_with(group.margins);
                continue;
            }
            let margins_before_block_container = index
                .checked_sub(1)
                .map_or_else(CollapsedMargins::default, |enclosing| {
                    states[enclosing].margins_since_reset
                });
            if !group.pinned_by_clearance {
                let adjustment_of_group = margins_before_block_container
                    .collapsed_with(group.margins)
                    .collapsed_with(margins_joining_enclosing_group)
                    .collapsed_margin()
                    - margins_before_block_container.collapsed_margin();
                // NB: Most groups hold no margin, and the walk up the ancestors costs much more than this sum.
                if adjustment_of_group != CssPixels::default()
                    && self.is_inclusive_ancestor_of(state.block_container, node)
                {
                    adjustment += adjustment_of_group;
                }
            }
            margins_joining_enclosing_group = CollapsedMargins::default();
        }
        adjustment
    }

    /// Whether margins collapse through the box `sized_child` sizes, a box without a formatting context of its own that
    /// this flow laid out, where `introduced_clearance` says if placing it introduced clearance, and `children` sums up
    /// the children laid out in its flow.
    fn margins_collapse_through(
        &self,
        sized_child: ChildSizedHere<'_>,
        introduced_clearance: bool,
        children: Option<&ChildrenSummary>,
    ) -> bool {
        let node = sized_child.node;
        // AD-HOC: The "and no in-flow children" of the margin collapsing rules is wrong, so margins collapse through a
        //         box with in-flow children where they collapse through each of them.
        //         (see https://github.com/w3c/csswg-drafts/pull/13699 )
        margins_can_collapse_through_box_itself(self.facts(node), introduced_clearance, || {
            self.cells_laid_out_here(sized_child).border_box_block_size(false)
        }) && children.is_none_or(|children| !children.has_child_whose_margins_do_not_collapse_through)
    }

    pub(crate) fn commit_pending_margin_before_inline_content(&self) -> CssPixels {
        let mut margin_state = self.margin_state_mut();
        let has_open = margin_state.has_open_top_margin_group();
        let collapsed = margin_state.current_collapsed_margin();
        margin_state.update_open_top_margin_group();
        margin_state.reset();
        if has_open { CssPixels::default() } else { collapsed }
    }

    pub(crate) fn reset_margin_state(&self) {
        self.margin_state_mut().reset();
    }

    pub(crate) fn has_floating_boxes(&self) -> bool {
        !self.floats.borrow().is_empty()
    }

    pub(crate) fn floating_box_count(&self) -> usize {
        self.floats.borrow().len()
    }

    pub(crate) fn take_floating_boxes_from(&self, index: usize) -> Vec<FloatingBox> {
        if self.floating_box_count() == index {
            return Vec::new();
        }
        let floating_boxes = self.floats.borrow_mut().split_off(index);
        self.update_lowest_floating_descendant_bottom_margin_edge();
        self.rebuild_float_bands();
        floating_boxes
    }

    pub(crate) fn append_floating_boxes(&self, floating_boxes: Vec<FloatingBox>) {
        if floating_boxes.is_empty() {
            return;
        }
        self.floats.borrow_mut().extend(floating_boxes);
        self.update_lowest_floating_descendant_bottom_margin_edge();
        self.rebuild_float_bands();
    }

    /// Moves the flow past the floats the `clear` of `node` names, if they reach below where the box would go. Where
    /// it does, which introduces clearance, it returns the margins between the clearance and the box (see
    /// [`PositionWithoutClearance::margins_of_box`]). `block_level_box` holds what the place of a block-level box of
    /// this flow depends on; what a line clears has none of that.
    pub(crate) fn clear_floating_boxes(
        &self,
        node: Node,
        inline_context: Option<&inline_formatting_context::InlineFormattingContext>,
        block_level_box: Option<BlockLevelBoxInFlow<'_>>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<CollapsedMargins> {
        if self.style(node).clear() == clear::NONE {
            return None;
        }
        let flow_position =
            inline_context.map_or_else(|| self.flow_position(), |context| context.block_axis_float_clearance());
        let lowest_flow_position = match inline_context {
            Some(_) => CssPixels::default(),
            None => flow_position.min(CssPixels::default()),
        };
        self.note_float_read_from(
            containing_block_position_in_root.y
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                + lowest_flow_position,
        );
        let (clearance, margins_after_clearance) = self.flow_position_past_floats_cleared_by(
            node,
            flow_position,
            block_level_box,
            containing_block_position_in_root,
        )?;
        match inline_context {
            Some(inline_context) => inline_context.set_block_axis_float_clearance(clearance),
            None => self.block_offset_of_current_block_container.set(Some(clearance)),
        }
        Some(margins_after_clearance)
    }

    /// Where the block-start border edge of `node`, a block-level box of this flow with the block-start margin
    /// `block_start_margin`, would go from `flow_position` if the box cleared no float: past that margin, collapsed
    /// with the margins before the box.
    fn position_of_box_without_clearance(
        &self,
        node: Node,
        flow_position: CssPixels,
        block_level_box: BlockLevelBoxInFlow<'_>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> PositionWithoutClearance {
        // NB: The block-start border edge of one of the contents whose margin collapses with that of the box is where
        //     that of the box is, so it gets clearance where the box would with its `clear`, at the margins down to it.
        let gets_clearance = |cleared_sides: FloatSides, margins_of_box: CollapsedMargins| {
            let position = self.position_past_margins_of_box(node, flow_position, margins_of_box);
            self.flow_position_past_floats_on(node, cleared_sides, &position, containing_block_position_in_root)
                .is_some()
        };
        let mut contents = MarginsOfContents {
            margins: CollapsedMargins::default(),
            passed_floats: FloatSides::default(),
            gets_clearance: &gets_clearance,
            ignores_quirky_margins: self.margin_state().ignores_quirky_margins(),
        };
        contents.add_margin_of_box(
            block_level_box.block_start_margin,
            self.facts(node).has_quirky_block_start_margin(),
        );
        self.add_margins_of_contents_collapsing_with_block_start_margin(
            node,
            block_level_box.containing_block_inline_size,
            block_level_box.input,
            &mut contents,
            0,
        );
        self.position_past_margins_of_box(node, flow_position, contents.margins)
    }

    /// Where the block-start border edge of `node` would go from `flow_position` past `margins_of_box`, its block-start
    /// margin collapsed with those of its contents, and past the margins before the box that those collapse with.
    fn position_past_margins_of_box(
        &self,
        node: Node,
        flow_position: CssPixels,
        margins_of_box: CollapsedMargins,
    ) -> PositionWithoutClearance {
        let (margins, joins_open_top_margin_group) = {
            let margin_state = self.margin_state();
            (
                margin_state.margins_since_reset.collapsed_with(margins_of_box),
                margin_state.has_open_top_margin_group(),
            )
        };
        if !joins_open_top_margin_group {
            return PositionWithoutClearance {
                flow_position: flow_position + margins.collapsed_margin(),
                margins_of_box,
                moves_contents: None,
            };
        }
        // NB: The margin collapses into the block-start margin of a block container the box is in, so it moves that
        //     container, and everything in it, rather than the box in its own block container.
        let offset =
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins_where_innermost_group_holds(
                node,
                Some(margins),
            ) - self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node);
        let moved_block_container = self
            .margin_states
            .borrow()
            .iter()
            .rev()
            .find(|state| state.top_margin_group.is_some_and(|group| !group.joins_enclosing_group))
            .map(|state| state.block_container);
        PositionWithoutClearance {
            flow_position: flow_position + offset,
            margins_of_box,
            moves_contents: moved_block_container
                .filter(|_| offset != CssPixels::default())
                .map(|block_container| (block_container, offset)),
        }
    }

    /// Resolves the block size of `sized_child`, a box without a formatting context of its own, as far as it is known
    /// before the contents of the box are laid out.
    fn resolve_block_size_before_contents(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
    ) {
        let node = sized_child.node;
        self.resolve_used_block_size_if_not_treated_as_auto(sized_child, available_space, constraints);
        // NOTE: Flex containers with an automatic block size are treated as max-content, so resolve it early.
        if self.facts(node).has_auto_content_box_size() || self.style(node).display().is_flex_inside() {
            self.resolve_used_block_size_if_treated_as_auto(sized_child, available_space, constraints, None, None);
        }
    }

    /// Resolves the block size of `sized_child`, a box without a formatting context of its own, from `children`: the
    /// sum of the contents this flow laid out in the box, or `None` for contents that take up no block size.
    fn resolve_block_size_after_contents(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        children: Option<&ChildrenSummary>,
    ) {
        let node = sized_child.node;
        let mut automatic_block_size = None;
        // NB: Tables set their block size during their run in every case.
        if !self.style(node).display().is_table_inside() {
            automatic_block_size = self.resolve_used_block_size_if_treated_as_auto(
                sized_child,
                available_space,
                constraints,
                None,
                children,
            );
        }
        if self.sizing().block_size_is_ratio_dependent(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
            constraints,
        ) {
            let content_block_size = self.compute_automatic_block_size_for_block_level_element(
                sized_child,
                self.cells_laid_out_here(sized_child)
                    .available_inner_space_or_constraints_from(available_space),
                constraints,
                None,
                children,
            );
            automatic_block_size = Some(content_block_size);
            self.sizing().apply_automatic_minimum_block_size_from_aspect_ratio(
                self.sized_cells_of(sized_child),
                available_space,
                constraints,
                Some(content_block_size),
            );
        }
        // AD-HOC: CSS 2 lets the bottom margin of a box collapse with its last in-flow child's only where the box has a
        //         'min-height' of zero. Like other engines, keep the child's margin inside the box only where a
        //         'min-height' or 'max-height' makes the box another size than its contents would.
        let used_block_size = self.metrics_of(sized_child).content_block_size;
        if automatic_block_size.is_some_and(|block_size| block_size != used_block_size) {
            self.margin_state_mut().box_last_in_flow_child_margin_bottom_collapsed = false;
        }
    }

    /// The cells of `node`, a box without a formatting context of its own that this flow lays out with `input` in a
    /// containing block `containing_block_inline_size` wide, sized the way its layout sizes them around contents that
    /// take up no block size.
    fn cells_of_box_sized_around_no_contents(
        &self,
        node: Node,
        containing_block_inline_size: CssPixels,
        input: &LayoutInput,
    ) -> used_values::RootInputCells {
        let constraints = input.containing_block_constraints;
        let cells = Cell::new(used_values::cells_before_sizing(&self.run.pass, node, constraints));
        let sized_box = ChildSizedHere::laid_out_in(node, &cells);
        self.resolve_vertical_box_model_metrics(sized_box, containing_block_inline_size, constraints);
        self.resolve_block_size_known_ahead_of_contents(sized_box, input);
        self.resolve_inline_size_of_in_flow_box(sized_box, input.available_space, constraints, None);
        let available_space =
            self.sizing()
                .available_space_for_block_size_resolution(node, input.available_space, constraints);
        self.resolve_block_size_before_contents(sized_box, available_space, constraints);
        self.resolve_block_size_after_contents(sized_box, available_space, constraints, None);
        cells.get()
    }

    /// Adds to `contents` the margins of the contents of `node` that collapse with its block-start margin, as far as
    /// the box tree and the sizes of the boxes tell before the contents are laid out: the block-start margins of its
    /// first in-flow children, and both margins of the boxes before them that margins collapse through. Returns
    /// whether margins collapse through `node` altogether. `node` is laid out with `input`, in a containing block
    /// `containing_block_inline_size` wide.
    // https://drafts.csswg.org/css2/#collapsing-margins
    fn add_margins_of_contents_collapsing_with_block_start_margin(
        &self,
        node: Node,
        containing_block_inline_size: CssPixels,
        input: &LayoutInput,
        contents: &mut MarginsOfContents<'_>,
        depth: usize,
    ) -> bool {
        // NB: A chain of first children nested deeper than this is left out, so the scan never runs far down the stack.
        const DEEPEST_FIRST_CHILD: usize = 32;
        let facts = self.facts(node);
        if depth > DEEPEST_FIRST_CHILD
            || !facts.is_block_container()
            || formatting_context::formatting_context_type_created_by_box(facts).is_some()
        {
            return false;
        }
        let cells = self.cells_of_box_sized_around_no_contents(node, containing_block_inline_size, input);
        if cells.border_top() > CssPixels::default() || cells.padding_top() > CssPixels::default() {
            return false;
        }
        if facts.children_are_inline() {
            // NB: A line box keeps the margins after it apart from the box's block-start margin, and what a line
            //     holds is known only once it is laid out.
            if self
                .children(node)
                .any(|child| !self.facts(child).is_floating_or_absolutely_positioned())
                || self.run.pass.children(node).any(|child| !self.facts(child).is_box())
            {
                return false;
            }
            for child in self.children(node) {
                if self.facts(child).is_floating() {
                    contents.passed_floats = contents.passed_floats.with(FloatSides::of_float(&self.style(child)));
                }
            }
        } else {
            let space_available_for_contents = if facts.is_anonymous() {
                input.available_space
            } else {
                cells.available_inner_space_or_constraints_from(input.available_space)
            };
            // NB: The input of the contents doesn't depend on what their block-axis percentage insets resolve against.
            let input_of_contents = self.child_layout_input(
                BlockContainer {
                    node,
                    cells,
                    percentage_block_insets_have_definite_basis: false,
                },
                input.clone(),
                space_available_for_contents,
            );
            let content_inline_size = cells.content_inline_size();
            for child in self.children(node) {
                let child_facts = self.facts(child);
                let child_style = self.style(child);
                if child_facts.is_floating() {
                    contents.passed_floats = contents.passed_floats.with(FloatSides::of_float(&child_style));
                }
                if child_facts.is_floating_or_absolutely_positioned() || child_facts.is_list_item_marker_box() {
                    continue;
                }
                let sides_child_clears = FloatSides::cleared_by(&child_style);
                // NB: A float the scan went through goes wherever these boxes go, so no margin takes the child past
                //     it, and the clearance that gets the child keeps its margins apart from these.
                if sides_child_clears.any_of(contents.passed_floats) {
                    return false;
                }
                let margins_before_child = contents.margins;
                let mut child_sides = used_values::RootInputCells::default();
                child_sides.resolve_vertical_box_model(&child_style, content_inline_size);
                contents.add_margin_of_box(child_sides.margin_top(), child_facts.has_quirky_block_start_margin());
                let margins_collapse_through_child = self.add_margins_of_contents_collapsing_with_block_start_margin(
                    child,
                    content_inline_size,
                    &input_of_contents,
                    contents,
                    depth + 1,
                );
                // NB: Clearance would keep the margins of the child apart from these.
                if (sides_child_clears.left || sides_child_clears.right)
                    && (contents.gets_clearance)(sides_child_clears, contents.margins)
                {
                    contents.margins = margins_before_child;
                    return false;
                }
                if !margins_collapse_through_child {
                    return false;
                }
                contents.add_margin_of_box(child_sides.margin_bottom(), child_facts.has_quirky_block_end_margin());
            }
        }
        margins_can_collapse_through_box_itself(facts, false, || cells.border_box_block_size(false))
    }

    /// The lowest margin edges, in the root's coordinate space, of the left and of the right floats inside
    /// `block_container`, and of those outside it.
    fn lowest_margin_edges_of_floats_inside_and_outside(&self, block_container: Node) -> [[Option<CssPixels>; 2]; 2] {
        let mut edges = [[None; 2]; 2];
        for floating_box in self.floats.borrow().iter() {
            let edge = floating_box.margin_box_rect_in_root_coordinate_space.bottom()
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_);
            let is_outside = !self.is_inclusive_ancestor_of(block_container, floating_box.box_);
            let lowest = &mut edges[usize::from(is_outside)][usize::from(floating_box.side != FloatSide::Left)];
            *lowest = (*lowest).max(Some(edge));
        }
        edges
    }

    /// Where the flow goes from `flow_position` to place `node` past the floats its `clear` names, if they reach below
    /// where the box would go without clearance. For a block-level box of this flow, that depends on
    /// `block_level_box`. What a line clears has none of that, and goes at the flow position.
    fn flow_position_past_floats_cleared_by(
        &self,
        node: Node,
        flow_position: CssPixels,
        block_level_box: Option<BlockLevelBoxInFlow<'_>>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<(CssPixels, CollapsedMargins)> {
        // https://drafts.csswg.org/css2/#flow-control
        // Computing the clearance of an element on which clear is set is done by first determining the hypothetical
        // position of the element's top border edge. This position is where the actual top border edge would have been
        // if the element's clear property had been none.
        // If this hypothetical position of the element's top border edge is not past the relevant floats, then
        // clearance is introduced, and margins collapse according to the rules in 8.3.1.
        let cleared_sides = FloatSides::cleared_by(&self.style(node));
        let deferred_float_sides = if self.run.fragmentainer.is_some() {
            self.deferred_float_sides.get()
        } else {
            0
        };
        let has_float_to_clear = (cleared_sides.left
            && (self.lowest_left_margin_edge.get().is_some() || deferred_float_sides & 1 != 0))
            || (cleared_sides.right
                && (self.lowest_right_margin_edge.get().is_some() || deferred_float_sides & 2 != 0));
        if !has_float_to_clear {
            return None;
        }
        let without_clearance = match block_level_box {
            Some(block_level_box) => self.position_of_box_without_clearance(
                node,
                flow_position,
                block_level_box,
                containing_block_position_in_root,
            ),
            None => PositionWithoutClearance {
                flow_position,
                margins_of_box: CollapsedMargins::default(),
                moves_contents: None,
            },
        };
        // NB: A margin can take the box up beside floats that the flow is already past, which it then reads.
        if without_clearance.flow_position < flow_position {
            self.note_float_read_from(
                containing_block_position_in_root.y
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                    + without_clearance.flow_position,
            );
        }
        self.flow_position_past_floats_on(
            node,
            cleared_sides,
            &without_clearance,
            containing_block_position_in_root,
        )
        .map(|position| (position, without_clearance.margins_of_box))
    }

    /// Where the flow goes to place `node` past the floats on `cleared_sides`, if they reach below `without_clearance`,
    /// where the box would go if it cleared none.
    fn flow_position_past_floats_on(
        &self,
        node: Node,
        cleared_sides: FloatSides,
        without_clearance: &PositionWithoutClearance,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<CssPixels> {
        let FloatSides {
            left: clears_left,
            right: clears_right,
        } = cleared_sides;
        let mut introduces_clearance = false;
        let mut position_past_floats: Option<CssPixels> = None;
        let mut clear_past = |lowest_margin_edge_in_root: Option<CssPixels>, flow_position_without_clearance| {
            let Some(clearance_block_offset_in_root) = lowest_margin_edge_in_root else {
                return;
            };
            // NOTE: Floating boxes are globally relevant within this BFC, *but* their offset coordinates
            //       are relative to their containing block.
            //       This means that we have to first convert to a root-space block offset before clearing,
            //       and then convert back to a local block offset when assigning the cleared offset to
            //       the `child_box` layout state.
            let clearance = clearance_block_offset_in_root
                - containing_block_position_in_root.y
                - self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node);
            introduces_clearance |= clearance > flow_position_without_clearance;
            position_past_floats = position_past_floats.max(Some(clearance));
        };

        if let Some(block_size) = self
            .run
            .fragmentainer
            .and_then(|fragmentainer| fragmentainer.block_size)
        {
            let sides = self.deferred_float_sides.get();
            if (sides & 1 != 0 && clears_left) || (sides & 2 != 0 && clears_right) {
                clear_past(Some(block_size), without_clearance.flow_position);
            }
        }

        // FIXME: Honor writing-mode, direction and text-orientation.
        match without_clearance.moves_contents {
            None => {
                if clears_left {
                    clear_past(self.lowest_left_margin_edge.get(), without_clearance.flow_position);
                }
                if clears_right {
                    clear_past(self.lowest_right_margin_edge.get(), without_clearance.flow_position);
                }
            }
            // NB: The floats in a block container that the box's margin moves go wherever the box does, so no margin
            //     takes the box past them. They are as far below it as they are below the flow position now.
            Some((moved_block_container, offset)) => {
                let [inside, outside] = self.lowest_margin_edges_of_floats_inside_and_outside(moved_block_container);
                for (side, is_cleared) in [clears_left, clears_right].into_iter().enumerate() {
                    if is_cleared {
                        clear_past(inside[side], without_clearance.flow_position - offset);
                        clear_past(outside[side], without_clearance.flow_position);
                    }
                }
            }
        }
        position_past_floats.filter(|_| introduces_clearance)
    }

    fn prefixed_block_alignment(&self, node: Node) -> Option<box_alignment::SelfAlignment> {
        use box_alignment::{AxisDirections, OverflowSafety, SelfKeyword};

        let container = self.style(self.containing_block(node));
        let style = self.style(node);
        let legacy_keyword = match container.text_align() {
            text_align::_WEBKIT_LEFT => Some(SelfKeyword::Left),
            text_align::_WEBKIT_CENTER => Some(SelfKeyword::Center),
            text_align::_WEBKIT_RIGHT => Some(SelfKeyword::Right),
            _ => None,
        };
        legacy_keyword
            .filter(|_| !style.margin_left().is_auto() && !style.margin_right().is_auto())
            .map(|legacy| {
                let directions = AxisDirections {
                    self_start_is_low: geometry::start_is_low_side_in_frame(
                        self.run.pass.frame,
                        style.writing_mode(),
                        style.direction(),
                        true,
                    ),
                    ..AxisDirections::of(container.direction() != direction::RTL, Some(true))
                };
                let (keyword, safety) = SelfKeyword::justify_self_of(*style, Some(*container));
                if keyword == SelfKeyword::Normal {
                    legacy.resolve(OverflowSafety::Safe, directions)
                } else {
                    keyword.resolve(safety, directions)
                }
            })
    }

    fn compute_normal_flow_inline_offset(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        content_position_in_root: FfiCssPixelPoint,
        content_inline_size: CssPixels,
    ) -> CssPixels {
        let node = sized_child.node;
        let metrics = self.metrics_of(sized_child);
        let alignment = self.prefixed_block_alignment(node);
        let available_inline_size = available_space.inline_size.to_px_or_zero();
        let space = if self.box_should_avoid_floats_because_it_establishes_fc(node) {
            let uses_whole_line = alignment.is_some()
                || self.box_avoiding_floats_is_placed_from_right(node)
                || matches!(
                    self.style(self.containing_block(node)).text_align(),
                    text_align::_WEBKIT_CENTER | text_align::_WEBKIT_RIGHT
                );
            let (border_box_block_size, block_size_is_unresolved) =
                self.block_extent_of_box_avoiding_floats(sized_child);
            let border_box_rect = CssPixelRect {
                x: content_position_in_root.x,
                y: content_position_in_root.y - metrics.border_box_top(false),
                width: if uses_whole_line {
                    available_inline_size
                } else {
                    content_inline_size
                },
                height: border_box_block_size,
            };
            let space = self.intrusions_for_band_into_rect(
                self.band_beside_border_box(
                    border_box_rect.y,
                    border_box_rect.bottom(),
                    content_position_in_root.y,
                    block_size_is_unresolved,
                ),
                border_box_rect,
            );
            Some(space)
        } else {
            None
        };
        let border_box_inline_size =
            content_inline_size + metrics.border_box_left(false) + metrics.border_box_right(false);
        self.normal_flow_border_box_left(
            node,
            &metrics,
            alignment,
            space,
            border_box_inline_size,
            available_inline_size,
        ) + metrics.border_box_left(false)
    }

    fn marker_centered_block_offset(marker_line_height: CssPixels, marker_block_size: CssPixels) -> CssPixels {
        ((marker_line_height - marker_block_size) / 2).max(CssPixels::default())
    }

    fn keep_marker_for_its_run(&self, list_item: BlockContainer, marker: Node) -> used_values::RootInputCells {
        let list_item_cells = list_item.cells;
        let marker_constraints = ContainingBlockConstraints {
            percentage_basis_inline_size: list_item_cells
                .has_definite_inline_size
                .then_some(list_item_cells.content_inline_size),
            percentage_basis_block_size: list_item_cells
                .has_definite_block_size
                .then_some(list_item_cells.content_block_size),
            ..ContainingBlockConstraints::default()
        };
        used_values::cells_before_sizing(&self.run.pass, marker, marker_constraints)
    }

    /// Lays out and places the outside marker of `list_item`, and returns the block end of the marker's border box in
    /// the list item.
    fn layout_list_item_marker(
        &self,
        run: &FormattingContextRun<'pass>,
        list_item: BlockContainer,
        inline_space_used_before_list_item_elements_formatted: inline_formatting_context::SpaceUsedByFloats,
        list_item_first_baseline: Option<CssPixels>,
    ) -> Option<CssPixels> {
        let marker = self.layout_outside_marker(run, list_item)?;
        Some(self.place_outside_marker(
            marker,
            list_item,
            inline_space_used_before_list_item_elements_formatted,
            list_item_first_baseline,
        ))
    }

    /// Lays out the outside marker of `list_item` before the contents of the list item, and makes the marker
    /// contribute to the first line box laid out in them. Returns the marker, and the marker line that was pending
    /// before it, which `finish_contents_of_list_item` restores once the contents are laid out.
    fn layout_outside_marker_before_contents(
        &self,
        run: &FormattingContextRun<'pass>,
        list_item: BlockContainer,
    ) -> (Option<LaidOutOutsideMarker>, Option<OutsideMarkerLine>) {
        let previous = self.outside_marker_line.get();
        let marker = self.layout_outside_marker(run, list_item);
        if let Some(line) = marker.as_ref().and_then(LaidOutOutsideMarker::line) {
            self.outside_marker_line
                .set(Some(previous.map_or(line, |previous| previous.enclosing(line))));
        }
        (marker, previous)
    }

    /// Ends the contribution of the outside marker of `list_item` to the first line box of its `contents`. Contents
    /// without a line box leave the marker line of an enclosing list item pending.
    fn finish_contents_of_list_item(
        &self,
        list_item: Node,
        (marker, previous): &(Option<LaidOutOutsideMarker>, Option<OutsideMarkerLine>),
        contents: &mut ChildrenSummary,
    ) {
        if self.outside_marker_line.get().is_some() {
            self.outside_marker_line.set(*previous);
        }
        if contents.baselines.first.is_none()
            && let Some(marker_line) = marker.as_ref().and_then(LaidOutOutsideMarker::line)
        {
            let (_, block_size) = self.line_box_created_by_outside_marker(list_item, marker_line);
            contents.outside_marker_line_box_block_size = Some(block_size);
        }
    }

    // https://drafts.csswg.org/css-lists-3/#list-style-position-outside
    // The size or contents of the marker box may affect the height of the principal block box and/or the height of
    // its first line box, and in some cases may cause the creation of a new line box; this interaction is also not
    // defined.
    /// The baseline and block size of the line box that the outside marker of `list_item` creates, where the list item
    /// holds no line box for it. Like any line box, it starts with the strut of the list item.
    fn line_box_created_by_outside_marker(
        &self,
        list_item: Node,
        marker_line: OutsideMarkerLine,
    ) -> (CssPixels, CssPixels) {
        let style = self.style(list_item);
        let strut_ascent = line_builder::LineBuilder::baseline_for_style(style, style.line_height());
        let baseline = strut_ascent.max(marker_line.ascent);
        (
            baseline,
            baseline + (style.line_height() - strut_ascent).max(marker_line.descent),
        )
    }

    /// The extents of the outside markers that the next line box laid out in this formatting context contributes to.
    pub(crate) fn pending_outside_marker_line(&self) -> Option<OutsideMarkerLine> {
        self.outside_marker_line.get()
    }

    fn layout_outside_marker(
        &self,
        run: &FormattingContextRun<'pass>,
        list_item: BlockContainer,
    ) -> Option<LaidOutOutsideMarker> {
        let marker = self.facts(list_item.node).list_item_marker();
        if marker.is_invalid() {
            return None;
        }
        let marker_facts = self.facts(marker);
        // https://drafts.csswg.org/css-lists-3/#valdef-list-style-position-inside
        // "No special effect. (The ::marker is an inline element at the start of the list item's contents.)"
        if marker_facts.list_marker_is_inside() {
            return None;
        }
        // Animations can make `float` or `position` apply to ::marker.
        if marker_facts.is_floating() || marker_facts.is_absolutely_positioned() {
            return None;
        }
        let mut marker_cells = self.keep_marker_for_its_run(list_item, marker);
        let marker_constraints = ContainingBlockConstraints {
            percentage_basis_inline_size: Some(list_item.cells.content_inline_size),
            ..ContainingBlockConstraints::default()
        };
        let max_content_inline_size = self.sizing().calculate_max_content_inline_size(
            sizing_context::SizedBox::new(marker, &marker_cells),
            marker_constraints,
        );
        marker_cells.set_content_inline_size(max_content_inline_size);
        let inner_available_space = AvailableSpace {
            inline_size: AvailableSize::definite(max_content_inline_size),
            block_size: AvailableSize::Indefinite,
        };
        let layout = formatting_context::layout_inside_child_with_input_cells(
            run,
            None,
            None,
            marker,
            LayoutInput {
                available_space: inner_available_space,
                containing_block_constraints: marker_constraints,
                sizing: RootSizingDirectives {
                    content_block_size_after_run: geometry::ContentBlockSizeAfterRun::Automatic,
                    ..RootSizingDirectives::default()
                },
                participation: ParticipationInParentFormattingContext::Item,
            },
            marker_cells,
            None,
            true,
            list_item.percentage_block_insets_have_definite_basis,
        );
        layout.report_percentage_block_size_dependency_of(run, marker);
        Some(LaidOutOutsideMarker { marker, layout })
    }

    /// Places the outside `marker` of `list_item`, and returns the block end of the marker's border box in the list
    /// item.
    fn place_outside_marker(
        &self,
        marker: LaidOutOutsideMarker,
        list_item: BlockContainer,
        inline_space_used_before_list_item_elements_formatted: inline_formatting_context::SpaceUsedByFloats,
        list_item_first_baseline: Option<CssPixels>,
    ) -> CssPixels {
        let marker_line = marker.line();
        let LaidOutOutsideMarker { marker, layout } = marker;
        let marker_style = self.style(marker);
        let marker_metrics = layout.cells();
        let marker_block_size = marker_metrics.content_block_size();
        let marker_inline_size = marker_metrics.content_inline_size();
        let list_item_style = self.style(list_item.node);
        // https://drafts.csswg.org/css-lists-3/#valdef-list-style-position-outside
        // "If the list item is an inline box: [...] Otherwise, the marker box is placed outside the principal block
        // box".
        // NB: So the marker ends at the start of the list item's border box, rather than of its content box: Padding
        //     and borders at the start of the list item move its contents, but not its marker.
        // A disc, circle or square marker is its symbol followed by a space, which leaves it closer to the list item's
        // text than markers usually sit. So it ends a little further from the list item's border box.
        const PREDEFINED_SYMBOL_MARKER_END_SPACING: i64 = 5;
        let end_spacing = if super::generated_content::marker_shows_predefined_symbol(*marker_style, *list_item_style) {
            CssPixels::from_integer(PREDEFINED_SYMBOL_MARKER_END_SPACING)
                .scaled(f64::from(marker_style.effective_zoom()))
        } else {
            CssPixels::default()
        };
        let collapsed = list_item.cells.uses_collapsing_borders_model();
        let marker_inline_offset = if list_item_style.direction() == direction::LTR {
            inline_space_used_before_list_item_elements_formatted.left
                - list_item.cells.border_box_left(collapsed)
                - marker_inline_size
                - end_spacing
        } else {
            list_item.cells.content_inline_size + list_item.cells.border_box_right(collapsed) + end_spacing
                - inline_space_used_before_list_item_elements_formatted.right
        };
        let marker_block_offset = if let Some(list_item_first_baseline) = list_item_first_baseline
            && let Some(marker_first_baseline) = layout.baselines().first
        {
            list_item_first_baseline - marker_first_baseline
        } else if let Some(marker_line) = marker_line {
            let (baseline, _) = self.line_box_created_by_outside_marker(list_item.node, marker_line);
            baseline - marker_line.ascent
        } else {
            round_css_pixels(Self::marker_centered_block_offset(
                marker_style.line_height(),
                marker_block_size,
            ))
        };

        formatting_context::place_child(
            &self.run,
            marker,
            layout.placed_child(),
            FfiCssPixelPoint {
                x: round_css_pixels(marker_inline_offset),
                y: marker_block_offset,
            },
            None,
            layout.into_fragment_arrival(&self.run),
        );
        marker_block_offset
            + marker_block_size
            + marker_metrics.border_box_bottom(marker_metrics.uses_collapsing_borders_model())
    }

    /// Lays out the contents of `node`, a child with a formatting context of its own, and returns its layout.
    fn layout_inside(
        &self,
        run: &FormattingContextRun<'pass>,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: LayoutInput,
        force_independent_context_run: bool,
    ) -> formatting_context::ChildLayout {
        let layout = formatting_context::layout_inside_child_with_input_cells(
            run,
            Some(self),
            None,
            sized_child.node,
            input,
            self.metrics_of(sized_child),
            self.take_table_inline_layout_of(sized_child.node),
            force_independent_context_run,
            block_container.percentage_block_insets_have_definite_basis,
        );
        layout.report_percentage_block_size_dependency_of(run, sized_child.node);
        layout
    }

    /// Gives `node`, a child of a table cell with a length height, the percentage basis that row measurement uses:
    /// none for most boxes, so a percentage height acts as auto, the cell's specified height for a replaced box, and
    /// zero for a scrollable box. It's kept out of line, so its locals stay out of the recursive block-layout frames.
    #[inline(never)]
    pub(super) fn adjust_table_cell_child_input(
        &self,
        node: Node,
        containing_block: &BlockContainer,
        input: &mut LayoutInput,
    ) {
        let facts = self.facts(node);
        if !facts.is_box() || facts.document_in_quirks_mode() || facts.is_absolutely_positioned() {
            return;
        }
        let mut cell = containing_block.node;
        while !cell.is_invalid() && self.facts(cell).is_anonymous() && !self.facts(cell).is_table_cell() {
            cell = self.containing_block(cell);
        }
        if cell.is_invalid() || !self.facts(cell).is_table_cell() {
            return;
        }
        let metrics = if cell == containing_block.node {
            &containing_block.cells
        } else if cell == self.run.box_ {
            &self.root_cells
        } else {
            return;
        };
        let cell_style = self.style(cell);
        if !cell_style.height().is_length() {
            return;
        }
        let basis = if facts.is_replaced_box() {
            // https://drafts.csswg.org/css-tables-3/#row-layout
            // AD-HOC: Row layout gives a replaced descendant with a percentage height an automatic height while the
            //         row is measured. For web compatibility, it resolves against the cell's specified height instead,
            //         before the rows are sized and after.
            let mut basis = cell_style.height().to_px(CssPixels::default());
            if cell_style.box_sizing() == box_sizing::BORDER_BOX {
                let collapsed = metrics.uses_collapsing_borders_model;
                basis -= metrics.border_box_top(collapsed) + metrics.border_box_bottom(collapsed);
            }
            basis.max(CssPixels::default())
        } else if !metrics.has_definite_block_size
            && self.style(node).height().contains_percentage()
            && matches!(self.style(node).overflow_y(), overflow::AUTO | overflow::SCROLL)
        {
            // A scrollable percentage-height child contributes zero while its cell's row is measured.
            // https://drafts.csswg.org/css-tables-3/#row-layout
            CssPixels::default()
        } else {
            return;
        };
        input.containing_block_constraints.percentage_basis_block_size = Some(basis);
        input.available_space.block_size = AvailableSize::definite(basis);
    }

    fn child_layout_input(
        &self,
        containing_block: BlockContainer,
        containing_input: LayoutInput,
        available_space: AvailableSpace,
    ) -> LayoutInput {
        let sizing = self.sizing();
        let containing_block_constraints = sizing.constraints_for_child_context(
            containing_block.node,
            &containing_block.cells,
            containing_input.containing_block_constraints,
        );
        let mut available_space = available_space;
        if self.facts(containing_block.node).is_anonymous_button_content_box()
            && let Some(block_size) = containing_block_constraints.percentage_basis_block_size
        {
            // NB: Percentage heights inside the anonymous content box use the button's height, including during
            //     intrinsic measurement of the content box itself.
            available_space.block_size = AvailableSize::definite(block_size);
        }
        LayoutInput {
            available_space,
            containing_block_constraints,
            sizing: RootSizingDirectives::default(),
            participation: ParticipationInParentFormattingContext::BlockLevel,
        }
    }

    /// Lays out and places `node`, and returns its outcome where the parent flow holds the box.
    #[allow(clippy::too_many_arguments)]
    fn layout_block_level_box(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        interrupted_inline_content: Option<InterruptedInlineContent>,
    ) -> Option<BlockLevelBoxOutcome> {
        let laid_out = self.layout_and_place_block_level_box(
            run,
            node,
            block_container,
            input,
            containing_block_position_in_root,
            interrupted_inline_content,
        )?;
        let content_offset = laid_out.content_offset.unwrap_or_default();
        let laid_out_box = laid_out.laid_out_box;
        let cells = laid_out_box.cells;
        let content_baselines = laid_out_box.baselines;
        let baselines_in_containing_block = formatting_context::baselines_laid_out_child_gives_container(
            &self.run.pass,
            formatting_context::LaidOutChild {
                node,
                metrics: &cells,
                content_baselines,
                content_offset,
            },
        );
        if baselines_in_containing_block.first.is_some() {
            self.outside_marker_line.set(None);
        }
        let outcome = BlockLevelBoxOutcome {
            content_offset,
            is_placed: laid_out.content_offset.is_some(),
            cells,
            content_baselines,
            collapses_through: laid_out.collapses_through,
            is_invisible_for_line_clamp: laid_out.fragment_facts.show.is_invisible_for_line_clamp,
            can_break_inside: self.box_can_break_inside(node, laid_out.has_unbreakable_lines),
            broken_inside: laid_out.broken_inside,
            baselines_in_containing_block,
            margin_box_block_end: laid_out.margin_box_block_end,
            collapsed_margin_after_clearance: laid_out.collapsed_margin_after_clearance,
            deferred_legend: laid_out.deferred_legend,
        };
        if self.keeps_column_box_layouts() && !self.facts(node).is_floating() {
            self.note_column_content_block_end(
                containing_block_position_in_root.y
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container.node)
                    + outcome.content_offset.y
                    + outcome.content_block_size()
                    + outcome.border_box_bottom(),
            );
        }
        Some(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_and_place_block_level_box(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        block_container: BlockContainer,
        mut input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        interrupted_inline_content: Option<InterruptedInlineContent>,
    ) -> Option<LaidOutBlockLevelBox> {
        self.adjust_table_cell_child_input(node, &block_container, &mut input);
        let facts = self.facts(node);
        let containing_line_box_fragment = interrupted_inline_content.and_then(|interrupted| interrupted.line);

        if facts.is_absolutely_positioned() {
            // The static position sits where the next in-flow box would be placed, so the
            // collapsed margin pending from preceding siblings applies to it as well.
            let pending_margin = self.margin_state().pending_margin_for_next_box();
            // NB: An originally-inline absolutely positioned box never reaches this path; the tree
            //     builder keeps out-of-flow boxes in inline context, where static position markers
            //     pin them at their exact flow position.
            self.register_contained_abspos_child(
                node,
                pending_margin
                    + self
                        .block_offset_of_current_block_container
                        .get()
                        .expect("a block container flow cursor is active"),
                block_container,
            );
            return None;
        }

        if facts.is_list_item_marker_box() && !facts.is_floating() {
            return None;
        }

        // NOTE: It is possible to encounter SVGMaskBox and SVGClipBox nodes while doing layout of the
        //       formatting context established by a <foreignObject> that references them. Skip them
        //       before sizing them; SVGFormattingContext lays them out on behalf of the referencing
        //       element.
        if facts.is_svg_mask_box() || facts.is_svg_clip_box() {
            return None;
        }

        let block_container_inline_size = block_container.cells.content_inline_size;
        // NB: A child with a formatting context of its own is sized in these cells ahead of its run, which takes them.
        //     A box without one is laid out in them.
        let cells_of_child = Cell::new(used_values::cells_before_sizing(
            &self.run.pass,
            node,
            input.containing_block_constraints,
        ));
        let sized_child = if formatting_context::formatting_context_type_created_by_box(facts).is_some() {
            ChildSizedHere::ahead_of_its_run(node, &cells_of_child)
        } else {
            ChildSizedHere::laid_out_in(node, &cells_of_child)
        };
        let _percentage_block_size_dependency_tracking = self
            .run
            .state
            .track_percentage_block_size_dependency_while_laying_out(node);
        let mut fragment_facts = run_state::FragmentFactsDecidedByParent::default();
        if self.laying_out_invisible_line_clamp_content.get() {
            fragment_facts.show.hide_after_clamp_point();
        }
        if facts.is_anonymous_button_content_wrapper() {
            let only_for_button_content_alignment = block_container
                .cells
                .has_definite_block_size_only_for_button_content_alignment;
            self.update_cells_of(sized_child, |cells| {
                cells.has_definite_block_size_only_for_button_content_alignment = only_for_button_content_alignment;
            });
        }

        self.resolve_vertical_box_model_metrics(
            sized_child,
            block_container_inline_size,
            input.containing_block_constraints,
        );
        assert_eq!(self.containing_block(node), block_container.node);
        let continuation = self
            .run
            .fragmentainer
            .is_some()
            .then(|| {
                self.pending_continuation_token
                    .borrow_mut()
                    .take_if(|token| token.node == node)
            })
            .flatten();
        let fragments_inside = self.run.fragmentainer.is_some() && self.break_mode.get() != BreakMode::NoBreaks;
        let suppresses_fragmentation_inside = fragments_inside && facts.node_has_size_containment();
        let suppresses_unforced_breaks_inside = fragments_inside
            && !suppresses_fragmentation_inside
            && self.break_mode.get() == BreakMode::AllBreaks
            && fragmentation::avoids_column_break_inside(self.style(node).break_inside())
            && self.fragmentainer_has_content.get();
        let mut continuation_padding_top = CssPixels::default();
        if continuation.is_some() {
            continuation_padding_top = self.metrics_of(sized_child).padding_top();
            self.update_cells_of(sized_child, |cells| {
                cells.margin_top = CssPixels::default();
                cells.border_top = CssPixels::default();
                cells.padding_top = CssPixels::default();
            });
            fragment_facts.breaks.continues_from_previous = true;
        }

        if facts.is_floating() {
            let block_offset = self
                .block_offset_of_current_block_container
                .get()
                .expect("a block container flow cursor is active");
            let margin_top = self.margin_state().pending_margin_for_next_box();
            let (_, float_handed_back_by_its_run, float_content_offset) = self.layout_floating_box(
                run,
                sized_child,
                block_container,
                input,
                containing_block_position_in_root,
                margin_top + block_offset,
                None,
                fragment_facts,
            );
            return Some(LaidOutBlockLevelBox {
                content_offset: float_content_offset,
                margin_box_block_end: self
                    .floats
                    .borrow()
                    .last()
                    .map(|floating_box| floating_box.bottom_margin_edge),
                ..LaidOutBlockLevelBox::of_box(
                    float_handed_back_by_its_run
                        .expect("a floating box of a block formatting context is laid out by a run of its own"),
                    fragment_facts,
                )
            });
        }

        if let Some(placed_child) = self.place_child_if_its_layout_ahead_stands(
            sized_child,
            block_container,
            containing_block_position_in_root,
            fragment_facts,
        ) {
            return Some(placed_child);
        }
        let mut in_flow_reuse = match self.probe_in_flow_reuse(
            node,
            block_container.node,
            block_container_inline_size,
            input.clone(),
            containing_line_box_fragment,
            containing_block_position_in_root,
            continuation.is_some(),
        ) {
            InFlowReuse::Hit { entry, fragment } => {
                let in_open_top_margin_group = self.margin_state().has_open_top_margin_group();
                let reused = self.reuse_in_flow_child(
                    sized_child,
                    block_container,
                    &entry,
                    fragment_tree::RunRootFragment::propagating_nothing(fragment),
                    containing_block_position_in_root,
                    interrupted_inline_content.is_some(),
                );
                self.note_floats_read_by_reused_contents(
                    node,
                    &entry,
                    reused.content_offset,
                    containing_block_position_in_root,
                    in_open_top_margin_group,
                );
                self.note_placement_a_shift_record_may_stand_for(
                    node,
                    reused.placed.as_ref(),
                    entry.depends_on_percentage_block_size,
                );
                return Some(LaidOutBlockLevelBox {
                    content_offset: Some(reused.content_offset),
                    margin_box_block_end: Some(reused.margin_box_block_end),
                    collapses_through: reused.collapses_through,
                    collapsed_margin_after_clearance: reused.collapsed_margin_after_clearance,
                    ..LaidOutBlockLevelBox::of_box(
                        Self::laid_out_box_of_box_laid_out_here(sized_child, entry.baselines),
                        fragment_facts,
                    )
                });
            }
            attempt => attempt,
        };

        let is_in_flow_candidate = self.run.fragmentainer.is_some() && self.is_first_or_last_in_flow_candidate(node);
        let discards_block_start_margin =
            is_in_flow_candidate && self.discard_block_start_margin_of_next_child.replace(false);
        let top_margins_before_child = {
            let margin_state = self.margin_state();
            margin_state
                .has_open_top_margin_group()
                .then_some(margin_state.margins_since_reset)
        };
        // A quirky block-start margin that collapses into the block start of a quirks-mode body or table cell is left
        // out, by clearance too.
        let block_start_margin_is_quirky = self.facts(node).has_quirky_block_start_margin();
        let ignores_block_start_margin = block_start_margin_is_quirky && self.margin_state().ignores_quirky_margins();
        if !discards_block_start_margin {
            self.margin_state_mut()
                .add_margin_of_box(self.metrics_of(sized_child).margin_top(), block_start_margin_is_quirky);
        }
        let block_start_margin = if discards_block_start_margin || ignores_block_start_margin {
            CssPixels::default()
        } else {
            self.metrics_of(sized_child).margin_top()
        };
        // NB: Margins don't stay together across a block-level box with clearance that interrupts lines.
        let margins_after_clearance = self.clear_floating_boxes(
            node,
            None,
            Some(BlockLevelBoxInFlow {
                block_start_margin,
                containing_block_inline_size: block_container_inline_size,
                input: &input,
            }),
            containing_block_position_in_root,
        );
        let introduced_clearance = margins_after_clearance.is_some();
        let margins_after_clearance = margins_after_clearance.filter(|_| interrupted_inline_content.is_none());
        if introduced_clearance {
            self.margin_state_mut().reset();
        }
        // NB: What the box reads to clear floats decides where it goes, which reuse finds out anew, and not what its
        //     contents do. So it belongs to the reads of the flow the box is in.
        if let InFlowReuse::Store {
            float_reads_before_child,
            introduced_clearance: clearance_of_stored_layout,
            ..
        } = &mut in_flow_reuse
        {
            *float_reads_before_child = float_reads_before_child.including(self.float_reads.take());
            *clearance_of_stored_layout = introduced_clearance;
        }
        self.margin_state_mut().update_open_top_margin_group();

        let style = self.style(node);
        let block_size_is_definite_from_aspect_ratio =
            self.resolve_block_size_known_ahead_of_contents(sized_child, &input);

        if formatting_context::formatting_context_type_created_by_box(facts).is_none() && !facts.is_block_container() {
            // Keep the C++ behavior: diagnose and skip this unsupported box after its
            // vertical metrics have been resolved.
            ak::warnln!("FIXME: Block-level box is not BlockContainer but does not create formatting context");
            formatting_context::propagate_percentage_block_size_dependency_to_containing_block(
                run.state,
                &self.run.pass,
                node,
                self.sizing().resolve_percentage_block_size_dependency(node),
            );
            return Some(LaidOutBlockLevelBox {
                collapses_through: self.margins_collapse_through(sized_child, introduced_clearance, None),
                ..LaidOutBlockLevelBox::of_box(
                    Self::laid_out_box_of_box_laid_out_here(sized_child, DerivedBaselines::default()),
                    fragment_facts,
                )
            });
        }

        let continuation_inner_size_excess = if continuation.is_some()
            && (if block_size_is_definite_from_aspect_ratio && style.height().is_auto() {
                style.box_sizing_for_aspect_ratio()
            } else {
                style.box_sizing()
            }) == box_sizing::BORDER_BOX
        {
            continuation_padding_top
        } else {
            CssPixels::default()
        };
        let unplaced = self.lay_out_unplaced_block_level_box(
            run,
            sized_child,
            block_container,
            input,
            containing_block_position_in_root,
            BlockLevelBoxLayoutPrelude {
                fragment_facts,
                continuation,
                continuation_inner_size_excess,
                suppresses_fragmentation_inside,
                suppresses_unforced_breaks_inside,
                is_in_flow_candidate,
                discards_block_start_margin,
                introduced_clearance,
                margins_after_clearance,
                top_margins_before_child: top_margins_before_child.filter(|_| !introduced_clearance),
            },
        );
        Some(self.place_laid_out_block_level_box(sized_child, unplaced, in_flow_reuse, interrupted_inline_content))
    }

    /// Lays out `sized_child`, a block-level box of this flow with a formatting context of its own, where `placement`
    /// puts it, and returns its layout with the border box offsets of a table box before its run. A box that avoids
    /// floats is placed again, and laid out again, where its layout shows that it reaches floats that leave it less
    /// room than the ones it was placed beside: `placement` is where it ends up.
    // NB: This is out of line to keep what it holds off the stack of every level of nested boxes.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn lay_out_child_with_own_formatting_context_past_floats(
        &self,
        run: &FormattingContextRun<'pass>,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: &LayoutInput,
        definite_content_block_size_of_fieldset_to_fill: Option<CssPixels>,
        inline_space_used_before_children_formatted: inline_formatting_context::SpaceUsedByFloats,
        content_block_offset_before_floats: CssPixels,
        mut containing_block_rect_in_root_now: CssPixelRect,
        top_margins_before_child: &mut Option<CollapsedMargins>,
        placement: &mut InFlowBoxPlacement,
        flow_places_box: bool,
    ) -> (formatting_context::ChildLayout, Option<(CssPixels, CssPixels)>) {
        let node = sized_child.node;
        let available_space = input.available_space;
        let is_table_formatting_context = formatting_context::formatting_context_type_created_by_box(self.facts(node))
            == Some(formatting_context::FormattingContextType::Table);
        let avoids_floats = flow_places_box
            && self.has_floating_boxes()
            && matches!(available_space.inline_size, AvailableSize::Definite(_))
            && self.box_should_avoid_floats_because_it_establishes_fc(node);
        let laid_out = loop {
            let inside_layout_input = LayoutInput {
                available_space,
                containing_block_constraints: input.containing_block_constraints,
                sizing: RootSizingDirectives {
                    forced_content_block_size: geometry::PackedOptionalCssPixels::from(
                        definite_content_block_size_of_fieldset_to_fill.map(|fieldset_content_block_size| {
                            let metrics = self.metrics_of(sized_child);
                            (fieldset_content_block_size
                                - placement.content_block_offset
                                - metrics.border_box_bottom(false)
                                - metrics.margin_bottom())
                            .max(CssPixels::default())
                        }),
                    ),
                    forced_min_border_box_block_size: if is_table_formatting_context {
                        input.sizing.forced_min_border_box_block_size
                    } else {
                        geometry::PackedOptionalCssPixels::from(None)
                    },
                    forced_table_box_border_box_inline_size: if is_table_formatting_context {
                        input.sizing.forced_table_box_border_box_inline_size
                    } else {
                        geometry::PackedOptionalCssPixels::from(None)
                    },
                    table_box_content_block_offset_in_wrapper: geometry::PackedOptionalCssPixels::from(
                        is_table_formatting_context.then_some(placement.content_block_offset),
                    ),
                    outer_float_intrusion_before_list_item_children: inline_space_used_before_children_formatted,
                    ..RootSizingDirectives::default()
                },
                participation: ParticipationInParentFormattingContext::BlockLevel,
            };
            let pre_run_table_border_box = is_table_formatting_context.then(|| {
                let metrics = self.metrics_of(sized_child);
                (metrics.border_box_left(false), metrics.border_box_top(false))
            });
            let layout = self.layout_inside(run, sized_child, block_container, inside_layout_input, true);
            assert!(
                layout.result().is_some(),
                "a block-level box with a formatting context of its own is laid out by its run"
            );
            if !avoids_floats {
                break (layout, pre_run_table_border_box);
            }
            // https://drafts.csswg.org/css2/#floats
            // The border box of a table, a block-level replaced element, or an element in the normal flow that
            // establishes a new block formatting context (such as an element with overflow other than visible) must
            // not overlap the margin box of any floats in the same block formatting context as the element itself.
            // NB: Only laying the box out shows how far it reaches, and so which floats are beside it. Where it
            //     reaches floats that leave it less room than the ones it was placed beside, it's placed again beside
            //     all of them, which can narrow it or move it down, and laid out again.
            let cells = layout.cells();
            let collapses_borders = cells.uses_collapsing_borders_model();
            let border_box_block_size = cells.border_box_block_size(collapses_borders);
            let is_measured_over_its_block_size = self
                .laid_out_block_size_of_box_avoiding_floats
                .get()
                .is_some_and(|(_, measured)| border_box_block_size <= measured);
            if is_measured_over_its_block_size
                || !self.border_box_overlaps_floats(CssPixelRect {
                    x: containing_block_rect_in_root_now.x + placement.content_inline_offset
                        - cells.border_box_left(collapses_borders),
                    y: containing_block_rect_in_root_now.y + placement.content_block_offset
                        - cells.border_box_top(collapses_borders),
                    width: cells.border_box_inline_size(collapses_borders),
                    height: border_box_block_size,
                })
            {
                break (layout, pre_run_table_border_box);
            }
            self.laid_out_block_size_of_box_avoiding_floats
                .set(Some((node, border_box_block_size)));
            let placement_beside_all_floats = self.place_in_flow_box_past_floats(
                sized_child,
                block_container,
                input,
                content_block_offset_before_floats,
                &mut containing_block_rect_in_root_now,
                top_margins_before_child,
            );
            if placement_beside_all_floats == *placement {
                break (layout, pre_run_table_border_box);
            }
            *placement = placement_beside_all_floats;
        };
        self.laid_out_block_size_of_box_avoiding_floats.set(None);
        laid_out
    }

    /// Lays out `sized_child` where the flow stands, and leaves placing it to the caller.
    fn lay_out_unplaced_block_level_box(
        &self,
        run: &FormattingContextRun<'pass>,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        prelude: BlockLevelBoxLayoutPrelude,
    ) -> UnplacedBlockLevelBox {
        let BlockLevelBoxLayoutPrelude {
            mut fragment_facts,
            continuation,
            continuation_inner_size_excess,
            suppresses_fragmentation_inside,
            suppresses_unforced_breaks_inside,
            is_in_flow_candidate,
            discards_block_start_margin,
            introduced_clearance,
            margins_after_clearance,
            mut top_margins_before_child,
        } = prelude;
        let node = sized_child.node;
        let available_space = input.available_space;
        let facts = self.facts(node);
        let style = self.style(node);
        let independent_type = formatting_context::formatting_context_type_created_by_box(facts);
        let has_independent_formatting_context = independent_type.is_some();
        let block_offset = self
            .block_offset_of_current_block_container
            .get()
            .expect("a block container flow cursor is active");

        // If first child margin top will collapse with margin-top of containing block then margin-top of child is 0
        let margin_top = self.margin_state().pending_margin_for_next_box();

        let box_opens_top_margin_group = !has_independent_formatting_context
            && continuation.is_none()
            && self.cells_laid_out_here(sized_child).border_top() == CssPixels::default()
            && self.cells_laid_out_here(sized_child).padding_top() == CssPixels::default()
            && !self.margin_state().has_open_top_margin_group();

        let container_facts = self.facts(block_container.node);
        let box_is_positioned_by_fieldset_layout =
            container_facts.is_fieldset_box() && container_facts.rendered_legend() == node;

        // Earlier sibling placement may have invalidated cached float bands.
        self.rebuild_float_bands();

        let content_block_offset_before_floats =
            block_offset + margin_top + self.metrics_of(sized_child).border_box_top(false);
        let containing_block_rect_in_root =
            self.containing_block_rect(block_container, containing_block_position_in_root);
        let mut containing_block_rect_in_root_now = containing_block_rect_in_root.translated(
            CssPixels::default(),
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node),
        );

        let mut placement = self.place_in_flow_box_past_floats(
            sized_child,
            block_container,
            &input,
            content_block_offset_before_floats,
            &mut containing_block_rect_in_root_now,
            &mut top_margins_before_child,
        );
        let content_position_in_root_now = |content_block_offset: CssPixels| FfiCssPixelPoint {
            x: containing_block_rect_in_root_now.x,
            y: containing_block_rect_in_root_now.y + content_block_offset,
        };
        let InFlowBoxPlacement {
            content_inline_offset,
            content_block_offset,
            content_inline_size: content_inline_size_now,
        } = placement;

        let is_list_item_box = facts.is_list_item_box();
        let marker = facts.list_item_marker();

        let mut pending_position = None;
        let mut legend_flow_position = None;
        if box_is_positioned_by_fieldset_layout {
            legend_flow_position = Some(geometry::LogicalOffset {
                inline_offset: content_inline_offset,
                block_offset: content_block_offset,
            });
        } else if !box_opens_top_margin_group {
            pending_position = Some(FfiCssPixelPoint {
                x: content_inline_offset,
                y: content_block_offset,
            });
        }

        let available_space_for_block_size_resolution = self.sizing().available_space_for_block_size_resolution(
            node,
            available_space,
            input.containing_block_constraints,
        );

        // Whether a block size is treated as automatic can depend on the
        // inline size being definite (aspect-ratio transfer), which an
        // independent run only commits in its prelude — so independent
        // children resolve these pre-body block sizes there instead.
        if !has_independent_formatting_context {
            self.resolve_block_size_before_contents(
                sized_child,
                available_space_for_block_size_resolution,
                input.containing_block_constraints,
            );
        }

        if continuation.is_some() && self.cells_laid_out_here(sized_child).has_definite_block_size() {
            let used = self.cells_laid_out_here(sized_child);
            used.set_content_block_size(
                (used.content_block_size() - continuation_inner_size_excess).max(CssPixels::default()),
            );
        }

        // Before we insert the children of a list item we need to know the location of the marker.
        // If we do not do this then left-floating elements inside the list item will push the marker to the right,
        // in some cases even causing it to overlap with the non-floating content of the list.
        let mut inline_space_used_before_children_formatted = inline_formatting_context::SpaceUsedByFloats::default();
        if is_list_item_box && !marker.is_invalid() {
            let marker_facts = self.facts(marker);
            if !marker_facts.list_marker_is_inside() {
                let marker_style = self.style(marker);
                let estimated_block_size = line_builder::content_area_block_size(marker_style);
                let marker_block_offset =
                    Self::marker_centered_block_offset(marker_style.line_height(), estimated_block_size);
                let list_item_block_size = self.metrics_of(sized_child).content_block_size();
                inline_space_used_before_children_formatted = self.intrusion_by_floats_into_rect(
                    CssPixelRect {
                        x: content_position_in_root_now(content_block_offset).x + content_inline_offset,
                        y: content_position_in_root_now(content_block_offset).y,
                        width: content_inline_size_now,
                        height: list_item_block_size,
                    }
                    .into(),
                    marker_block_offset,
                    marker_block_offset,
                );
                if box_opens_top_margin_group {
                    self.note_float_read_before_top_margins_settled();
                }
            }
        }

        let break_mode_outside = self.break_mode.get();
        if suppresses_fragmentation_inside {
            self.break_mode.set(BreakMode::NoBreaks);
        } else if suppresses_unforced_breaks_inside {
            self.break_mode.set(BreakMode::ForcedBreaksOnly);
        }
        let mut baselines_of_contents_laid_out_in_this_flow = None;
        let mut summary_of_children_laid_out_in_this_flow = None;
        let mut outside_marker_laid_out_before_contents = None;
        let mut fragment_arrival_of_child_with_own_formatting_context = None;
        // NB: A child its own run laid out is placed as that run handed it back, and any other with its cells here.
        let mut child_handed_back_by_its_run = None;
        let mut laid_out_box_handed_back_by_its_run = None;
        let mut own_top_margin_group_of_contents = None;
        let mut run_reported_percentage_block_size_dependency = false;
        if has_independent_formatting_context {
            // Margins of elements that establish new formatting contexts do not collapse with their in-flow children
            self.margin_state_mut().reset();

            let definite_content_block_size_of_fieldset_to_fill = (container_facts.is_fieldset_box()
                && node_facts::node_is_fieldset_content_wrapper(facts.data(), facts.computed_values_view_if_styled()))
            .then_some(input.containing_block_constraints.percentage_basis_block_size)
            .flatten();
            let (layout, pre_run_table_border_box) = self.lay_out_child_with_own_formatting_context_past_floats(
                run,
                sized_child,
                block_container,
                &input,
                definite_content_block_size_of_fieldset_to_fill,
                inline_space_used_before_children_formatted,
                content_block_offset_before_floats,
                containing_block_rect_in_root_now,
                &mut top_margins_before_child,
                &mut placement,
                pending_position.is_some(),
            );
            if let Some(position) = pending_position.as_mut() {
                *position = FfiCssPixelPoint {
                    x: placement.content_inline_offset,
                    y: placement.content_block_offset,
                };
            }
            let laid_out_box = LaidOutBox::of_layout(&layout);
            run_reported_percentage_block_size_dependency = layout.child_depends_on_percentage_block_size();
            child_handed_back_by_its_run = Some(layout.placed_child());
            fragment_arrival_of_child_with_own_formatting_context = layout.into_fragment_arrival(run);
            let table_box = laid_out_box.cells;
            laid_out_box_handed_back_by_its_run = Some(laid_out_box);
            if container_facts.is_table_wrapper() && style.display().is_table_inside() {
                self.table_box_in_wrapper_border_box_inline_size.set(Some(
                    table_box.border_box_inline_size(table_box.uses_collapsing_borders_model()),
                ));
                self.table_box_in_wrapper_border_box_block_size.set(Some(
                    table_box.border_box_block_size(table_box.uses_collapsing_borders_model()),
                ));
                if table_box.uses_collapsing_borders_model()
                    && let Some(position) = pending_position.as_mut()
                    && let Some((pre_run_border_box_left, pre_run_border_box_top)) = pre_run_table_border_box
                {
                    position.x += table_box.border_box_left(true) - pre_run_border_box_left;
                    position.y += table_box.border_box_top(true) - pre_run_border_box_top;
                }
            }
        } else {
            // This box participates in the current block container's flow.
            let space_available_for_children = if facts.is_anonymous() {
                available_space
            } else {
                self.cells_laid_out_here(sized_child)
                    .available_inner_space_or_constraints_from(available_space)
            };
            let is_quirky_margin_container = facts.ignores_quirky_margins_at_its_edges();
            let margin_state_of_contents = if self.cells_laid_out_here(sized_child).border_top() > CssPixels::default()
                || self.cells_laid_out_here(sized_child).padding_top() > CssPixels::default()
            {
                // margin-top of block container can't collapse with its children if it has non-zero border or padding.
                self.margin_state_mut().reset();
                BlockMarginState::of_contents_after_block_start_edge(node)
                    .ignoring_quirky_margins(is_quirky_margin_container)
            } else {
                // Contents whose margins collapse with those before them go on leaving out the quirky margins that
                // collapse into the block start of a quirks-mode body or table cell.
                let ignores_quirky_margins = is_quirky_margin_container || self.margin_state().ignores_quirky_margins();
                if box_opens_top_margin_group {
                    BlockMarginState::of_contents_collapsing_into_own_block_start_margin(node, introduced_clearance)
                } else if self.margin_state().has_open_top_margin_group() {
                    BlockMarginState::of_contents_joining_enclosing_group(node)
                } else {
                    BlockMarginState::of_contents_continuing_margins_of(node, &self.margin_state())
                }
                .ignoring_quirky_margins(ignores_quirky_margins)
            };
            self.enter_margin_state_of_contents(margin_state_of_contents);
            if is_in_flow_candidate {
                self.discard_block_start_margin_of_next_child.set(
                    discards_block_start_margin
                        && !facts.children_are_inline()
                        && self.cells_laid_out_here(sized_child).border_top() == CssPixels::default()
                        && self.cells_laid_out_here(sized_child).padding_top() == CssPixels::default(),
                );
            }
            let content_box_position_in_root = FfiCssPixelPoint {
                x: containing_block_position_in_root.x + content_inline_offset,
                y: containing_block_position_in_root.y + content_block_offset,
            };
            self.incoming_container_token.replace(continuation.clone());
            let node_as_block_container =
                BlockContainer::laid_out_in(&self.run.pass, node, self.metrics_of(sized_child), block_container);
            if is_list_item_box && continuation.is_none() {
                outside_marker_laid_out_before_contents =
                    Some(self.layout_outside_marker_before_contents(run, node_as_block_container));
            }
            let mut children_summary = if facts.children_are_inline() {
                self.layout_inline_children(
                    run,
                    node_as_block_container,
                    input.clone(),
                    content_box_position_in_root,
                    space_available_for_children,
                )
            } else {
                self.layout_block_level_children(
                    run,
                    node_as_block_container,
                    input.clone(),
                    content_box_position_in_root,
                    space_available_for_children,
                )
            };
            if let Some(outside_marker) = &outside_marker_laid_out_before_contents {
                self.finish_contents_of_list_item(node, outside_marker, &mut children_summary);
            }
            children_summary.pending_margins_collapse_through_block_start =
                self.margin_state().has_open_top_margin_group();
            baselines_of_contents_laid_out_in_this_flow = Some(children_summary.baselines);
            summary_of_children_laid_out_in_this_flow = Some(children_summary);
            if is_in_flow_candidate {
                self.discard_block_start_margin_of_next_child.set(false);
            }
            if box_opens_top_margin_group {
                let (own_top_margin_group, resolved_margin_top) = self.resolve_own_top_margin_group();
                own_top_margin_group_of_contents = Some(own_top_margin_group);
                let final_content_block_offset = if introduced_clearance {
                    content_block_offset
                } else {
                    block_offset + resolved_margin_top + self.cells_laid_out_here(sized_child).border_box_top(false)
                };
                if box_is_positioned_by_fieldset_layout {
                    legend_flow_position = Some(geometry::LogicalOffset {
                        inline_offset: content_inline_offset,
                        block_offset: final_content_block_offset,
                    });
                } else {
                    pending_position = Some(FfiCssPixelPoint {
                        x: content_inline_offset,
                        y: final_content_block_offset,
                    });
                }
                self.translate_floats_in_subtree(
                    node,
                    FfiCssPixelPoint {
                        x: CssPixels::default(),
                        y: final_content_block_offset - content_block_offset,
                    },
                );
            }
        }

        // An independent run resolved its automatic block size in its own epilogue; same-flow children still resolve
        // here.
        if !has_independent_formatting_context {
            self.resolve_block_size_after_contents(
                sized_child,
                available_space_for_block_size_resolution,
                input.containing_block_constraints,
                summary_of_children_laid_out_in_this_flow.as_ref(),
            );
        }

        if let Some(continuation) = &continuation {
            self.size_continuation(
                sized_child,
                continuation.consumed_block_size,
                continuation_inner_size_excess,
                available_space_for_block_size_resolution,
                input.containing_block_constraints,
                summary_of_children_laid_out_in_this_flow.as_ref(),
            );
        }

        let has_unbreakable_lines = summary_of_children_laid_out_in_this_flow
            .as_ref()
            .is_some_and(ChildrenSummary::has_unbreakable_lines);
        let mut broken_token_of_box = None;
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            let content_block_start_in_root = pending_position.map(|position| {
                containing_block_position_in_root.y
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                    + position.y
            });
            let stop_token_of_children = summary_of_children_laid_out_in_this_flow
                .as_mut()
                .and_then(|summary| summary.fragmentainer_stop_token.take());
            let children = summary_of_children_laid_out_in_this_flow.as_ref();
            let broken_token = stop_token_of_children.or_else(|| {
                if !self.allows_unforced_breaks() {
                    return None;
                }
                let block_size = fragmentainer.block_size?;
                let content_block_start_in_root = content_block_start_in_root?;
                let can_break_after_block_start_edges = self.box_can_break_inside(node, has_unbreakable_lines)
                    && content_block_start_in_root - self.cells_laid_out_here(sized_child).border_box_top(false)
                        < block_size;
                if can_break_after_block_start_edges && content_block_start_in_root > block_size {
                    fragmentainer.note_space_shortage(content_block_start_in_root);
                }
                let breaks_inside = can_break_after_block_start_edges
                    && content_block_start_in_root <= block_size
                    && content_block_start_in_root + self.cells_laid_out_here(sized_child).content_block_size()
                        > block_size
                    && content_block_start_in_root
                        + children
                            .map_or(CssPixels::default(), ChildrenSummary::block_end_of_content)
                            .max(self.unbreakable_content_floor(node, children))
                        <= block_size;
                breaks_inside.then(|| {
                    std::rc::Rc::new(fragmentation::BlockBreakToken {
                        node,
                        consumed_block_size: CssPixels::default(),
                        deferred_floats: Vec::new(),
                        resume: fragmentation::BlockResume::AfterChildren,
                    })
                })
            });
            if let Some(mut token) = broken_token {
                let used = self.cells_laid_out_here(sized_child);
                if let (Some(block_size), Some(content_block_start_in_root)) =
                    (fragmentainer.block_size, content_block_start_in_root)
                {
                    let content_block_size = used.content_block_size();
                    let remaining_block_size = (block_size - content_block_start_in_root).max(CssPixels::default());
                    fragmentainer.note_space_shortage(content_block_start_in_root + content_block_size);
                    used.set_content_block_size(if used.has_definite_block_size() {
                        content_block_size.min(remaining_block_size)
                    } else {
                        remaining_block_size
                    });
                }
                used.update_cells(|cells| {
                    cells.padding_bottom = CssPixels::default();
                    cells.border_bottom = CssPixels::default();
                    cells.margin_bottom = CssPixels::default();
                });
                fragment_facts.breaks.continues_in_next = true;
                std::rc::Rc::make_mut(&mut token).consumed_block_size = continuation
                    .as_ref()
                    .map_or(CssPixels::default(), |continuation| continuation.consumed_block_size)
                    + used.content_block_size();
                broken_token_of_box = Some(token);
            }
        }

        self.break_mode.set(break_mode_outside);

        // Now that our children are formatted we place the ListItemBox with the left space we remembered.
        if let Some((outside_marker, _)) = outside_marker_laid_out_before_contents {
            let list_item_first_baseline = baselines_of_contents_laid_out_in_this_flow
                .expect("a list item in this flow had its contents laid out")
                .first;
            let marker_border_box_block_end = outside_marker.map(|outside_marker| {
                self.place_outside_marker(
                    outside_marker,
                    BlockContainer::laid_out_in(&self.run.pass, node, self.metrics_of(sized_child), block_container),
                    inline_space_used_before_children_formatted,
                    list_item_first_baseline,
                )
            });
            if let Some(summary) = summary_of_children_laid_out_in_this_flow.as_mut()
                && let Some(marker_border_box_block_end) = marker_border_box_block_end
            {
                if summary.includes_list_item_marker {
                    summary.include_placed_child(marker_border_box_block_end);
                }
                // NB: The laid-out marker has a formatting context of its own, so margins do not collapse through it.
                if self.run.pass.parent(marker) == node {
                    summary.has_child_whose_margins_do_not_collapse_through = true;
                }
            }
        }

        let dependency_was_not_reported_by_a_child_run = !has_independent_formatting_context;
        let mut depends_on_percentage_block_size = false;
        if dependency_was_not_reported_by_a_child_run {
            depends_on_percentage_block_size = self.sizing().resolve_percentage_block_size_dependency(node);
            formatting_context::propagate_percentage_block_size_dependency_to_containing_block(
                run.state,
                &self.run.pass,
                node,
                depends_on_percentage_block_size,
            );
        }

        let insets = self.compute_inset(run, node, block_container);

        let lines_laid_out_in_this_flow = summary_of_children_laid_out_in_this_flow
            .as_mut()
            .and_then(|summary| summary.lines.take());
        let child_to_place = child_handed_back_by_its_run
            .unwrap_or_else(|| {
                formatting_context::PlacedChild::laid_out_here(
                    self.metrics_of(sized_child),
                    lines_laid_out_in_this_flow,
                    &self.run,
                )
            })
            .with_in_flow_box_insets(insets)
            .with_fragment_facts(fragment_facts);
        UnplacedBlockLevelBox {
            child_to_place,
            pending_position,
            legend_flow_position,
            fragment_arrival_of_child_with_own_formatting_context,
            summary_of_children_laid_out_in_this_flow,
            baselines_of_contents_laid_out_in_this_flow,
            laid_out_box_handed_back_by_its_run,
            own_top_margin_group_of_contents,
            depends_on_percentage_block_size,
            run_reported_percentage_block_size_dependency,
            // OPTIMIZATION: Only a float asks where the box starts (see `Self::a_float_ends_past`), and the answer
            //               takes a walk over the pending margins. Most flows have no float. A float that comes later
            //               finds no answer here, and then counts as one that ends past the box.
            border_box_block_start_in_root: pending_position.filter(|_| !self.floats.borrow().is_empty()).map(
                |position| {
                    containing_block_position_in_root.y
                        + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                        + position.y
                        - self.metrics_of(sized_child).border_box_top(false)
                },
            ),
            has_unbreakable_lines,
            broken_token_of_box,
            fragment_facts,
            introduced_clearance,
            margins_after_clearance,
        }
    }

    /// Places `unplaced`, the layout of `sized_child`, and moves the flow past it.
    // NB: This is out of line to keep what it holds off the stack of every level of nested boxes.
    #[inline(never)]
    fn place_laid_out_block_level_box(
        &self,
        sized_child: ChildSizedHere<'_>,
        unplaced: UnplacedBlockLevelBox,
        in_flow_reuse: InFlowReuse,
        interrupted_inline_content: Option<InterruptedInlineContent>,
    ) -> LaidOutBlockLevelBox {
        let UnplacedBlockLevelBox {
            child_to_place,
            pending_position,
            legend_flow_position,
            fragment_arrival_of_child_with_own_formatting_context,
            mut summary_of_children_laid_out_in_this_flow,
            baselines_of_contents_laid_out_in_this_flow,
            laid_out_box_handed_back_by_its_run,
            own_top_margin_group_of_contents,
            depends_on_percentage_block_size,
            run_reported_percentage_block_size_dependency,
            border_box_block_start_in_root,
            has_unbreakable_lines,
            broken_token_of_box,
            fragment_facts,
            introduced_clearance,
            margins_after_clearance,
        } = unplaced;
        let node = sized_child.node;
        let has_independent_formatting_context =
            formatting_context::formatting_context_type_created_by_box(self.facts(node)).is_some();
        let margins_collapse_through_without_clearance = !has_independent_formatting_context
            && self.margins_collapse_through(sized_child, false, summary_of_children_laid_out_in_this_flow.as_ref());
        // NB: Clearance separates the margins of a box, whatever its contents left of theirs.
        let collapses_through = !introduced_clearance && margins_collapse_through_without_clearance;
        // NB: A child its own run laid out has the metrics that run handed back, and any other those of its cells here.
        let metrics = match &laid_out_box_handed_back_by_its_run {
            Some(handed_back) => handed_back.cells,
            None => self.metrics_of(sized_child),
        };
        // NB: Clearance goes above the block-start margin of a box, so the margins of a box that would collapse
        //     through it without the clearance still collapse with each other.
        let margins_after_clearance = margins_after_clearance.filter(|_| margins_collapse_through_without_clearance);
        let placed_child = child_to_place
            .with_offset_from_relatively_positioned_inline_ancestors(
                interrupted_inline_content.map_or(FfiCssPixelPoint::default(), |interrupted| {
                    interrupted.offset_from_relatively_positioned_inline_ancestors
                }),
            )
            .with_block_end_margin_collapsed_in_flow(self.block_end_margin_collapsed_after_block_level_box(
                !has_independent_formatting_context,
                collapses_through,
                margins_after_clearance,
                fragment_facts.breaks.continues_in_next,
                metrics.margin_bottom(),
                self.facts(node).has_quirky_block_end_margin(),
            ))
            .with_size_held(self.size_held_by_in_flow_box(
                sized_child,
                &metrics,
                !collapses_through && pending_position.is_some(),
                depends_on_percentage_block_size,
                border_box_block_start_in_root,
            ));
        let mut deferred_legend = None;
        let mut placed = match pending_position {
            Some(position) => formatting_context::place_child(
                &self.run,
                node,
                placed_child,
                position,
                interrupted_inline_content.and_then(|interrupted| interrupted.line),
                fragment_arrival_of_child_with_own_formatting_context,
            ),
            None => {
                deferred_legend = Some(Box::new(DeferredLegend {
                    flow_position: legend_flow_position.expect("only a rendered legend waits for its position"),
                    placed_child,
                    fragment_arrival: fragment_arrival_of_child_with_own_formatting_context,
                }));
                None
            }
        };
        if let Some(summary) = summary_of_children_laid_out_in_this_flow.as_mut()
            && let Some(placed) = placed.as_mut()
        {
            for abspos_child in std::mem::take(&mut placed.abspos_boxes_placed_with_it) {
                if self.run.pass.parent(abspos_child.box_) == node {
                    summary.include_placed_child(abspos_child.border_box_block_end);
                }
            }
        }

        if broken_token_of_box.is_none()
            && interrupted_inline_content.is_none()
            && deferred_legend.is_none()
            && (if has_independent_formatting_context {
                // NB: A box with a formatting context of its own reads its run's input and the floats it avoids, and
                //     its run hands back what it exports.
                !self.facts(node).is_anonymous_button_content_wrapper()
            } else {
                self.in_flow_child_reads_only_its_key_and_floats_in_any_run(node, self.containing_block(node), None)
            })
        {
            // NB: A shift reports no percentage block size dependency, so a box whose own run reported one is laid out
            //     again each time, which reports it again.
            self.note_placement_a_shift_record_may_stand_for(
                node,
                placed.as_ref(),
                depends_on_percentage_block_size || run_reported_percentage_block_size_dependency,
            );
        }
        let margins_left_by_contents =
            (!has_independent_formatting_context).then(|| self.leave_margin_state_of_contents(node));
        let border_box_block_end = pending_position.unwrap_or_default().y
            + metrics.content_block_size()
            + metrics.border_box_bottom(metrics.uses_collapsing_borders_model());
        self.move_flow_past_block_level_box(
            border_box_block_end,
            margins_left_by_contents.as_ref(),
            collapses_through,
            margins_after_clearance,
            fragment_facts.breaks.continues_in_next,
            metrics.margin_bottom(),
            self.facts(node).has_quirky_block_end_margin(),
        );

        let content_offset = pending_position.unwrap_or_default();
        let margin_box_block_end = content_offset.y
            + metrics.content_block_size()
            + metrics.margin_box_bottom(metrics.uses_collapsing_borders_model());
        let margins_left_by_contents =
            margins_left_by_contents.map(|margins| margins.with_own_top_margin_group(own_top_margin_group_of_contents));
        self.conclude_in_flow_reuse(
            in_flow_reuse,
            sized_child,
            baselines_of_contents_laid_out_in_this_flow.unwrap_or_default(),
            placed.map(|placed| (content_offset, placed)),
            depends_on_percentage_block_size,
            margins_left_by_contents,
            broken_token_of_box.is_some(),
            margins_collapse_through_without_clearance,
        );
        let broken_inside = broken_token_of_box.map(|token| BrokenInside {
            token,
            block_end_of_content: summary_of_children_laid_out_in_this_flow
                .as_ref()
                .expect("a box breaks inside the children laid out in this flow")
                .block_end_of_content(),
        });
        LaidOutBlockLevelBox {
            broken_inside,
            has_unbreakable_lines,
            collapses_through,
            laid_out_box: laid_out_box_handed_back_by_its_run.unwrap_or_else(|| {
                Self::laid_out_box_of_box_laid_out_here(
                    sized_child,
                    baselines_of_contents_laid_out_in_this_flow.unwrap_or_default(),
                )
            }),
            fragment_facts,
            content_offset: pending_position,
            margin_box_block_end: Some(margin_box_block_end),
            collapsed_margin_after_clearance: margins_after_clearance.map(CollapsedMargins::collapsed_margin),
            deferred_legend,
        }
    }

    /// Lays out `node`, an in-flow block container and the first box of this flow, for the walk over its siblings to
    /// place. That walk also works out what `node` clears, as no float is placed here to clear.
    fn lay_out_child_ahead_of_its_walk(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> OutcomeOfChildLaidOutAhead {
        let cells_of_child = Cell::new(used_values::cells_before_sizing(
            &self.run.pass,
            node,
            input.containing_block_constraints,
        ));
        let sized_child = ChildSizedHere::laid_out_in(node, &cells_of_child);
        let _percentage_block_size_dependency_tracking = self
            .run
            .state
            .track_percentage_block_size_dependency_while_laying_out(node);
        self.resolve_vertical_box_model_metrics(
            sized_child,
            block_container.cells.content_inline_size,
            input.containing_block_constraints,
        );
        self.margin_state_mut().add_margin_of_box(
            self.metrics_of(sized_child).margin_top(),
            self.facts(node).has_quirky_block_start_margin(),
        );
        self.margin_state_mut().update_open_top_margin_group();
        self.resolve_block_size_known_ahead_of_contents(sized_child, &input);
        let unplaced = self.lay_out_unplaced_block_level_box(
            run,
            sized_child,
            block_container,
            input,
            containing_block_position_in_root,
            BlockLevelBoxLayoutPrelude::default(),
        );
        OutcomeOfChildLaidOutAhead {
            geometry: unplaced.child_to_place.geometry,
            cells: self.metrics_of(sized_child),
            content_offset: unplaced
                .pending_position
                .expect("only a rendered legend waits for its position, and fieldsets lay out no child ahead"),
            baselines: unplaced.baselines_of_contents_laid_out_in_this_flow.unwrap_or_default(),
            margins_left_by_contents: self
                .leave_margin_state_of_contents(node)
                .with_own_top_margin_group(unplaced.own_top_margin_group_of_contents),
            depends_on_percentage_block_size: unplaced.depends_on_percentage_block_size,
            outgoing_outside_marker_line: self.outside_marker_line.get(),
        }
    }

    /// Resolves the block size of a block-level box where it follows without laying out its contents, and returns
    /// whether it follows from the aspect ratio of the box.
    fn resolve_block_size_known_ahead_of_contents(&self, sized_child: ChildSizedHere<'_>, input: &LayoutInput) -> bool {
        let node = sized_child.node;
        let facts = self.facts(node);
        let box_is_html_element_in_quirks_mode = facts.document_in_quirks_mode()
            && facts.is_html_html_element()
            && crate::layout::sizing_context::is_plain_auto(self.style(node).height());
        let block_size_is_definite_from_aspect_ratio = self.metrics_of(sized_child).has_definite_inline_size()
            && facts.has_preferred_aspect_ratio()
            && self.sizing().box_is_sized_as_replaced_element(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                input.available_space,
                input.containing_block_constraints,
            );

        // NOTE: In quirks mode, the html element's block size matches the viewport so it can be treated as definite.
        if self.metrics_of(sized_child).has_definite_block_size()
            || box_is_html_element_in_quirks_mode
            || block_size_is_definite_from_aspect_ratio
        {
            self.resolve_used_block_size_if_treated_as_auto(
                sized_child,
                input.available_space,
                input.containing_block_constraints,
                None,
                None,
            );
        }
        block_size_is_definite_from_aspect_ratio
    }

    /// The box `child` as this flow laid it out in cells its layout owns, with the `baselines` of its contents.
    fn laid_out_box_of_box_laid_out_here(child: ChildSizedHere<'_>, baselines: DerivedBaselines) -> LaidOutBox {
        LaidOutBox {
            cells: child
                .cells_laid_out_here()
                .expect("a box laid out in this flow is laid out in cells its layout owns")
                .get(),
            baselines,
        }
    }

    /// Whether the layout of an in-flow child can be stored and reused by `InFlowBlockKey`, and where its position in
    /// the root is final if floats can read it.
    fn in_flow_child_may_be_reused(
        &self,
        node: Node,
        block_container: Node,
        containing_line_box_fragment: Option<used_values::LineBoxFragmentCoordinate>,
    ) -> bool {
        (self.floats.borrow().is_empty() || !self.margin_state().has_open_top_margin_group())
            && self.in_flow_child_depends_only_on_its_key_and_floats(
                node,
                block_container,
                containing_line_box_fragment,
            )
    }

    /// Whether the layout of an in-flow child reads nothing from outside its subtree but its `InFlowBlockKey` and the
    /// floats placed before it: only a block container laid out in this run's own flow, where no line clamp can read its
    /// position in the root.
    fn in_flow_child_depends_only_on_its_key_and_floats(
        &self,
        node: Node,
        block_container: Node,
        containing_line_box_fragment: Option<used_values::LineBoxFragmentCoordinate>,
    ) -> bool {
        self.run.fragmentainer.is_none()
            && self.run.fragments.is_some()
            && self.in_flow_child_reads_only_its_key_and_floats_in_any_run(
                node,
                block_container,
                containing_line_box_fragment,
            )
    }

    fn in_flow_child_reads_only_its_key_and_floats_in_any_run(
        &self,
        node: Node,
        block_container: Node,
        containing_line_box_fragment: Option<used_values::LineBoxFragmentCoordinate>,
    ) -> bool {
        let facts = self.facts(node);
        let container_facts = self.facts(block_container);
        !self.run.collects_devtools_layout_data()
            && containing_line_box_fragment.is_none()
            && !self.is_line_clamp_container
            && self.max_lines.get().is_none()
            && !self.laying_out_invisible_line_clamp_content.get()
            && formatting_context::formatting_context_type_created_by_box(facts).is_none()
            && facts.is_block_container()
            && !facts.is_anonymous_button_content_wrapper()
            && !facts.has_preferred_aspect_ratio()
            && !container_facts.is_fieldset_box()
            && !container_facts.is_table_wrapper()
    }

    /// The key of the layout of `node` in the flow, whose contents leave out quirky margins where
    /// `contents_ignore_quirky_margins` says so.
    fn in_flow_block_key_of(
        &self,
        node: Node,
        block_container: Node,
        block_container_inline_size: CssPixels,
        input: LayoutInput,
        contents_ignore_quirky_margins: bool,
    ) -> in_flow_block_cache::InFlowBlockKey {
        let stretch_fit_block_margins = sizing_context::stretch_fit_block_margins(
            &self.run.pass,
            node,
            input.containing_block_constraints.inline_basis(),
        );
        in_flow_block_cache::InFlowBlockKey::new(
            &self.run,
            input,
            block_container_inline_size,
            self.style(block_container),
            stretch_fit_block_margins,
            self.outside_marker_line.get(),
            contents_ignore_quirky_margins,
        )
    }

    /// The stored layout of `node` for `key` and the fragment it placed, which the committed subtree still is: only
    /// that subtree is reused.
    fn stored_in_flow_layout_of(
        &self,
        node: Node,
        validity: fc_run_cache::FcRunCacheValidity,
        key: &in_flow_block_cache::InFlowBlockKey,
    ) -> Option<(
        std::sync::Arc<in_flow_block_cache::InFlowBlockEntry>,
        std::sync::Arc<fragment_tree::Fragment>,
    )> {
        let pass = &self.run.pass;
        let store = pass.in_flow_block_cache_store()?;
        pass.arena()
            .with_current_committed_fragment(node, |fragment| fragment.clone())
            .and_then(|fragment| {
                let entry = store.matching(node.slot_index(), validity, key, fragment.identity)?;
                Some((entry, fragment))
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn probe_in_flow_reuse(
        &self,
        node: Node,
        block_container: Node,
        block_container_inline_size: CssPixels,
        input: LayoutInput,
        containing_line_box_fragment: Option<used_values::LineBoxFragmentCoordinate>,
        containing_block_position_in_root: FfiCssPixelPoint,
        continues_from_previous_fragment: bool,
    ) -> InFlowReuse {
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            // NB: A discarded run lays out every column afresh, so that the verification checks the column box layouts
            //     the run reuses.
            if self.run.pass.is_discarded_run()
                || continues_from_previous_fragment
                || !self.in_flow_child_reads_only_its_key_and_floats_in_any_run(
                    node,
                    block_container,
                    containing_line_box_fragment,
                )
            {
                return InFlowReuse::Ineligible;
            }
            let key = self.in_flow_block_key_of(
                node,
                block_container,
                block_container_inline_size,
                input,
                self.margin_state().ignores_quirky_margins(),
            );
            let validity = fc_run_cache::run_root_validity(&self.run.pass, node);
            if fragmentainer.keeps_box_layouts {
                return self.in_flow_reuse_storing_layout(key, validity, containing_block_position_in_root);
            }
            let Some(layout) = fragmentainer
                .box_layouts
                .layout_of(node)
                .filter(|layout| layout.entry.validity == validity && layout.entry.key == key)
            else {
                return InFlowReuse::Ineligible;
            };
            let Some(block_end) = self.column_box_layout_block_end_here(
                node,
                block_container,
                fragmentainer,
                &layout,
                containing_block_position_in_root,
            ) else {
                return InFlowReuse::Ineligible;
            };
            // NB: The stored layout places the box's contents without laying them out, so the column notes how far
            //     they reach here.
            fragmentainer.note_content_block_end(block_end);
            return InFlowReuse::Hit {
                entry: layout.entry.clone(),
                fragment: layout.fragment.clone(),
            };
        }
        if self.run.pass.in_flow_block_cache_store().is_none()
            || !self.in_flow_child_may_be_reused(node, block_container, containing_line_box_fragment)
        {
            return InFlowReuse::Ineligible;
        }
        let pass = &self.run.pass;
        let key = self.in_flow_block_key_of(
            node,
            block_container,
            block_container_inline_size,
            input,
            self.margin_state().ignores_quirky_margins(),
        );
        let validity = fc_run_cache::run_root_validity(pass, node);
        let hit = self
            .stored_in_flow_layout_of(node, validity, &key)
            .filter(|(entry, _)| {
                self.floats_read_by_contents_still_stand(node, entry, containing_block_position_in_root)
            });
        if let Some((entry, fragment)) = hit {
            return InFlowReuse::Hit { entry, fragment };
        }
        self.in_flow_reuse_storing_layout(key, validity, containing_block_position_in_root)
    }

    fn in_flow_reuse_storing_layout(
        &self,
        key: in_flow_block_cache::InFlowBlockKey,
        validity: fc_run_cache::FcRunCacheValidity,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> InFlowReuse {
        InFlowReuse::Store {
            key,
            validity,
            abspos_containing_block_info_contributions_received: self
                .abspos_containing_block_info_contributions_received(),
            host_findings_noted_so_far: self.run.pass.host_findings_noted_so_far(),
            float_reads_before_child: self.float_reads.take(),
            float_count_before_child: self.floating_box_count(),
            margins_before_box: self.margin_state().margins_since_reset,
            in_open_top_margin_group: self.margin_state().has_open_top_margin_group(),
            introduced_clearance: false,
            containing_block_position_in_root,
            lowest_column_content_block_end_before_child: self.lowest_column_content_block_end_in_root.take(),
        }
    }

    /// How far the box of `layout` reaches when placed at the next position in this flow, where that leaves every
    /// block end a column tests in the box within this column, with nothing about the start of the column changing how
    /// the box lays out.
    fn column_box_layout_block_end_here(
        &self,
        node: Node,
        block_container: Node,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        layout: &fragmentation::ColumnBoxLayout,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<CssPixels> {
        let entry = &layout.entry;
        if self.discard_block_start_margin_of_next_child.get()
            || self.margin_state().has_open_top_margin_group()
            || !self.floats_read_by_contents_still_stand(node, entry, containing_block_position_in_root)
        {
            return None;
        }
        let position_past_floats =
            self.position_past_floats_cleared_by_stored_layout(node, entry, containing_block_position_in_root);
        let block_end = self.border_box_block_start_of_stored_layout_in_root(
            node,
            block_container,
            entry,
            position_past_floats,
            containing_block_position_in_root,
        ) + layout.block_size_that_stays_unbroken;
        (!fragmentainer.exceeds(block_end)).then_some(block_end)
    }

    pub(crate) fn keeps_column_box_layouts(&self) -> bool {
        self.run
            .fragmentainer
            .as_deref()
            .is_some_and(|fragmentainer| fragmentainer.keeps_box_layouts)
    }

    pub(crate) fn note_column_content_block_end(&self, block_end_in_root: CssPixels) {
        let lowest = self.lowest_column_content_block_end_in_root.get();
        self.lowest_column_content_block_end_in_root.set(Some(
            lowest.map_or(block_end_in_root, |lowest| lowest.max(block_end_in_root)),
        ));
    }

    fn floats_read_by_contents_still_stand(
        &self,
        node: Node,
        entry: &in_flow_block_cache::InFlowBlockEntry,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> bool {
        let floats_read = &entry.floats_read_by_contents;
        // A box that got clearance where it was laid out gets none where no float is left, and clearance resets the
        // margins its contents collapse with, so its stored layout doesn't stand here either.
        if self.floats.borrow().is_empty() {
            return floats_read.floats_in_reach.is_empty() && !floats_read.introduced_clearance;
        }
        let position_past_floats =
            self.position_past_floats_cleared_by_stored_layout(node, entry, containing_block_position_in_root);
        if floats_read.read_before_top_margins_settled
            && (floats_read.stored_in_open_top_margin_group
                || floats_read.margins_before_box != self.margin_state().margins_since_reset
                || floats_read.introduced_clearance != position_past_floats.is_some())
        {
            return false;
        }
        let Some(read_start_from_border_box) = floats_read.read_start_from_border_box else {
            return true;
        };
        let border_box_block_start = self.border_box_block_start_of_stored_layout_in_root(
            node,
            node,
            entry,
            position_past_floats,
            containing_block_position_in_root,
        );
        let lowest_margin_edge = self
            .lowest_left_margin_edge
            .get()
            .max(self.lowest_right_margin_edge.get());
        if lowest_margin_edge.is_none_or(|edge| edge <= border_box_block_start + read_start_from_border_box) {
            return floats_read.floats_in_reach.is_empty();
        }
        self.floats_in_reach_of_contents(
            self.floating_box_count(),
            read_start_from_border_box,
            border_box_block_start,
            containing_block_position_in_root.x + entry.content_inline_offset,
        ) == floats_read.floats_in_reach
    }

    fn note_floats_read_by_reused_contents(
        &self,
        node: Node,
        entry: &in_flow_block_cache::InFlowBlockEntry,
        content_offset: FfiCssPixelPoint,
        containing_block_position_in_root: FfiCssPixelPoint,
        was_in_open_top_margin_group: bool,
    ) {
        let floats_read = &entry.floats_read_by_contents;
        let Some(read_start_from_border_box) = floats_read.read_start_from_border_box else {
            return;
        };
        self.note_float_read_from(
            containing_block_position_in_root.y
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                + content_offset.y
                - entry.cells.border_box_top(false)
                + read_start_from_border_box,
        );
        if was_in_open_top_margin_group && floats_read.read_before_top_margins_settled {
            self.note_float_read_before_top_margins_settled();
        }
    }

    /// Which of the first `float_count` floats reach the contents of a box, which read floats from
    /// `read_start_from_border_box` down, relative to the box.
    fn floats_in_reach_of_contents(
        &self,
        float_count: usize,
        read_start_from_border_box: CssPixels,
        border_box_block_start: CssPixels,
        content_inline_start: CssPixels,
    ) -> SmallVec<[FloatInReach; 2]> {
        let read_start_in_root = border_box_block_start + read_start_from_border_box;
        let root_content_inline_size = self.root_cells.content_inline_size;
        self.floats.borrow()[..float_count]
            .iter()
            .filter_map(|floating_box| {
                let margin_box_rect = floating_box.margin_box_rect_in_root_coordinate_space.translated(
                    CssPixels::default(),
                    self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_),
                );
                if margin_box_rect.bottom() <= read_start_in_root {
                    return None;
                }
                let edge_of_box_from_root_edge = if floating_box.side == FloatSide::Left {
                    content_inline_start
                } else {
                    root_content_inline_size - content_inline_start
                };
                Some(FloatInReach {
                    side: floating_box.side,
                    margin_box_rect_from_box: margin_box_rect
                        .translated(-content_inline_start, -border_box_block_start),
                    inline_intrusion_from_box: floating_box.inline_intrusion_into_root(root_content_inline_size)
                        - edge_of_box_from_root_edge,
                })
            })
            .collect()
    }

    fn flow_position(&self) -> CssPixels {
        self.block_offset_of_current_block_container
            .get()
            .expect("a block container flow cursor is active")
    }

    fn abspos_containing_block_info_contributions_received(&self) -> u64 {
        self.run.fragments.map_or(0, |fragments| {
            fragments.abspos_containing_block_info_contributions_received()
        })
    }

    fn reuse_in_flow_child(
        &self,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        entry: &in_flow_block_cache::InFlowBlockEntry,
        root: fragment_tree::RunRootFragment,
        containing_block_position_in_root: FfiCssPixelPoint,
        interrupts_lines: bool,
    ) -> ReusedInFlowChild {
        let node = sized_child.node;
        self.run.pass.layout_trace().reused_in_flow_subtree(node);
        self.cells_laid_out_here(sized_child).set(entry.cells);
        let metrics = self.metrics_of(sized_child);
        let margins_after_clearance = self.clear_floating_boxes(
            node,
            None,
            Some(BlockLevelBoxInFlow {
                block_start_margin: metrics.margin_top(),
                containing_block_inline_size: block_container.cells.content_inline_size,
                input: &entry.key.input,
            }),
            containing_block_position_in_root,
        );
        let introduces_clearance = margins_after_clearance.is_some();
        // NB: Clearance goes above the block-start margin of a box, so the margins of a box that would collapse
        //     through it without the clearance still collapse with each other, unless the box interrupts lines.
        let margins_after_clearance =
            margins_after_clearance.filter(|_| entry.margins_collapse_through_without_clearance && !interrupts_lines);
        let mut margins_left_by_contents = entry.margins_left_by_contents.clone();
        let block_start_margin = collapse_block_start_margin_of_reused_child(
            &mut self.margin_state_mut(),
            &metrics,
            self.facts(node).has_quirky_block_start_margin(),
            &mut margins_left_by_contents,
            introduces_clearance,
        );
        self.outside_marker_line.set(entry.outgoing_outside_marker_line);
        formatting_context::propagate_percentage_block_size_dependency_to_containing_block(
            self.run.state,
            &self.run.pass,
            node,
            entry.depends_on_percentage_block_size,
        );
        let insets = self.compute_inset(&self.run, node, block_container);
        let content_offset = FfiCssPixelPoint {
            x: entry.content_inline_offset,
            y: self.flow_position() + block_start_margin + metrics.border_box_top(false),
        };
        // NB: Clearance separates the margins of a box, whatever its contents left of theirs.
        let collapses_through = !introduces_clearance && entry.margins_collapse_through_without_clearance;
        let block_end_margin_collapsed_in_flow = {
            let mut margin_state = self.margin_state().clone();
            match margins_after_clearance {
                Some(margins_after_clearance) => margin_state.collapse_margins_through_box_with_clearance(
                    margins_after_clearance,
                    Some(&margins_left_by_contents),
                    metrics.margin_bottom(),
                ),
                None => margin_state.collapse_margins_after_block_level_box(
                    Some(&margins_left_by_contents),
                    collapses_through,
                    false,
                    metrics.margin_bottom(),
                    self.facts(node).has_quirky_block_end_margin(),
                ),
            }
        };
        // NB: A balancing probe builds no fragments, so it only finds where the box goes.
        let placed = formatting_context::place_child(
            &self.run,
            node,
            formatting_context::PlacedChild::new(fragment_tree::FragmentGeometry {
                cells: self.metrics_of(sized_child),
                line_data: root.fragment.line_data.clone(),
            })
            .with_in_flow_box_insets(insets)
            .with_block_end_margin_collapsed_in_flow(block_end_margin_collapsed_in_flow)
            .with_size_held(self.size_held_by_in_flow_box(
                sized_child,
                &metrics,
                !collapses_through,
                entry.depends_on_percentage_block_size,
                // OPTIMIZATION: As where a box is placed for the first time, only a float asks for this.
                (!self.floats.borrow().is_empty()).then(|| {
                    containing_block_position_in_root.y
                        + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                        + content_offset.y
                        - metrics.border_box_top(false)
                }),
            )),
            content_offset,
            None,
            self.run.fragments.is_some().then_some(root),
        );
        self.append_floating_boxes(
            entry
                .floats_placed_by_contents
                .iter()
                .map(|floating_box| {
                    floating_box.translated(
                        containing_block_position_in_root.x + content_offset.x,
                        containing_block_position_in_root.y + content_offset.y,
                    )
                })
                .collect(),
        );
        self.move_flow_past_block_level_box(
            content_offset.y
                + metrics.content_block_size()
                + metrics.border_box_bottom(metrics.uses_collapsing_borders_model()),
            Some(&margins_left_by_contents),
            collapses_through,
            margins_after_clearance,
            false,
            metrics.margin_bottom(),
            self.facts(node).has_quirky_block_end_margin(),
        );
        // NB: A band holds the place of a float with the block-start margins that were pending above it when the band
        //     was made. The margins the contents of this child left only count from here on, so the bands of the
        //     floats it brought back are made again.
        if !entry.floats_placed_by_contents.is_empty() {
            self.rebuild_float_bands();
        }
        ReusedInFlowChild {
            content_offset,
            margin_box_block_end: content_offset.y
                + metrics.content_block_size()
                + metrics.margin_box_bottom(metrics.uses_collapsing_borders_model()),
            introduced_clearance: introduces_clearance,
            collapses_through,
            collapsed_margin_after_clearance: margins_after_clearance.map(CollapsedMargins::collapsed_margin),
            placed,
        }
    }

    /// Where the contents of a box that landed at `content_offset` read floats from, relative to its border box, and
    /// which of the first `float_count_before_box` floats reach them.
    fn floats_in_reach_of_contents_laid_out_here(
        &self,
        node: Node,
        float_reads_of_contents: FloatReads,
        float_count_before_box: usize,
        cells: &used_values::RootInputCells,
        content_offset: FfiCssPixelPoint,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> (Option<CssPixels>, SmallVec<[FloatInReach; 2]>) {
        let border_box_block_start = containing_block_position_in_root.y
            + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
            + content_offset.y
            - cells.border_box_top(false);
        let Some(block_start_of_reads) = float_reads_of_contents.block_start_in_root else {
            return (None, SmallVec::new());
        };
        let read_start_from_border_box = block_start_of_reads - border_box_block_start;
        (
            Some(read_start_from_border_box),
            self.floats_in_reach_of_contents(
                float_count_before_box,
                read_start_from_border_box,
                border_box_block_start,
                containing_block_position_in_root.x + content_offset.x,
            ),
        )
    }

    /// The floats the contents of a box placed since there were `float_count_before_box`, relative to the content box
    /// at `content_offset`.
    fn floats_placed_by_contents_since(
        &self,
        float_count_before_box: usize,
        content_offset: FfiCssPixelPoint,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Vec<FloatingBox> {
        self.floats.borrow()[float_count_before_box..]
            .iter()
            .map(|floating_box| {
                floating_box.translated(
                    -(containing_block_position_in_root.x + content_offset.x),
                    -(containing_block_position_in_root.y + content_offset.y),
                )
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn conclude_in_flow_reuse(
        &self,
        attempt: InFlowReuse,
        sized_child: ChildSizedHere<'_>,
        baselines: DerivedBaselines,
        placed: Option<(FfiCssPixelPoint, fragment_tree::PlacedFragment)>,
        depends_on_percentage_block_size: bool,
        margins_left_by_contents: Option<BlockMarginState>,
        broke_inside: bool,
        margins_collapse_through_without_clearance: bool,
    ) {
        let node = sized_child.node;
        let InFlowReuse::Store {
            key,
            validity,
            abspos_containing_block_info_contributions_received,
            host_findings_noted_so_far,
            float_reads_before_child,
            float_count_before_child,
            margins_before_box,
            in_open_top_margin_group,
            introduced_clearance,
            containing_block_position_in_root,
            lowest_column_content_block_end_before_child,
        } = attempt
        else {
            return;
        };
        let lowest_block_end_of_contents = self.lowest_column_content_block_end_in_root.get();
        if let Some(block_end) = lowest_column_content_block_end_before_child {
            self.note_column_content_block_end(block_end);
        }
        let float_reads_of_contents = self.float_reads.get();
        // NB: Margins after a closed top margin group stay among the contents of the container whose flow this is.
        self.float_reads.set(float_reads_before_child.including(FloatReads {
            before_top_margins_settled: in_open_top_margin_group && float_reads_of_contents.before_top_margins_settled,
            ..float_reads_of_contents
        }));
        let arena = self.run.pass.arena();
        let Some((content_offset, placed)) = placed else {
            return;
        };
        let used = self.cells_laid_out_here(sized_child);
        let reusable = !placed.exports_payloads
            && self.abspos_containing_block_info_contributions_received()
                == abspos_containing_block_info_contributions_received
            && self.run.pass.host_findings_noted_so_far() == host_findings_noted_so_far;
        if !reusable {
            return;
        }
        let (read_start_from_border_box, floats_in_reach) = self.floats_in_reach_of_contents_laid_out_here(
            node,
            float_reads_of_contents,
            float_count_before_child,
            &used.get(),
            content_offset,
            containing_block_position_in_root,
        );
        let floats_read_by_contents = in_flow_block_cache::FloatsReadByContents {
            margins_before_box,
            stored_in_open_top_margin_group: in_open_top_margin_group,
            introduced_clearance,
            read_before_top_margins_settled: float_reads_of_contents.before_top_margins_settled,
            read_start_from_border_box,
            floats_in_reach,
        };
        let entry = in_flow_block_cache::InFlowBlockEntry {
            key,
            validity,
            cells: self.metrics_of(sized_child),
            baselines,
            content_inline_offset: content_offset.x,
            margins_left_by_contents: margins_left_by_contents
                .expect("the contents of an in-flow child collapse their margins in a margin state of their own"),
            floats_read_by_contents,
            floats_placed_by_contents: self.floats_placed_by_contents_since(
                float_count_before_child,
                content_offset,
                containing_block_position_in_root,
            ),
            outgoing_outside_marker_line: self.outside_marker_line.get(),
            depends_on_percentage_block_size,
            margins_collapse_through_without_clearance,
            fragment_identity: placed.fragment.identity,
        };
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            if broke_inside || in_open_top_margin_group {
                return;
            }
            let border_box_block_size = used.border_box_block_size(false);
            let border_box_block_start_in_root = containing_block_position_in_root.y
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(self.containing_block(node))
                + content_offset.y
                - used.border_box_top(false);
            let block_size_that_stays_unbroken = lowest_block_end_of_contents
                .map_or(border_box_block_size, |block_end| {
                    (block_end - border_box_block_start_in_root).max(border_box_block_size)
                });
            fragmentainer.box_layouts.keep(
                node,
                fragmentation::ColumnBoxLayout {
                    entry: std::sync::Arc::new(entry),
                    fragment: placed.fragment,
                    block_size_that_stays_unbroken,
                },
            );
            return;
        }
        if let Some(store) = self.run.pass.in_flow_block_cache_store() {
            let committed_identity = arena.with_current_committed_fragment(node, |fragment| fragment.identity);
            store.store(node.slot_index(), entry, committed_identity);
        }
    }

    /// Whether a float placed so far reaches below `block_offset` in `block_container`.
    fn float_reaches_below(
        &self,
        block_container: Node,
        block_offset: CssPixels,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> bool {
        if !self.has_floating_boxes() {
            return false;
        }
        self.rebuild_float_bands();
        let block_position_in_root = containing_block_position_in_root.y
            + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container)
            + block_offset;
        self.lowest_left_margin_edge
            .get()
            .max(self.lowest_right_margin_edge.get())
            .is_some_and(|edge| edge > block_position_in_root)
    }

    /// The run `child` will have if no float narrows it, where it is a float or a block-level box with a formatting
    /// context of its own. Laying it out ahead keeps its result for that run. Should a float narrow it, that run misses
    /// and lays it out at the size it finds.
    fn run_shape_of_child_ahead(
        &self,
        child: Node,
        block_container: BlockContainer,
        child_input: &LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<formatting_context::ChildRunShape> {
        let facts = self.facts(child);
        if !facts.is_box()
            || facts.is_absolutely_positioned()
            || facts.is_list_item_marker_box()
            || facts.is_svg_mask_box()
            || facts.is_svg_clip_box()
            || facts.is_anonymous_button_content_wrapper()
            || facts.is_table_wrapper()
        {
            return None;
        }
        let fc_type = formatting_context::formatting_context_type_created_by_box(facts)?;
        if fc_type == formatting_context::FormattingContextType::Table {
            return None;
        }
        let constraints = child_input.containing_block_constraints;
        let cells = Cell::new(used_values::cells_before_sizing(&self.run.pass, child, constraints));
        let sized_child = ChildSizedHere::ahead_of_its_run(child, &cells);
        self.resolve_vertical_box_model_metrics(sized_child, block_container.cells.content_inline_size, constraints);
        let input = if facts.is_floating() {
            self.size_float_for_its_run(
                sized_child,
                block_container,
                child_input,
                containing_block_position_in_root,
            )
        } else {
            self.resolve_block_size_known_ahead_of_contents(sized_child, child_input);
            let available_space = child_input.available_space;
            let opportunity_beside_no_floats = (matches!(available_space.inline_size, AvailableSize::Definite(_))
                && self.box_should_avoid_floats_because_it_establishes_fc(child))
            .then(|| available_space.inline_size.to_px_or_zero());
            self.resolve_inline_size_of_in_flow_box(
                sized_child,
                available_space,
                constraints,
                opportunity_beside_no_floats,
            );
            LayoutInput {
                available_space,
                containing_block_constraints: constraints,
                sizing: RootSizingDirectives::default(),
                participation: ParticipationInParentFormattingContext::BlockLevel,
            }
        };
        let plan = formatting_context::child_run_plan(
            &self.run,
            child,
            Some(fc_type),
            input,
            false,
            block_container.percentage_block_insets_have_definite_basis,
        );
        Some(formatting_context::ChildRunShape {
            node: child,
            key: fc_run_cache::LayoutRequest::new(&self.run.pass, plan.fc_type, plan.input, cells.get()),
            root_containing_block: plan.root_containing_block,
        })
    }

    fn job_of_child_ahead(
        &self,
        child: Node,
        block_container: BlockContainer,
        child_input: &LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<ChildJobAhead> {
        match self.plan_of_child_ahead(child, block_container, child_input, containing_block_position_in_root) {
            ChildAheadPlan::Job(job) => Some(job),
            ChildAheadPlan::ReusesStoredLayout | ChildAheadPlan::NotEligible => None,
        }
    }

    fn plan_of_child_ahead(
        &self,
        child: Node,
        block_container: BlockContainer,
        child_input: &LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> ChildAheadPlan {
        let mut adjusted_input = child_input.clone();
        self.adjust_table_cell_child_input(child, &block_container, &mut adjusted_input);
        let child_input = &adjusted_input;
        let pass = &self.run.pass;
        let facts = self.facts(child);
        if facts.is_box()
            && !facts.is_floating_or_absolutely_positioned()
            && !facts.is_list_item_marker_box()
            && self.in_flow_child_depends_only_on_its_key_and_floats(child, block_container.node, None)
        {
            // A child laid out ahead of the walk is laid out in a flow of its own, from the block start of the run's
            // root, where it may leave out quirky margins that its place in the walk keeps.
            let key = self.in_flow_block_key_of(
                child,
                block_container.node,
                block_container.cells.content_inline_size,
                child_input.clone(),
                NodeFacts::new(pass, self.run.box_).ignores_quirky_margins_at_its_edges(),
            );
            let validity = fc_run_cache::run_root_validity(pass, child);
            if self.stored_in_flow_layout_of(child, validity, &key).is_some() {
                return ChildAheadPlan::ReusesStoredLayout;
            }
            return ChildAheadPlan::Job(ChildJobAhead::InFlow(Box::new(InFlowChildJob {
                child,
                run_root: self.run.box_,
                root_cells: self.root_cells,
                block_container,
                input: child_input.clone(),
                containing_block_inline_position_in_root: containing_block_position_in_root.x,
                key,
                validity,
            })));
        }
        let Some(shape) =
            self.run_shape_of_child_ahead(child, block_container, child_input, containing_block_position_in_root)
        else {
            return ChildAheadPlan::NotEligible;
        };
        if formatting_context::shape_would_reuse_stored_run(pass, &shape) {
            ChildAheadPlan::ReusesStoredLayout
        } else {
            ChildAheadPlan::Job(ChildJobAhead::Run(shape))
        }
    }

    /// Lays out `first_child` and the siblings after it that a block container can lay out on other threads, which the
    /// walk over them then takes.
    fn lay_out_children_ahead_from(
        &self,
        first_child: Node,
        block_container: BlockContainer,
        child_input: &LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) {
        let pass = self.run.pass;
        if pass.lays_out_with_position_option()
            || self.run.fragments.is_none()
            || self.run.collects_devtools_layout_data()
            || self.is_line_clamp_container
            || self.max_lines.get().is_some()
            || self.facts(block_container.node).is_fieldset_box()
        {
            return;
        }
        // NB: Sizing a child ahead reads floats only to be repeated when the child is laid out in this flow.
        let float_reads = self.float_reads.get();
        // OPTIMIZATION: Where one sibling that is not marked for layout would reuse its stored layout, the block
        //               container hands its children the same inputs as last time, so every unmarked sibling would
        //               reuse its own. Then only the marked siblings are looked at as jobs. A layout that follows a
        //               small change does not size and probe every clean sibling twice.
        let arena = pass.arena();
        // NB: The sibling that answers for the others is the first one that can be laid out ahead at all.
        let mut marked: smallvec::SmallVec<[Node; 8]> = smallvec::SmallVec::new();
        let mut unmarked_reuse_stored_layouts = None;
        for child in pass.siblings_from(first_child, Node::INVALID) {
            if arena.node_needs_layout_update(child) {
                marked.push(child);
            } else if unmarked_reuse_stored_layouts.is_none() && !arena.data(child).first_child.get().is_invalid() {
                unmarked_reuse_stored_layouts = match self.plan_of_child_ahead(
                    child,
                    block_container,
                    child_input,
                    containing_block_position_in_root,
                ) {
                    ChildAheadPlan::ReusesStoredLayout => Some(true),
                    ChildAheadPlan::Job(_) => Some(false),
                    ChildAheadPlan::NotEligible => None,
                };
            }
        }
        let unmarked_reuse_stored_layouts = unmarked_reuse_stored_layouts == Some(true);
        let siblings: smallvec::SmallVec<[Node; 8]> = if unmarked_reuse_stored_layouts {
            marked
        } else {
            pass.siblings_from(first_child, Node::INVALID).collect()
        };
        let jobs = parallel_layout::fork_candidates(&pass, siblings, |child| child)
            .into_iter()
            .filter_map(|child| {
                self.job_of_child_ahead(child, block_container, child_input, containing_block_position_in_root)
            })
            .collect();
        self.float_reads.set(float_reads);
        let Ok(tasks) =
            parallel_layout::lay_out_in_parallel(&pass, jobs, ChildJobAhead::child, |pass, job| job.lay_out(pass))
        else {
            return;
        };
        self.in_flow_children_laid_out_ahead.borrow_mut().extend(
            tasks
                .into_iter()
                .filter_map(|task| task.result)
                .map(|laid_out_ahead| (laid_out_ahead.node.slot_index(), laid_out_ahead)),
        );
    }

    /// Whether what `laid_out_ahead` read of floats, none being placed, is what it would read among the floats placed
    /// so far: no float reaches below the position its contents first read floats from, wherever the child lands. Without
    /// a negative margin, top margins that settle after a read keep that position at or above where it falls here, as
    /// the margins before the child can only reduce how far later margins move the child away from it.
    fn child_laid_out_ahead_stands(
        &self,
        node: Node,
        laid_out_ahead: &InFlowChildLaidOutAhead,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> bool {
        let entry = &laid_out_ahead.entry;
        if self.outside_marker_line.get() != entry.key.incoming_outside_marker_line {
            return false;
        }
        // A child laid out ahead leaves out the quirky margins that collapse into the block start of its run's root,
        // which holds only where this flow leaves them out at the child's position too.
        let contents_ignore_quirky_margins = entry.key.contents_ignore_quirky_margins;
        if contents_ignore_quirky_margins != self.margin_state().ignores_quirky_margins() {
            return false;
        }
        if !self.has_floating_boxes() {
            return true;
        }
        if self.margin_state().has_open_top_margin_group() {
            return false;
        }
        // And clearance ends the margins that collapse into that block start, so the contents keep their quirky
        // margins where the child gets clearance.
        let floats_read = &entry.floats_read_by_contents;
        let Some(read_start_from_border_box) = floats_read.read_start_from_border_box else {
            return !contents_ignore_quirky_margins
                || self
                    .position_past_floats_cleared_by_stored_layout(node, entry, containing_block_position_in_root)
                    .is_none();
        };
        let group_of_contents_is_negative = entry
            .margins_left_by_contents
            .top_margin_group
            .is_some_and(|group| group.margins.most_negative != CssPixels::default());
        if floats_read.read_before_top_margins_settled
            && (group_of_contents_is_negative
                || entry.cells.margin_top() < CssPixels::default()
                || self.margin_state().margins_since_reset.most_negative != CssPixels::default())
        {
            return false;
        }
        let position_past_floats =
            self.position_past_floats_cleared_by_stored_layout(node, entry, containing_block_position_in_root);
        if contents_ignore_quirky_margins && position_past_floats.is_some() {
            return false;
        }
        let read_start_in_root = self.border_box_block_start_of_stored_layout_in_root(
            node,
            node,
            entry,
            position_past_floats,
            containing_block_position_in_root,
        ) + read_start_from_border_box;
        self.lowest_left_margin_edge
            .get()
            .max(self.lowest_right_margin_edge.get())
            .is_none_or(|edge| edge <= read_start_in_root)
    }

    /// Notes that the flow placed `node` by a path whose result a shift record may stand for, where the placement
    /// `placed` handed nothing past the box and its layout depends on no percentage block size.
    fn note_placement_a_shift_record_may_stand_for(
        &self,
        node: Node,
        placed: Option<&fragment_tree::PlacedFragment>,
        depends_on_percentage_block_size: bool,
    ) {
        if placed.is_some_and(|placed| !placed.exports_payloads) && !depends_on_percentage_block_size {
            self.shiftable_placement.set(Some(node));
        }
    }

    /// Where clearance puts `node` among the floats placed so far, placed with its stored layout `entry` at the next
    /// position in this flow, if it gets any.
    fn position_past_floats_cleared_by_stored_layout(
        &self,
        node: Node,
        entry: &in_flow_block_cache::InFlowBlockEntry,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<CssPixels> {
        self.rebuild_float_bands();
        self.flow_position_past_floats_cleared_by(
            node,
            self.flow_position(),
            Some(BlockLevelBoxInFlow {
                block_start_margin: entry.cells.margin_top(),
                containing_block_inline_size: entry.key.containing_block_inline_size,
                input: &entry.key.input,
            }),
            containing_block_position_in_root,
        )
        .map(|(position, _)| position)
    }

    /// Where the border box of `node` starts in the root, placed with its stored layout `entry` at the next position in
    /// this flow, or at `position_past_floats` where clearance puts it, below the pending block-start margins of the
    /// ancestors of `adjusted_for`. Its block-start margin collapses as placing it would collapse it.
    fn border_box_block_start_of_stored_layout_in_root(
        &self,
        node: Node,
        adjusted_for: Node,
        entry: &in_flow_block_cache::InFlowBlockEntry,
        position_past_floats: Option<CssPixels>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> CssPixels {
        let mut margin_state = self.margin_state().clone();
        let mut margins_left_by_contents = entry.margins_left_by_contents.clone();
        let block_start_margin = collapse_block_start_margin_of_reused_child(
            &mut margin_state,
            &entry.cells,
            self.facts(node).has_quirky_block_start_margin(),
            &mut margins_left_by_contents,
            position_past_floats.is_some(),
        );
        containing_block_position_in_root.y
            + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(adjusted_for)
            + position_past_floats.unwrap_or(self.flow_position())
            + block_start_margin
    }

    /// Places a child laid out ahead of this walk, if that layout holds among the floats placed so far.
    fn place_child_if_its_layout_ahead_stands(
        &self,
        sized_child: ChildSizedHere<'_>,
        block_container: BlockContainer,
        containing_block_position_in_root: FfiCssPixelPoint,
        fragment_facts: run_state::FragmentFactsDecidedByParent,
    ) -> Option<LaidOutBlockLevelBox> {
        let node = sized_child.node;
        let laid_out_ahead = {
            let mut laid_out_ahead = self.in_flow_children_laid_out_ahead.borrow_mut();
            if laid_out_ahead.is_empty() {
                return None;
            }
            laid_out_ahead.remove(&node.slot_index())?
        };
        if !self.child_laid_out_ahead_stands(node, &laid_out_ahead, containing_block_position_in_root) {
            return None;
        }
        let InFlowChildLaidOutAhead {
            mut entry,
            root,
            host_findings,
            ..
        } = laid_out_ahead;
        let margins_before_box = self.margin_state().margins_since_reset;
        let in_open_top_margin_group = self.margin_state().has_open_top_margin_group();
        let abspos_containing_block_info_contributions_received =
            self.abspos_containing_block_info_contributions_received();
        let host_findings_noted_so_far = self.run.pass.host_findings_noted_so_far();
        self.run.pass.receive_host_findings(host_findings);
        let reused = self.reuse_in_flow_child(
            sized_child,
            block_container,
            &entry,
            root,
            containing_block_position_in_root,
            false,
        );
        self.note_floats_read_by_reused_contents(
            node,
            &entry,
            reused.content_offset,
            containing_block_position_in_root,
            in_open_top_margin_group,
        );
        self.note_placement_a_shift_record_may_stand_for(
            node,
            reused.placed.as_ref(),
            entry.depends_on_percentage_block_size,
        );
        let baselines = entry.baselines;
        // NB: Reuse hands the box nothing past its fragment, and has the host hear nothing.
        if self.abspos_containing_block_info_contributions_received()
            == abspos_containing_block_info_contributions_received
            && self.run.pass.host_findings_noted_so_far() == host_findings_noted_so_far
            && let Some(placed) = reused.placed.as_ref().filter(|placed| !placed.exports_payloads)
            && let Some(store) = self.run.pass.in_flow_block_cache_store()
        {
            entry.fragment_identity = placed.fragment.identity;
            entry.floats_read_by_contents.margins_before_box = margins_before_box;
            entry.floats_read_by_contents.stored_in_open_top_margin_group = in_open_top_margin_group;
            entry.floats_read_by_contents.introduced_clearance = reused.introduced_clearance;
            let committed_identity = self
                .run
                .pass
                .arena()
                .with_current_committed_fragment(node, |fragment| fragment.identity);
            store.store(node.slot_index(), entry, committed_identity);
        }
        Some(LaidOutBlockLevelBox {
            content_offset: Some(reused.content_offset),
            margin_box_block_end: Some(reused.margin_box_block_end),
            collapses_through: reused.collapses_through,
            collapsed_margin_after_clearance: reused.collapsed_margin_after_clearance,
            ..LaidOutBlockLevelBox::of_box(
                Self::laid_out_box_of_box_laid_out_here(sized_child, baselines),
                fragment_facts,
            )
        })
    }

    /// Whether the flow checks each shift of a clean child against laying the child out and placing it again, which it
    /// does in place of the shift: debug builds always do, and tests can ask for it.
    fn verifies_shifts(&self) -> bool {
        cfg!(debug_assertions) || self.run.pass.arena().verifies_shifted_layouts()
    }

    /// The shift records `block_container` keeps of its in-flow children, taken out of the store for its walk over
    /// them laid out with `child_input`, where its clean children can move by their records at all.
    fn take_shift_records_for_walk(
        &self,
        block_container: &BlockContainer,
        child_input: &LayoutInput,
    ) -> Option<ShiftRecordsOfWalk> {
        let pass = &self.run.pass;
        let store = pass.in_flow_block_cache_store()?;
        let container = block_container.node;
        // OPTIMIZATION: Most containers are laid out once and never again, so a container keeps no records until it is
        //               laid out a second time: the first layout of a document keeps none.
        if !pass.has_committed_fragment_link(container) {
            return None;
        }
        let container_facts = self.facts(container);
        if self.run.fragmentainer.is_some()
            || self.run.fragments.is_none()
            || self.run.collects_devtools_layout_data()
            || pass.lays_out_with_position_option()
            || self.is_line_clamp_container
            || self.max_lines.get().is_some()
            || self.laying_out_invisible_line_clamp_content.get()
            || container_facts.is_fieldset_box()
            || container_facts.is_table_wrapper()
        {
            return None;
        }
        // NB: A child of a table cell, or of an anonymous box in one, may take the cell's specified height as its
        //     percentage basis (see `adjust_table_cell_child_input`), which the inputs do not hold.
        let mut cell = container;
        while !cell.is_invalid() && self.facts(cell).is_anonymous() && !self.facts(cell).is_table_cell() {
            cell = self.containing_block(cell);
        }
        if !cell.is_invalid() && self.facts(cell).is_table_cell() {
            return None;
        }
        let style = self.style(container);
        Some(ShiftRecordsOfWalk {
            records: store.take_shift_records(in_flow_block_cache::ContainerInputs {
                container,
                child_input: child_input.clone(),
                lays_out_content_against_its_own_block_size: root_lays_out_content_against_its_own_block_size(
                    &self.sizing(),
                    container,
                ),
                containing_block_inline_size: block_container.cells.content_inline_size,
                percentage_block_insets_have_definite_basis: block_container
                    .percentage_block_insets_have_definite_basis,
                containing_block_is_right_to_left: style.direction() == direction::RTL,
                containing_text_align: style.text_align(),
                containing_justify_items: (style.justify_items(), style.justify_items_overflow()),
                frame: pass.frame,
                run_root: self.run.box_,
                treat_block_axis_percentage_insets_as_auto_beyond_root: self
                    .run
                    .treat_block_axis_percentage_insets_as_auto_beyond_root,
                initial_containing_block_size: (
                    pass.initial_containing_block_inline_size,
                    pass.initial_containing_block_block_size,
                ),
                document_in_quirks_mode: pass.document_in_quirks_mode,
                document_in_limited_quirks_mode: pass.document_in_limited_quirks_mode,
            }),
            next: 0,
            unread: 0,
            last_shape: None,
        })
    }

    /// Where moving `child`, a box of the flow of `block_container`, by its shift record `record` puts it, if the
    /// record still stands: nothing in the child's subtree changed, its container hands it the inputs it handed it when
    /// the record was made, no float is in the flow, the same margins and outside marker line enter it, and the box
    /// still shows the subtree it committed. Laying the child out then gives the same fragment, moved along the block
    /// axis by as much as the flow position before it moved.
    fn shift_of_clean_child(
        &self,
        child: Node,
        block_container: Node,
        records: &in_flow_block_cache::ContainerShiftRecords,
        record: usize,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<ShiftOfCleanChild> {
        if !self.floats.borrow().is_empty() {
            return None;
        }
        {
            let laid_out_ahead = self.in_flow_children_laid_out_ahead.borrow();
            if !laid_out_ahead.is_empty() && laid_out_ahead.contains_key(&child.slot_index()) {
                return None;
            }
        }
        let pass = &self.run.pass;
        if pass.arena().node_needs_layout_update(child) {
            return None;
        }
        let margin_state = self.margin_state();
        if margin_state.has_open_top_margin_group() {
            return None;
        }
        let record = &records.records[record];
        let shape = &records.shapes[usize::from(record.shape)];
        if record.validity() != fc_run_cache::run_root_validity(pass, child)
            || shape.outside_marker_line_entering != self.outside_marker_line.get()
            || shape.margins_entering != *margin_state
        {
            return None;
        }
        // NB: Placing a box lays out the clip path a url() names and notes an anchor, by what its style says now, which
        //     a change of them need not mark the box for.
        let facts = self.facts(child);
        if facts.is_anchor_candidate()
            || facts
                .computed_values_view_if_styled()
                .is_some_and(|style| crate::painting::style_queries::clip_path_is_url(style.mask()))
        {
            return None;
        }
        if pass
            .arena()
            .with_current_committed_fragment(child, |fragment| std::sync::Arc::ptr_eq(fragment, &record.fragment))
            != Some(true)
        {
            return None;
        }
        // NB: The record holds no value beyond the limit, so the sums below saturate no more than placing the box does.
        let block_offset_adjustment = shape
            .float_read_start_from_link
            .map(|_| self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container));
        if !within_shift_record_coordinate_limit(
            [self.flow_position()].into_iter().chain(
                block_offset_adjustment
                    .map(|adjustment| [containing_block_position_in_root.y, adjustment])
                    .into_iter()
                    .flatten(),
            ),
        ) {
            return None;
        }
        let link_block_offset = self.flow_position() + shape.link_block_offset_from_flow;
        let border_box_block_end = link_block_offset + record.border_box_block_end_from_link;
        let float_reads = FloatReads {
            block_start_in_root: shape.float_read_start_from_link.zip(block_offset_adjustment).map(
                |(start, adjustment)| containing_block_position_in_root.y + adjustment + link_block_offset + start,
            ),
            before_top_margins_settled: shape.float_read_before_top_margins_settled,
        };
        Some(ShiftOfCleanChild {
            link: fragment_tree::PendingLink::new(
                record.fragment.clone(),
                FfiCssPixelPoint {
                    x: shape.link_inline_offset,
                    y: link_block_offset,
                },
                records.inputs.frame,
                shape.placement.clone(),
            ),
            flow_after: border_box_block_end + shape.flow_after_from_border_box_block_end,
            margins_leaving: shape.margins_leaving.clone(),
            outside_marker_line_leaving: shape.outside_marker_line_leaving,
            float_reads,
            fold: in_flow_block_cache::ShiftedFold {
                border_box_block_end,
                margin_bottom: shape.margin_bottom,
                collapses_through: shape.collapses_through,
                gives_container_baselines: shape.gives_container_baselines,
                baselines_in_containing_block: DerivedBaselines {
                    first: shape
                        .first_baseline_from_link
                        .map(|baseline| link_block_offset + baseline),
                    last: shape
                        .has_last_baseline
                        .then(|| link_block_offset + record.last_baseline_from_link),
                    inline_alignment: shape
                        .inline_alignment_baseline_from_link
                        .map(|baseline| link_block_offset + baseline),
                },
            },
        })
    }

    /// Moves `child`, a clean box of the flow of `block_container`, as `shift` says, and folds it into `summary`.
    fn shift_clean_child(
        &self,
        child: Node,
        block_container: Node,
        shift: ShiftOfCleanChild,
        summary: &mut ChildrenSummary,
    ) {
        self.run.pass.layout_trace().shifted_block_level_box(child);
        self.run
            .fragments
            .expect("only a run that builds fragments moves its children by shift records")
            .attach_shifted_link(&self.run.pass, shift.link);
        self.block_offset_of_current_block_container.set(Some(shift.flow_after));
        *self.margin_state_mut() = shift.margins_leaving;
        self.outside_marker_line.set(shift.outside_marker_line_leaving);
        self.float_reads
            .set(self.float_reads.get().including(shift.float_reads));
        if block_container == self.run.box_ {
            self.root_flow_children
                .borrow_mut()
                .push(Self::root_flow_child_of_shift(child, &shift.fold));
        }
        Self::fold_in_shifted_child(summary, &shift.fold);
    }

    fn root_flow_child_of_shift(child: Node, fold: &in_flow_block_cache::ShiftedFold) -> RootFlowChild {
        RootFlowChild {
            node: child,
            border_box_block_end: fold.border_box_block_end,
            margin_bottom: fold.margin_bottom,
            collapses_through: fold.collapses_through,
            is_invisible_for_line_clamp: false,
            collapsed_margin_after_clearance: None,
        }
    }

    /// Folds a child moved by its shift record into `summary`, as `fold_in_child` folds an in-flow child that is placed,
    /// shown and has no clearance.
    fn fold_in_shifted_child(summary: &mut ChildrenSummary, fold: &in_flow_block_cache::ShiftedFold) {
        if fold.gives_container_baselines {
            summary
                .baselines
                .fold_in_later_child(fold.baselines_in_containing_block);
        }
        summary.include_placed_child(fold.border_box_block_end);
        if !fold.collapses_through {
            summary.has_child_whose_margins_do_not_collapse_through = true;
            summary.last_in_flow_child = Some(LastInFlowChild {
                border_box_block_end: fold.border_box_block_end,
                margin_bottom: fold.margin_bottom,
                collapsed_margin_after_clearance: None,
            });
        }
    }

    /// The state of the flow before the next child, where the flow may keep a shift record of the child once it laid it
    /// out. The reads of floats the child makes are kept apart from those before it from here on.
    fn flow_before_shiftable_child(&self) -> Option<FlowBeforeShiftableChild> {
        if !self.floats.borrow().is_empty() || self.margin_state().has_open_top_margin_group() {
            return None;
        }
        self.shiftable_placement.set(None);
        Some(FlowBeforeShiftableChild {
            margins: self.margin_state().clone(),
            outside_marker_line: self.outside_marker_line.get(),
            flow_position: self.flow_position(),
            float_reads_before_child: self.float_reads.take(),
            abspos_containing_block_info_contributions_received: self
                .abspos_containing_block_info_contributions_received(),
            host_findings_noted_so_far: self.run.pass.host_findings_noted_so_far(),
        })
    }

    /// Keeps a shift record of `child`, which the flow of `block_container` just laid out from the state `before`, in
    /// place of its record at `record` in `walk` if it had one, where nothing but the flow position and the margins
    /// before it decided where it went, and its placement handed nothing past it. Otherwise lets go of its record.
    /// Returns whether it kept a new record.
    #[expect(clippy::too_many_arguments)]
    fn keep_shift_record(
        &self,
        child: Node,
        block_container: Node,
        walk: &mut ShiftRecordsOfWalk,
        record: Option<usize>,
        before: FlowBeforeShiftableChild,
        outcome: Option<&BlockLevelBoxOutcome>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> bool {
        let float_reads_of_child = self.float_reads.get();
        self.float_reads
            .set(before.float_reads_before_child.including(float_reads_of_child));
        let new_record = self.shift_record_of_child(
            child,
            block_container,
            walk,
            &before,
            float_reads_of_child,
            outcome,
            containing_block_position_in_root,
        );
        match new_record {
            Some(new_record) => {
                walk.settle(record, Some(new_record));
                true
            }
            None => {
                self.let_go_of_shift_record_unless_it_stands(child, block_container, walk, record);
                false
            }
        }
    }

    /// Lets go of the shift record at `record` in `walk` of `child`, which the flow of `block_container` just laid out
    /// without keeping a new record, unless the child still shows the fragment the record places. Such a record stays
    /// true, and moves the child again once the flow before it is as it was when the record was made.
    fn let_go_of_shift_record_unless_it_stands(
        &self,
        child: Node,
        block_container: Node,
        walk: &mut ShiftRecordsOfWalk,
        record: Option<usize>,
    ) {
        let Some(index) = record else {
            return;
        };
        let fragment = &walk.records.records[index].fragment;
        if !self
            .run
            .fragments
            .is_some_and(|fragments| fragments.last_link_attached_for_places(child, block_container, fragment))
        {
            walk.settle(record, None);
        }
    }

    /// The shift record of `child`, which the flow of `block_container` just laid out from the state `before`, with
    /// its shape among those of `walk`, where the child may move by one.
    #[expect(clippy::too_many_arguments)]
    fn shift_record_of_child(
        &self,
        child: Node,
        block_container: Node,
        walk: &mut ShiftRecordsOfWalk,
        before: &FlowBeforeShiftableChild,
        float_reads_of_child: FloatReads,
        outcome: Option<&BlockLevelBoxOutcome>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<in_flow_block_cache::ShiftRecord> {
        let outcome = outcome?;
        if self.shiftable_placement.take() != Some(child)
            || !self.floats.borrow().is_empty()
            || !outcome.is_placed
            || outcome.is_invisible_for_line_clamp
            || outcome.collapsed_margin_after_clearance.is_some()
            || outcome.broken_inside.is_some()
            || outcome.deferred_legend.is_some()
            || self.abspos_containing_block_info_contributions_received()
                != before.abspos_containing_block_info_contributions_received
            || self.run.pass.host_findings_noted_so_far() != before.host_findings_noted_so_far
        {
            return None;
        }
        let facts = self.facts(child);
        if facts.is_floating_or_absolutely_positioned() || facts.is_list_item_marker_box() {
            return None;
        }
        // NB: Clearance reads the floats from where the box goes, and percentage block insets and anchor insets are
        //     resolved against what its position decides.
        let style = self.style(child);
        if style.clear() != clear::NONE
            || [
                style.inset_top(),
                style.inset_right(),
                style.inset_bottom(),
                style.inset_left(),
            ]
            .into_iter()
            .any(|inset| inset.contains_anchor_function())
            || (style.position() == positioning::RELATIVE
                && (style.inset_top().contains_percentage() || style.inset_bottom().contains_percentage()))
        {
            return None;
        }
        let pass = &self.run.pass;
        let link = self
            .run
            .fragments
            .and_then(|fragments| fragments.last_link_attached_for(child, block_container))?;
        // NB: The builder works out the size of the containing block of a moved link as it attaches it.
        if link.knows_containing_block_size() {
            return None;
        }
        debug_assert!(link.frame() == walk.records.inputs.frame);
        let link_offset = link.offset_in_frame();
        let from_link = |position: CssPixels| position - link_offset.y;
        let border_box_block_end = outcome.border_box_block_end();
        let baselines = outcome.baselines_in_containing_block;
        let placement = link.placement();
        let (margins, insets) = (placement.margins(), placement.insets());
        let block_offset_adjustment = float_reads_of_child
            .block_start_in_root
            .map(|_| self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container));
        let float_read_start_in_container = float_reads_of_child
            .block_start_in_root
            .zip(block_offset_adjustment)
            .map(|(start, adjustment)| start - containing_block_position_in_root.y - adjustment);
        if !within_shift_record_coordinate_limit(
            [
                before.flow_position,
                self.flow_position(),
                link_offset.y,
                border_box_block_end,
                outcome.margin_bottom(),
                margins.top,
                margins.right,
                margins.bottom,
                margins.left,
                insets.top,
                insets.right,
                insets.bottom,
                insets.left,
            ]
            .into_iter()
            .chain(
                [baselines.first, baselines.last, baselines.inline_alignment]
                    .into_iter()
                    .flatten(),
            )
            .chain(float_read_start_in_container)
            .chain(
                block_offset_adjustment
                    .map(|adjustment| [containing_block_position_in_root.y, adjustment])
                    .into_iter()
                    .flatten(),
            )
            .chain(before.margins.margin_values())
            .chain(self.margin_state().margin_values()),
        ) {
            return None;
        }
        let shape = walk.index_of_shape(in_flow_block_cache::ShiftShape {
            margins_entering: before.margins.clone(),
            outside_marker_line_entering: before.outside_marker_line,
            margins_leaving: self.margin_state().clone(),
            outside_marker_line_leaving: self.outside_marker_line.get(),
            placement: link.placement().clone(),
            link_inline_offset: link_offset.x,
            link_block_offset_from_flow: link_offset.y - before.flow_position,
            flow_after_from_border_box_block_end: self.flow_position() - border_box_block_end,
            margin_bottom: outcome.margin_bottom(),
            collapses_through: outcome.collapses_through,
            gives_container_baselines: formatting_context::child_gives_container_baselines(
                pass,
                block_container,
                child,
            ),
            first_baseline_from_link: baselines.first.map(from_link),
            inline_alignment_baseline_from_link: baselines.inline_alignment.map(from_link),
            has_last_baseline: baselines.last.is_some(),
            float_read_start_from_link: float_read_start_in_container.map(from_link),
            float_read_before_top_margins_settled: float_reads_of_child.before_top_margins_settled,
        })?;
        let validity = fc_run_cache::run_root_validity(pass, child);
        Some(in_flow_block_cache::ShiftRecord {
            fragment: link.fragment().clone(),
            slot: child.slot_index(),
            fragment_cache_epoch: validity.fragment_cache_epoch,
            border_box_block_end_from_link: from_link(border_box_block_end),
            last_baseline_from_link: baselines.last.map(from_link).unwrap_or_default(),
            slot_generation: validity.slot_generation,
            shape,
        })
    }

    /// Checks that laying out and placing `child`, a box of the flow of `block_container`, did what `shift` predicted:
    /// that it attached the same link, left the flow in the same state and folded the same into `summary`, which held
    /// `folded_before` before the child, with the flow's reads of floats at `float_reads_before`, and that it kept a
    /// shift record again where `kept_record` says so, as it reads and reports nothing a shift leaves out.
    #[expect(clippy::too_many_arguments)]
    fn check_shift_of_clean_child(
        &self,
        child: Node,
        block_container: Node,
        shift: ShiftOfCleanChild,
        folded_before: FoldedChildFacts,
        float_reads_before: FloatReads,
        summary: &ChildrenSummary,
        kept_record: bool,
    ) {
        // NB: Laying the child out may report what a shift does not, such as a percentage block size dependency, or
        //     hand something past it. Then it keeps no record, and the shift would have lost that.
        assert!(
            kept_record,
            "the shift of {child:?} leaves out what placing it reads or reports"
        );
        let attached = self
            .run
            .fragments
            .and_then(|fragments| fragments.last_link_attached_for(child, block_container));
        assert!(
            attached.is_some_and(|attached| attached.places_same_as(&shift.link)),
            "the shift of {child:?} attaches another link than placing it does"
        );
        assert_eq!(
            self.flow_position(),
            shift.flow_after,
            "the shift of {child:?} moves the flow elsewhere than placing it does"
        );
        assert_eq!(
            *self.margin_state(),
            shift.margins_leaving,
            "the shift of {child:?} leaves other margins than placing it does"
        );
        assert_eq!(
            self.outside_marker_line.get(),
            shift.outside_marker_line_leaving,
            "the shift of {child:?} leaves another outside marker line than placing it does"
        );
        let float_reads = self.float_reads.get();
        let expected_float_reads = float_reads_before.including(shift.float_reads);
        assert!(
            float_reads.block_start_in_root == expected_float_reads.block_start_in_root
                && float_reads.before_top_margins_settled == expected_float_reads.before_top_margins_settled,
            "the shift of {child:?} reads floats elsewhere than placing it does"
        );
        let mut expected = ChildrenSummary {
            baselines: folded_before.baselines,
            block_end_of_placed_children: folded_before.block_end_of_placed_children,
            has_child_whose_margins_do_not_collapse_through: folded_before
                .has_child_whose_margins_do_not_collapse_through,
            last_in_flow_child: folded_before.last_in_flow_child.map(
                |(border_box_block_end, margin_bottom, collapsed_margin_after_clearance)| LastInFlowChild {
                    border_box_block_end,
                    margin_bottom,
                    collapsed_margin_after_clearance,
                },
            ),
            ..ChildrenSummary::default()
        };
        Self::fold_in_shifted_child(&mut expected, &shift.fold);
        assert_eq!(
            FoldedChildFacts::of(summary),
            FoldedChildFacts::of(&expected),
            "the shift of {child:?} folds another child into its container than placing it does"
        );
        if block_container == self.run.box_ {
            let expected = Self::root_flow_child_of_shift(child, &shift.fold);
            let root_flow_children = self.root_flow_children.borrow();
            let laid_out = root_flow_children
                .last()
                .expect("a placed child of the root is a root flow child");
            assert!(
                laid_out.node == expected.node
                    && laid_out.border_box_block_end == expected.border_box_block_end
                    && laid_out.margin_bottom == expected.margin_bottom
                    && laid_out.collapses_through == expected.collapses_through
                    && !laid_out.is_invisible_for_line_clamp
                    && laid_out.collapsed_margin_after_clearance.is_none(),
                "the shift of {child:?} hands the root another flow child than placing it does"
            );
        }
    }

    fn layout_block_level_children(
        &self,
        run: &FormattingContextRun<'pass>,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        available_space_for_children: AvailableSpace,
    ) -> ChildrenSummary {
        assert!(!self.facts(block_container.node).children_are_inline());
        debug_assert!(
            !self.facts(block_container.node).is_table_wrapper(),
            "table wrappers are laid out by layout_table_wrapper_children"
        );
        let child_input = self.child_layout_input(block_container, input, available_space_for_children);
        let mut shift_records = self.take_shift_records_for_walk(&block_container, &child_input);
        let saved = self
            .block_offset_of_current_block_container
            .replace(Some(CssPixels::default()));
        let fragmentainer = self
            .run
            .fragmentainer
            .filter(|_| self.break_mode.get() != BreakMode::NoBreaks);
        let mut fragmentation_state = fragmentainer.as_ref().map(|fragmentainer| {
            let incoming = if block_container.node == self.run.box_ {
                fragmentainer.incoming.clone()
            } else {
                self.incoming_container_token.take()
            };
            FragmentationState::new(
                incoming.as_deref(),
                containing_block_position_in_root.y,
                self.fragmentainer_has_content.get(),
                self.discard_block_start_margin_of_next_child.get(),
            )
        });
        let first_child = fragmentation_state
            .as_ref()
            .and_then(|state| state.resume.as_ref()?.resume_child())
            .unwrap_or_else(|| self.run.pass.first_child(block_container.node));
        if block_container.node == self.run.box_ {
            self.root_flow_children.borrow_mut().clear();
        }
        let mut lays_out_children_ahead = fragmentainer.is_none();
        let mut summary = ChildrenSummary::default();
        let mut deferred_floats = Vec::new();
        if let Some(state) = fragmentation_state.as_mut() {
            for child in std::mem::take(&mut state.deferred_floats) {
                let outcome = self.layout_block_level_box(
                    run,
                    child,
                    block_container,
                    child_input.clone(),
                    containing_block_position_in_root,
                    None,
                );
                self.fold_in_child(&mut summary, block_container.node, child, outcome.as_ref());
                if outcome.is_some_and(|outcome| !outcome.is_placed) {
                    deferred_floats.push(child);
                }
            }
        }
        for child in self
            .run
            .pass
            .siblings_from(first_child, Node::INVALID)
            .filter(|&child| self.facts(child).is_box())
        {
            if let (Some(fragmentainer), Some(state)) = (fragmentainer.as_ref(), fragmentation_state.as_mut()) {
                match self.fragmentation_step_before_child(fragmentainer, state, block_container.node, child) {
                    FragmentationStep::Stop => break,
                    FragmentationStep::LayOut => {}
                }
            }
            let mut shift_to_check = None;
            let mut flow_before_shiftable_child = None;
            let mut record_of_child = None;
            if let Some(walk) = shift_records.as_mut() {
                let arena = self.run.pass.arena();
                record_of_child = walk.find(child, |node| {
                    arena.slot_is_live(node) && self.run.pass.parent(node) == block_container.node
                });
                if let Some(record) = record_of_child
                    && let Some(shift) = self.shift_of_clean_child(
                        child,
                        block_container.node,
                        &walk.records,
                        record,
                        containing_block_position_in_root,
                    )
                {
                    if !self.verifies_shifts() {
                        self.shift_clean_child(child, block_container.node, shift, &mut summary);
                        continue;
                    }
                    shift_to_check = Some((shift, FoldedChildFacts::of(&summary), self.float_reads.get()));
                }
                // OPTIMIZATION: A child laid out for the first time gets no record, as most new boxes are laid out once
                //               or replaced before a sibling of theirs changes.
                if self.run.pass.has_committed_fragment_link(child) {
                    flow_before_shiftable_child = self.flow_before_shiftable_child();
                }
            }
            // NB: Children reached while a float hangs below the flow or a marker waits for its line would be laid out
            //     again, so they go one by one until neither holds.
            if lays_out_children_ahead
                && self.outside_marker_line.get().is_none()
                && !self.float_reaches_below(
                    block_container.node,
                    self.flow_position(),
                    containing_block_position_in_root,
                )
            {
                lays_out_children_ahead = false;
                self.lay_out_children_ahead_from(
                    child,
                    block_container,
                    &child_input,
                    containing_block_position_in_root,
                );
            }
            let invisible = self.line_clamp_reached() && !self.facts(child).is_absolutely_positioned();
            if invisible {
                self.laying_out_invisible_line_clamp_content.set(true);
            }
            // NB: A shift that is checked by laying the child out traces as the shift would, so that a trace reads the
            //     same where shifts are checked.
            let trace_lines_before_checked_shift = shift_to_check
                .as_ref()
                .and_then(|_| self.run.pass.layout_trace().line_count());
            let outcome = self.layout_block_level_box(
                run,
                child,
                block_container,
                child_input.clone(),
                containing_block_position_in_root,
                None,
            );
            if let Some(line_count) = trace_lines_before_checked_shift {
                self.run.pass.layout_trace().forget_lines_since(line_count);
                self.run.pass.layout_trace().shifted_block_level_box(child);
            }
            if invisible {
                self.laying_out_invisible_line_clamp_content.set(false);
            }
            self.fold_in_child(&mut summary, block_container.node, child, outcome.as_ref());
            let kept_record = match (shift_records.as_mut(), flow_before_shiftable_child) {
                (Some(walk), Some(before)) => self.keep_shift_record(
                    child,
                    block_container.node,
                    walk,
                    record_of_child,
                    before,
                    outcome.as_ref(),
                    containing_block_position_in_root,
                ),
                (Some(walk), None) => {
                    self.let_go_of_shift_record_unless_it_stands(child, block_container.node, walk, record_of_child);
                    false
                }
                (None, _) => false,
            };
            if let Some((shift, folded_before, float_reads_before)) = shift_to_check {
                self.check_shift_of_clean_child(
                    child,
                    block_container.node,
                    shift,
                    folded_before,
                    float_reads_before,
                    &summary,
                    kept_record,
                );
            }
            if fragmentainer.is_some()
                && self.facts(child).is_floating()
                && outcome.as_ref().is_some_and(|outcome| !outcome.is_placed)
            {
                deferred_floats.push(child);
            }
            if let (Some(fragmentainer), Some(state)) = (fragmentainer.as_ref(), fragmentation_state.as_mut())
                && self.fragmentation_step_after_child(
                    fragmentainer,
                    state,
                    block_container.node,
                    child,
                    outcome.as_ref(),
                ) == FragmentationStep::Stop
            {
                break;
            }
        }
        if let (Some(fragmentainer), Some(state)) = (fragmentainer.as_ref(), fragmentation_state.as_mut())
            && !deferred_floats.is_empty()
        {
            let at_root = block_container.node == self.run.box_;
            let mut token = if at_root {
                fragmentainer.outcome_mut().outgoing.take()
            } else {
                state.container_stop_token.take()
            }
            .unwrap_or_else(|| {
                std::rc::Rc::new(fragmentation::BlockBreakToken {
                    node: block_container.node,
                    consumed_block_size: CssPixels::default(),
                    resume: fragmentation::BlockResume::AfterChildren,
                    deferred_floats: Vec::new(),
                })
            });
            std::rc::Rc::make_mut(&mut token).deferred_floats = deferred_floats;
            if at_root {
                fragmentainer.outcome_mut().outgoing = Some(token);
            } else {
                state.container_stop_token = Some(token);
            }
        }
        if let Some(walk) = shift_records
            && let Some(store) = self.run.pass.in_flow_block_cache_store()
        {
            store.put_back_shift_records(walk.finish());
        }
        self.block_offset_of_current_block_container.set(saved);
        summary.fragmentainer_stop_token = fragmentation_state.and_then(|state| state.container_stop_token);
        summary
    }

    fn fragmentation_step_before_child(
        &self,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        state: &mut FragmentationState,
        block_container: Node,
        child: Node,
    ) -> FragmentationStep {
        match &state.resume {
            Some(fragmentation::BlockResume::BeforeChild {
                child: resume_child, ..
            }) => {
                debug_assert_eq!(*resume_child, child);
                state.resume = None;
            }
            Some(fragmentation::BlockResume::AfterChildren | fragmentation::BlockResume::AtLine(_)) => {
                return FragmentationStep::Stop;
            }
            Some(fragmentation::BlockResume::InsideChild(token)) => {
                debug_assert_eq!(token.node, child);
                self.pending_continuation_token.replace(Some(token.clone()));
                state.resume = None;
                return FragmentationStep::LayOut;
            }
            None => {}
        }
        if !self.is_first_or_last_in_flow_candidate(child) {
            return FragmentationStep::LayOut;
        }
        if block_container == self.run.box_ && self.is_column_spanner(child) {
            return FragmentationStep::Stop;
        }
        if fragmentainer.early_break_before == Some(child) {
            if self.break_between_is_avoided(state, child) {
                if let Some(node) = state.last_child_allowing_break_before
                    && fragmentainer.request_early_break_before(node)
                {
                    return FragmentationStep::Stop;
                }
                fragmentainer.outcome_mut().violates_break_avoidance = true;
            }
            self.break_before_child(fragmentainer, state, block_container, child, false);
            return FragmentationStep::Stop;
        }
        let forced = fragmentainer.honors_forced_breaks
            && (state.previous_in_flow_child_forces_break_after
                || (fragmentation::is_forced_column_break(self.propagated_break_before(child))
                    && self.fragmentainer_has_content.get()));
        if forced {
            self.break_before_child(fragmentainer, state, block_container, child, true);
            return FragmentationStep::Stop;
        }
        if state.truncate_next_block_start_margin {
            self.margin_state_mut().reset();
            self.discard_block_start_margin_of_next_child.set(true);
        }
        state.fragmentainer_had_content_before_child = self.fragmentainer_has_content.get();
        self.break_before_child_is_avoided
            .set(self.break_between_is_avoided(state, child).then_some(child));
        FragmentationStep::LayOut
    }

    fn fragmentation_step_after_child(
        &self,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        state: &mut FragmentationState,
        block_container: Node,
        child: Node,
        outcome: Option<&BlockLevelBoxOutcome>,
    ) -> FragmentationStep {
        if !self.is_first_or_last_in_flow_candidate(child) {
            return FragmentationStep::LayOut;
        }
        self.discard_block_start_margin_of_next_child.set(false);
        state.truncate_next_block_start_margin &= outcome.is_some_and(|outcome| outcome.collapses_through);
        let Some(outcome) = outcome else {
            return FragmentationStep::LayOut;
        };
        let nested_lines_block_end = fragmentainer.take_pending_nested_lines_block_end();
        if let Some(broken) = &outcome.broken_inside {
            if self.allows_unforced_breaks() {
                let content_block_end = state.container_content_box_block_start_in_root
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container)
                    + outcome.content_offset.y
                    + broken.block_end_of_content;
                if fragmentainer.exceeds(content_block_end) {
                    fragmentainer.note_space_shortage(content_block_end);
                    if state.fragmentainer_had_content_before_child
                        && fragmentation::avoids_column_break_inside(self.style(child).break_inside())
                        && fragmentainer.request_early_break_before(child)
                    {
                        return FragmentationStep::Stop;
                    }
                    fragmentainer.outcome_mut().overflows = true;
                }
                fragmentainer.note_content_block_end(content_block_end);
                if let Some(nested_lines_block_end) = nested_lines_block_end {
                    fragmentainer.note_content_block_end(nested_lines_block_end);
                }
            } else if let Some(nested_lines_block_end) = nested_lines_block_end {
                fragmentainer.note_pending_nested_lines_block_end(nested_lines_block_end);
            }
            self.fragmentainer_has_content.set(true);
            state.container_stop_token = self.stop_fragmentainer(
                fragmentainer,
                block_container,
                fragmentation::BlockResume::InsideChild(broken.token.clone()),
            );
            return FragmentationStep::Stop;
        }
        let break_before_is_avoided = self.break_between_is_avoided(state, child);
        let border_box_block_size = outcome.border_box_block_size();
        if self.allows_unforced_breaks() {
            let content_block_end = state.container_content_box_block_start_in_root
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container)
                + outcome.content_offset.y
                + outcome.content_block_size();
            let is_breakable = outcome.can_break_inside
                && !fragmentation::avoids_column_break_inside(self.style(child).break_inside());
            if !is_breakable {
                fragmentainer.note_unbreakable_block_size(border_box_block_size);
            }
            let block_end = content_block_end + outcome.border_box_bottom();
            if fragmentainer.exceeds(block_end) {
                fragmentainer.note_space_shortage(block_end);
                if state.fragmentainer_had_content_before_child
                    && (!is_breakable || fragmentainer.exceeds(content_block_end))
                {
                    let earlier_break = state
                        .last_child_allowing_break_before
                        .filter(|_| break_before_is_avoided);
                    if fragmentainer.request_early_break_before(earlier_break.unwrap_or(child)) {
                        return FragmentationStep::Stop;
                    }
                }
                fragmentainer.outcome_mut().overflows = true;
            }
            // NB: A box that its margins collapse through holds no content, and where it ends is only provisional: A
            //     later sibling's margin can still move it.
            if !outcome.collapses_through {
                fragmentainer.note_content_block_end(block_end);
            }
            if let Some(nested_lines_block_end) = nested_lines_block_end {
                fragmentainer.note_content_block_end(nested_lines_block_end);
            }
        } else if let Some(nested_lines_block_end) = nested_lines_block_end {
            // NB: Inside a box that avoids breaks, the step after that box decides if its lines stay.
            fragmentainer.note_pending_nested_lines_block_end(nested_lines_block_end);
        }
        let break_after = self.propagated_break_after(child);
        if fragmentation::is_forced_column_break(break_after) {
            state.previous_in_flow_child_forces_break_after = true;
        }
        if border_box_block_size > CssPixels::default() {
            self.fragmentainer_has_content.set(true);
            if state.fragmentainer_had_content_before_child && !break_before_is_avoided {
                state.last_child_allowing_break_before = Some(child);
            }
            state.previous_in_flow_child_avoids_break_after =
                Some(fragmentation::avoids_column_break_between(break_after));
        }
        FragmentationStep::LayOut
    }

    fn break_between_is_avoided(&self, state: &FragmentationState, child: Node) -> bool {
        state
            .previous_in_flow_child_avoids_break_after
            .is_some_and(|avoids_break_after| {
                avoids_break_after || fragmentation::avoids_column_break_between(self.propagated_break_before(child))
            })
    }

    // https://drafts.csswg.org/css-break-3/#break-propagation
    fn propagated_break_before(&self, node: Node) -> u8 {
        self.propagated_break_value(
            node,
            true,
            |style| style.break_before(),
            |node| {
                self.children(node)
                    .find(|&child| self.is_first_or_last_in_flow_candidate(child))
            },
        )
    }

    fn propagated_break_after(&self, node: Node) -> u8 {
        self.propagated_break_value(
            node,
            false,
            |style| style.break_after(),
            |node| {
                self.run
                    .pass
                    .children_rev(node)
                    .filter(|&child| self.facts(child).is_box())
                    .find(|&child| self.is_first_or_last_in_flow_candidate(child))
            },
        )
    }

    fn propagated_break_value(
        &self,
        node: Node,
        is_break_before: bool,
        value_of: impl Fn(StyleValues<'pass>) -> u8,
        child_of: impl Fn(Node) -> Option<Node>,
    ) -> u8 {
        let memoized = |node: Node| {
            self.propagated_break_values
                .borrow()
                .get(&(node, is_break_before))
                .copied()
        };
        let mut chain = SmallVec::<[(Node, u8); 8]>::new();
        let mut current = node;
        let mut propagated_from_below = loop {
            if let Some(value) = memoized(current) {
                break Some(value);
            }
            let value = value_of(self.style(current));
            chain.push((current, value));
            if fragmentation::is_forced_column_break(value) {
                break None;
            }
            let facts = self.facts(current);
            if !facts.is_block_container()
                || facts.children_are_inline()
                || formatting_context::formatting_context_type_created_by_box(facts).is_some()
            {
                break None;
            }
            let Some(child) = child_of(current) else {
                break None;
            };
            current = child;
        };
        for (node, own_value) in chain.into_iter().rev() {
            let value = match propagated_from_below {
                Some(below)
                    if !fragmentation::is_forced_column_break(own_value)
                        && (fragmentation::is_forced_column_break(below) || own_value == break_between::AUTO) =>
                {
                    below
                }
                _ => own_value,
            };
            self.propagated_break_values
                .borrow_mut()
                .insert((node, is_break_before), value);
            propagated_from_below = Some(value);
        }
        propagated_from_below.expect("the chain holds at least the node itself")
    }

    fn is_first_or_last_in_flow_candidate(&self, child: Node) -> bool {
        let facts = self.facts(child);
        if !facts.is_flow_layout_participant() || facts.is_floating() {
            return false;
        }
        !(self.run.pass.can_skip_is_anonymous_text_run(child)
            && self.style(child).white_space_collapse() == white_space_collapse::COLLAPSE)
    }

    fn allows_unforced_breaks(&self) -> bool {
        self.break_mode.get() == BreakMode::AllBreaks
    }

    fn size_continuation(
        &self,
        sized_child: ChildSizedHere<'_>,
        consumed_block_size: CssPixels,
        inner_size_excess: CssPixels,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        children: Option<&ChildrenSummary>,
    ) {
        let node = sized_child.node;
        let used = self.cells_laid_out_here(sized_child);
        if used.has_definite_block_size() {
            used.set_content_block_size((used.content_block_size() - consumed_block_size).max(CssPixels::default()));
            return;
        }
        let content_block_size = self.automatic_block_size_for_block_level_element_disregarding_marker(
            sized_child,
            used.available_inner_space_or_constraints_from(available_space),
            constraints,
            None,
            false,
            children,
        );
        let sized_for_whole_box = used.content_block_size();
        let consumed = consumed_block_size + inner_size_excess;
        let unconsumed_part_of_whole_box = (sized_for_whole_box - consumed).max(CssPixels::default());
        let block_size = sized_for_whole_box.min(content_block_size.max(unconsumed_part_of_whole_box));
        let clamped = self.sizing().clamp_block_size_to_min_max(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            block_size + consumed,
            available_space,
            constraints,
        );
        let used_block_size = (clamped - consumed).max(CssPixels::default());
        used.set_content_block_size(used_block_size);
        // The same AD-HOC as in resolve_block_size_after_contents(), for the box's fragment.
        if used_block_size != content_block_size {
            self.margin_state_mut().box_last_in_flow_child_margin_bottom_collapsed = false;
        }
    }

    pub(crate) fn line_root_fragmentation(&self, line_root: Node) -> Option<fragmentation::LineRootFragmentation> {
        if !self.allows_unforced_breaks() {
            return None;
        }
        let fragmentainer = self.run.fragmentainer.as_ref()?;
        let incoming = if line_root == self.run.box_ {
            fragmentainer.incoming.clone()
        } else {
            self.incoming_container_token
                .borrow_mut()
                .take_if(|token| token.node == line_root)
        };
        let resume = match incoming.as_deref().map(|token| &token.resume) {
            Some(fragmentation::BlockResume::AtLine(position)) => Some(*position),
            Some(fragmentation::BlockResume::AfterChildren) => Some(fragmentation::LinePosition::AFTER_LAST_LINE),
            _ => None,
        };
        Some(fragmentation::LineRootFragmentation {
            block_size: fragmentainer.block_size,
            resume,
            deferred_floats: incoming
                .as_ref()
                .map_or_else(Vec::new, |token| token.deferred_floats.clone()),
            fragmentainer_had_content: self.fragmentainer_has_content.get(),
            break_before_is_avoided: self.break_before_child_is_avoided.get() == Some(line_root),
        })
    }

    pub(crate) fn note_line_for_fragmentation(
        &self,
        line_block_size: CssPixels,
        line_block_end_in_root: CssPixels,
        is_kept: bool,
    ) {
        let Some(fragmentainer) = self.run.fragmentainer.as_ref() else {
            return;
        };
        fragmentainer.note_unbreakable_block_size(line_block_size);
        if fragmentainer.exceeds(line_block_end_in_root) {
            fragmentainer.note_space_shortage(line_block_end_in_root);
        }
        if is_kept {
            fragmentainer.note_content_block_end(line_block_end_in_root);
            self.fragmentainer_has_content.set(true);
        }
    }

    pub(crate) fn note_violated_break_avoidance(&self) {
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            fragmentainer.outcome_mut().violates_break_avoidance = true;
        }
    }

    /// Notes how far the lines of `line_root` reach where the run lays them out without breaks, as inside a box that
    /// avoids breaks or has size containment.
    pub(crate) fn note_unfragmented_line_root(&self, line_root: Node, lines_block_end_in_root: CssPixels) {
        if line_root == self.run.box_ {
            return;
        }
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            fragmentainer.note_pending_nested_lines_block_end(lines_block_end_in_root);
        }
    }

    pub(crate) fn note_unbreakable_line_root(&self, line_root: Node, lines_block_end_in_root: CssPixels) {
        let Some(fragmentainer) = self.run.fragmentainer.as_ref() else {
            return;
        };
        // NB: A line root inside a box of the run breaks, or doesn't, with that box: Its lines reach as far as they do
        //     only if that box stays in the fragmentainer, which the step after the box decides.
        if line_root != self.run.box_ {
            fragmentainer.note_pending_nested_lines_block_end(lines_block_end_in_root);
            return;
        }
        fragmentainer.note_unbreakable_block_size(lines_block_end_in_root);
        if fragmentainer.exceeds(lines_block_end_in_root) {
            fragmentainer.note_space_shortage(lines_block_end_in_root);
            fragmentainer.outcome_mut().overflows = true;
        }
        fragmentainer.note_content_block_end(lines_block_end_in_root);
    }

    pub(crate) fn note_overflowing_content(&self) {
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            fragmentainer.outcome_mut().overflows = true;
        }
    }

    pub(crate) fn request_early_break_before(&self, node: Node) {
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            fragmentainer.request_early_break_before(node);
        }
    }

    /// Stops the fragmentainer before the line of `line_root` that starts at `line_start`. The break token of a line
    /// root other than the root is returned, for the layout of the line root to break it with.
    #[must_use]
    pub(crate) fn break_line_root_before_line(
        &self,
        line_root: Node,
        line_start: fragmentation::LinePosition,
        deferred_floats: Vec<Node>,
    ) -> Option<std::rc::Rc<fragmentation::BlockBreakToken>> {
        let fragmentainer = self.run.fragmentainer.as_ref()?;
        let token = std::rc::Rc::new(fragmentation::BlockBreakToken {
            node: line_root,
            consumed_block_size: CssPixels::default(),
            resume: fragmentation::BlockResume::AtLine(line_start),
            deferred_floats,
        });
        if line_root == self.run.box_ {
            fragmentainer.outcome_mut().outgoing = Some(token);
            None
        } else {
            Some(token)
        }
    }

    fn box_can_break_inside(&self, node: Node, has_unbreakable_lines: bool) -> bool {
        let facts = self.facts(node);
        facts.is_block_container()
            && formatting_context::formatting_context_type_created_by_box(facts).is_none()
            && (!facts.children_are_inline() || !has_unbreakable_lines)
            && !facts.is_fieldset_box()
            && !facts.is_table_wrapper()
            && !facts.node_has_size_containment()
            && !facts
                .computed_values_view_if_styled()
                .is_some_and(fragmentation::effects_need_unbroken_box)
    }

    fn unbreakable_content_floor(&self, node: Node, children: Option<&ChildrenSummary>) -> CssPixels {
        let marker_floor =
            floor_list_item_automatic_block_size_by_marker_line_height(self.run.pass, node, CssPixels::default());
        if self.facts(node).is_editing_host() && !children.is_some_and(ChildrenSummary::has_in_flow_content_edge) {
            return marker_floor.max(self.style(node).line_height());
        }
        marker_floor
    }

    fn break_before_child(
        &self,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        state: &mut FragmentationState,
        block_container: Node,
        child: Node,
        after_forced_break: bool,
    ) {
        if block_container != self.run.box_
            && state.previous_in_flow_child_avoids_break_after.is_none()
            && !after_forced_break
            && state.fragmentainer_had_content_before_container
            && fragmentainer.request_early_break_before(block_container)
        {
            return;
        }
        state.container_stop_token = self.stop_fragmentainer(
            fragmentainer,
            block_container,
            fragmentation::BlockResume::BeforeChild {
                child,
                after_forced_break,
            },
        );
    }

    /// Stops the fragmentainer inside `block_container`. The break token of a container other than the root is
    /// returned, for the layout of the container to break the container with.
    #[must_use]
    fn stop_fragmentainer(
        &self,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        block_container: Node,
        resume: fragmentation::BlockResume,
    ) -> Option<std::rc::Rc<fragmentation::BlockBreakToken>> {
        let token = std::rc::Rc::new(fragmentation::BlockBreakToken {
            node: block_container,
            consumed_block_size: CssPixels::default(),
            deferred_floats: Vec::new(),
            resume,
        });
        if block_container == self.run.box_ {
            fragmentainer.outcome_mut().outgoing = Some(token);
            return None;
        }
        Some(token)
    }

    fn is_multicol_container(&self) -> bool {
        self.facts(self.run.box_).lays_out_in_columns()
    }

    fn lays_out_multicol_container(&self) -> bool {
        self.run.fragmentainer.is_none() && self.is_multicol_container()
    }

    fn layout_multicol_container_rows(&self, run: &FormattingContextRun<'pass>, input: LayoutInput) {
        let root = self.run.box_;
        let style = self.style(root);
        let content_inline_size = self.root_cells.content_inline_size;
        let geometry = fragmentation::resolve_column_geometry(style, content_inline_size);
        let definite_block_size = self
            .root_cells
            .has_definite_block_size
            .then_some(self.root_cells.content_block_size);
        let column_input = LayoutInput {
            available_space: AvailableSpace {
                inline_size: AvailableSize::definite(geometry.inline_size),
                block_size: definite_block_size.map_or(AvailableSize::Indefinite, AvailableSize::definite),
            },
            containing_block_constraints: input.containing_block_constraints,
            sizing: RootSizingDirectives::default(),
            participation: ParticipationInParentFormattingContext::Root,
        };
        let spanner_input = self.child_layout_input(self.root_block_container(), input.clone(), input.available_space);
        let is_right_to_left = style.direction() == direction::RTL;
        let column_origin = |index: usize, row_block_offset: CssPixels| FfiCssPixelPoint {
            x: geometry.column_inline_offset(index, content_inline_size, is_right_to_left),
            y: row_block_offset,
        };

        let mut baselines = formatting_context::DerivedBaselines::default();
        let mut note_baselines =
            |first: Option<CssPixels>, last: Option<CssPixels>, inline_alignment: Option<CssPixels>| {
                if let Some(first) = first {
                    baselines.first = Some(baselines.first.map_or(first, |baseline| baseline.min(first)));
                }
                if let Some(last) = last {
                    baselines.last = Some(baselines.last.map_or(last, |baseline| baseline.max(last)));
                }
                if let Some(inline_alignment) = inline_alignment {
                    baselines.inline_alignment = Some(
                        baselines
                            .inline_alignment
                            .map_or(inline_alignment, |baseline| baseline.max(inline_alignment)),
                    );
                }
            };
        let mut root_line_count = 0;
        let mut root_line_data_of_columns = Vec::new();
        let mut rows = Vec::new();
        let mut row_block_offset = CssPixels::default();
        let mut incoming = None;
        let mut follows_spanner = false;
        let block_size_limit = self.column_block_size_limit(input, definite_block_size);
        loop {
            let next_spanner = self.next_column_spanner(incoming.as_deref());
            let remaining_definite_block_size =
                definite_block_size.map(|block_size| (block_size - row_block_offset).max(CssPixels::default()));
            let remaining_block_size_limit =
                block_size_limit.map(|block_size| (block_size - row_block_offset).max(CssPixels::default()));
            let column_block_size = if next_spanner.is_some() {
                self.balanced_column_block_size(
                    column_input.clone(),
                    geometry,
                    incoming.clone(),
                    remaining_block_size_limit,
                )
            } else {
                self.column_block_size(
                    column_input.clone(),
                    geometry,
                    remaining_block_size_limit,
                    incoming.clone(),
                )
            };
            let mut content_block_size = CssPixels::default();
            let mut column_index = 0;
            loop {
                let origin = column_origin(column_index, row_block_offset);
                let is_last_allowed_column = column_index + 1 >= fragmentation::MAXIMUM_COLUMN_COUNT;
                let ColumnLayout {
                    outcome,
                    consumed_block_size,
                    baselines: column_baselines,
                    root_line_data,
                    contents,
                } = self.layout_column(
                    ColumnLayoutUse::ContainerContent,
                    column_input.clone(),
                    if is_last_allowed_column {
                        ColumnExtent::AllRemainingContent
                    } else {
                        ColumnExtent::BlockSize(column_block_size)
                    },
                    incoming.take(),
                    column_index,
                );
                if let (Some(fragments), Some(contents)) = (self.run.fragments, contents) {
                    fragments.adopt_fragmentainer_contents(contents, origin, root_line_count);
                }
                let filled_column = outcome
                    .outgoing
                    .as_deref()
                    .is_some_and(|token| !token.follows_forced_break());
                content_block_size = content_block_size.max(if filled_column {
                    column_block_size
                } else {
                    consumed_block_size
                });
                if let Some(line_data) = root_line_data {
                    root_line_count += line_data.lines.len();
                    root_line_data_of_columns.push((line_data, origin));
                }
                note_baselines(
                    column_baselines.first.map(|baseline| baseline + row_block_offset),
                    column_baselines.last.map(|baseline| baseline + row_block_offset),
                    column_baselines
                        .inline_alignment
                        .or(column_baselines.last)
                        .map(|baseline| baseline + row_block_offset),
                );
                let Some(outgoing) = outcome.outgoing else {
                    break;
                };
                incoming = Some(outgoing);
                column_index += 1;
            }
            let row_block_size = if style.column_fill() == column_fill::AUTO && next_spanner.is_none() {
                content_block_size
            } else {
                column_block_size
            };
            rows.push(fragmentation::ColumnRow {
                block_offset: row_block_offset,
                block_size: if next_spanner.is_none() {
                    remaining_definite_block_size.unwrap_or(row_block_size)
                } else {
                    row_block_size
                },
                column_count: column_index + 1,
            });
            row_block_offset += row_block_size;

            let Some(spanner) = next_spanner else {
                break;
            };
            if !follows_spanner || row_block_size != CssPixels::default() {
                self.margin_state_mut().reset();
                self.block_offset_of_current_block_container.set(Some(row_block_offset));
            }
            follows_spanner = true;
            let spanner_outcome = self.layout_block_level_box(
                run,
                spanner,
                self.root_block_container(),
                spanner_input.clone(),
                FfiCssPixelPoint::default(),
                None,
            );
            let spanner_baselines = spanner_outcome
                .as_ref()
                .map_or_else(DerivedBaselines::default, |outcome| {
                    outcome.baselines_in_containing_block
                });
            note_baselines(
                spanner_baselines.first,
                spanner_baselines.last,
                spanner_baselines.inline_alignment,
            );
            if let Some(margin_box_block_end) = spanner_outcome.and_then(|outcome| outcome.margin_box_block_end) {
                row_block_offset = row_block_offset.max(margin_box_block_end);
            }
            let Some(next) = self.sibling_boxes_from(self.next_sibling(spanner)).next() else {
                break;
            };
            incoming = Some(std::rc::Rc::new(fragmentation::BlockBreakToken {
                node: root,
                consumed_block_size: CssPixels::default(),
                deferred_floats: Vec::new(),
                resume: fragmentation::BlockResume::BeforeChild {
                    child: next,
                    after_forced_break: true,
                },
            }));
        }
        self.margin_state_mut().reset();
        if !root_line_data_of_columns.is_empty() {
            *self.root_lines.borrow_mut() = used_values::LineDataState::Finished(
                inline_content::InlineContent::concatenate_translated(&root_line_data_of_columns),
            );
        }
        self.multicol_layout_data
            .set(Some(std::sync::Arc::new(fragmentation::MulticolLayoutData {
                geometry,
                rows,
            })));
        self.multicol_automatic_content_block_size.set(Some(row_block_offset));
        self.record_derived_baselines_of_root_box(baselines);
    }

    fn is_column_spanner(&self, node: Node) -> bool {
        is_column_spanner(&self.run.pass, node)
    }

    fn sibling_boxes_from(&self, first: Node) -> impl Iterator<Item = Node> + '_ {
        self.run
            .pass
            .siblings_from(first, Node::INVALID)
            .filter(|&sibling| self.facts(sibling).is_box())
    }

    fn next_column_spanner(&self, incoming: Option<&fragmentation::BlockBreakToken>) -> Option<Node> {
        if self.facts(self.run.box_).children_are_inline() {
            return None;
        }
        let first = incoming
            .and_then(|token| token.resume.resume_child())
            .unwrap_or_else(|| self.run.pass.first_child(self.run.box_));
        self.sibling_boxes_from(first)
            .find(|&child| self.is_column_spanner(child))
    }

    fn column_block_size_limit(&self, input: LayoutInput, definite_block_size: Option<CssPixels>) -> Option<CssPixels> {
        let root = self.run.box_;
        let style = self.style(root);
        let sizing = self.sizing();
        let constraints = input.containing_block_constraints;
        let own_size_space = AvailableSpace {
            block_size: constraints
                .percentage_basis_block_size
                .map_or(AvailableSize::Indefinite, AvailableSize::definite),
            ..input.available_space
        };
        let minimum_block_size = (definite_block_size.is_none()
            && !style.min_height().is_auto()
            && !style.min_height().is_intrinsic_sizing_constraint())
        .then(|| {
            sizing.calculate_inner_block_size(
                sizing_context::SizedBox::new(root, &self.root_cells),
                own_size_space,
                style.min_height(),
                constraints,
            )
        });
        definite_block_size.or_else(|| {
            (!sizing.should_treat_max_block_size_as_none(root, own_size_space.block_size, constraints)
                && !style.max_height().is_intrinsic_sizing_constraint())
            .then(|| {
                let maximum = sizing.calculate_inner_block_size(
                    sizing_context::SizedBox::new(root, &self.root_cells),
                    own_size_space,
                    style.max_height(),
                    constraints,
                );
                minimum_block_size.map_or(maximum, |minimum| maximum.max(minimum))
            })
        })
    }

    fn column_block_size(
        &self,
        column_input: LayoutInput,
        geometry: fragmentation::ColumnGeometry,
        maximum_block_size: Option<CssPixels>,
        incoming: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    ) -> CssPixels {
        let style = self.style(self.run.box_);
        // https://drafts.csswg.org/css-multicol-1/#cf
        // auto: Fills columns sequentially.
        if style.column_fill() == column_fill::AUTO {
            return maximum_block_size.unwrap_or_else(|| {
                let (runs, _) = self.measure_runs_between_forced_breaks(column_input, incoming);
                runs.into_iter().max().unwrap_or_default()
            });
        }
        self.balanced_column_block_size(column_input, geometry, incoming, maximum_block_size)
    }

    fn balanced_column_block_size(
        &self,
        column_input: LayoutInput,
        geometry: fragmentation::ColumnGeometry,
        row_incoming: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
        maximum_block_size: Option<CssPixels>,
    ) -> CssPixels {
        let clamp = |block_size: CssPixels| maximum_block_size.map_or(block_size, |maximum| block_size.min(maximum));

        let (runs, tallest_unbreakable_block_size) =
            self.measure_runs_between_forced_breaks(column_input.clone(), row_incoming.clone());

        let mut implicit_breaks = vec![0usize; runs.len()];
        for _ in runs.len()..geometry.count {
            let tallest_run = (0..runs.len())
                .max_by_key(|&index| runs[index] / (implicit_breaks[index] + 1))
                .expect("content has at least one run");
            implicit_breaks[tallest_run] += 1;
        }
        let mut block_size = clamp(
            runs.iter()
                .zip(&implicit_breaks)
                .map(|(&run, &breaks)| fragmentation::ceil_divide(run, breaks + 1))
                .max()
                .unwrap_or_default()
                .max(tallest_unbreakable_block_size),
        );
        if runs.len() >= geometry.count {
            return block_size;
        }

        for _ in 0..MAXIMUM_BALANCING_ROUNDS {
            let mut incoming = row_incoming.clone();
            let mut column_count = 0;
            let mut violates_break_avoidance = false;
            let mut overflows = false;
            let mut minimal_space_shortage: Option<CssPixels> = None;
            let finished = loop {
                let ColumnLayout { outcome, .. } = self.layout_column(
                    ColumnLayoutUse::BalancingProbe,
                    column_input.clone(),
                    ColumnExtent::BlockSize(block_size),
                    incoming,
                    column_count,
                );
                column_count += 1;
                violates_break_avoidance |= outcome.violates_break_avoidance;
                overflows |= outcome.overflows;
                if let Some(shortage) = outcome.minimal_space_shortage {
                    minimal_space_shortage =
                        Some(minimal_space_shortage.map_or(shortage, |minimal| minimal.min(shortage)));
                }
                let finished = outcome.outgoing.is_none();
                incoming = outcome.outgoing;
                if finished || column_count > geometry.count {
                    break finished;
                }
            };
            if finished && column_count <= geometry.count && !violates_break_avoidance && !overflows {
                break;
            }
            let Some(shortage) = minimal_space_shortage else {
                break;
            };
            let next_block_size = clamp(block_size + shortage);
            if next_block_size <= block_size {
                break;
            }
            block_size = next_block_size;
        }
        block_size
    }

    fn measure_runs_between_forced_breaks(
        &self,
        column_input: LayoutInput,
        row_incoming: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    ) -> (Vec<CssPixels>, CssPixels) {
        let mut runs = Vec::new();
        let mut tallest_unbreakable_block_size = CssPixels::default();
        let mut incoming = row_incoming;
        loop {
            let ColumnLayout {
                outcome,
                consumed_block_size,
                ..
            } = self.layout_column(
                ColumnLayoutUse::ContentMeasurement,
                column_input.clone(),
                ColumnExtent::UntilForcedBreak,
                incoming,
                runs.len(),
            );
            tallest_unbreakable_block_size = tallest_unbreakable_block_size.max(outcome.tallest_unbreakable_block_size);
            runs.push(consumed_block_size);
            incoming = outcome.outgoing;
            if incoming.is_none() || runs.len() >= fragmentation::MAXIMUM_COLUMN_COUNT {
                break;
            }
        }
        (runs, tallest_unbreakable_block_size)
    }

    fn layout_column(
        &self,
        column_layout_use: ColumnLayoutUse,
        input: LayoutInput,
        extent: ColumnExtent,
        incoming: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
        column_index: usize,
    ) -> ColumnLayout {
        let (block_size, honors_forced_breaks) = match extent {
            ColumnExtent::BlockSize(block_size) => (Some(block_size), true),
            ColumnExtent::UntilForcedBreak => (None, true),
            ColumnExtent::AllRemainingContent => (None, false),
        };
        let seed = self
            .column_early_breaks
            .borrow()
            .seed(block_size, column_index, incoming.as_deref());
        let (mut early_break_before, mut allows_early_break_requests) = seed.unwrap_or((None, true));
        let mut tried_early_breaks: Vec<Node> = early_break_before.into_iter().collect();
        let mut minimal_space_shortage_of_discarded_attempts = None;
        let inline_items = self.column_inline_items.get_or_init(Default::default);
        let box_layouts = self.column_box_layouts.get_or_init(Default::default);
        // NB: The children of a root with inline children are lines, which leave no box to place in a later pass.
        let keeps_box_layouts = column_layout_use == ColumnLayoutUse::ContentMeasurement
            && self.run.fragments.is_some()
            && !self.facts(self.run.box_).children_are_inline();
        let builds_fragments = match column_layout_use {
            ColumnLayoutUse::ContentMeasurement => keeps_box_layouts,
            ColumnLayoutUse::BalancingProbe => false,
            ColumnLayoutUse::ContainerContent => self.run.fragments.is_some(),
        };
        let AvailableSize::Definite(column_inline_size) = input.available_space.inline_size else {
            unreachable!("a column's available inline size is the inline size of the columns");
        };
        let mut column_root_cells = self.root_cells;
        column_root_cells.set_content_inline_size(column_inline_size);
        loop {
            let fragmentainer = fragmentation::FragmentainerSpace {
                block_size,
                honors_forced_breaks,
                incoming: incoming.clone(),
                inline_items: inline_items.clone(),
                box_layouts: box_layouts.clone(),
                keeps_box_layouts,
                early_break_before,
                allows_early_break_requests,
            };
            let fragmentation::FragmentainerRunResult {
                layout,
                mut outcome,
                contents,
                root_line_data,
            } = formatting_context::run_fragmentainer(
                &self.run,
                column_root_cells,
                builds_fragments,
                input.clone(),
                &fragmentainer,
            );
            if layout.outcome.depends_on_percentage_block_size {
                self.run
                    .state
                    .note_descendant_depends_on_percentage_block_size(self.run.box_);
            }
            outcome.minimal_space_shortage = match (
                outcome.minimal_space_shortage,
                minimal_space_shortage_of_discarded_attempts,
            ) {
                (Some(left), Some(right)) => Some(left.min(right)),
                (left, right) => left.or(right),
            };
            if let Some(node) = outcome.needs_early_break_before {
                if tried_early_breaks.contains(&node) {
                    allows_early_break_requests = false;
                } else {
                    tried_early_breaks.push(node);
                    early_break_before = Some(node);
                    allows_early_break_requests = tried_early_breaks.len() < MAXIMUM_EARLY_BREAK_ATTEMPTS;
                }
                minimal_space_shortage_of_discarded_attempts = outcome.minimal_space_shortage;
                continue;
            }
            if seed.is_none() && (early_break_before.is_some() || !allows_early_break_requests) {
                self.column_early_breaks.borrow_mut().record(
                    block_size,
                    column_index,
                    incoming,
                    (early_break_before, allows_early_break_requests),
                );
            }
            // NB: Only the attempt that is kept tells the host what it found out.
            self.run.pass.receive_residue(layout.residue);
            // NB: A column is as tall as the content it holds reaches, even where the content ends with a negative
            //     margin: That margin moves up only what follows it in the column, and nothing does.
            let consumed_block_size = layout
                .outcome
                .automatic_content_block_size
                .max(outcome.content_block_end);
            return ColumnLayout {
                outcome,
                consumed_block_size,
                baselines: layout.outcome.baselines,
                root_line_data,
                contents,
            };
        }
    }

    // Per https://www.w3.org/TR/CSS22/tables.html#model, caption boxes are block-level boxes laid
    // out inside the table wrapper box together with the table box itself. Captions remain tree
    // children of the table box, but they participate in the wrapper's block formatting context:
    // top captions first, then the table box, then bottom captions, each flowing like any other
    // block-level child.
    fn layout_table_wrapper_children(
        &self,
        run: &FormattingContextRun<'pass>,
        input: LayoutInput,
        available_space_for_children: AvailableSpace,
    ) -> ChildrenSummary {
        let wrapper = self.run.box_;
        let wrapper_block_container = self.root_block_container();
        // The table wrapper is invisible to percentage resolution: percentages on the table root
        // resolve against the wrapper's containing block, so the wrapper's own constraints pass
        // through to the table box unchanged.
        let table_box_input = LayoutInput {
            available_space: available_space_for_children,
            ..input.clone()
        };
        let caption_input = self.child_layout_input(wrapper_block_container, input, available_space_for_children);
        let saved = self
            .block_offset_of_current_block_container
            .replace(Some(CssPixels::default()));
        self.root_flow_children.borrow_mut().clear();
        let mut summary = ChildrenSummary::default();
        for child in table_wrapper_flow_children(self.run.pass, wrapper) {
            let child_input = if self.style(child).display().is_table_inside() {
                table_box_input.clone()
            } else {
                caption_input.clone()
            };
            let invisible = self.line_clamp_reached() && !self.facts(child).is_absolutely_positioned();
            if invisible {
                self.laying_out_invisible_line_clamp_content.set(true);
            }
            let outcome = self.layout_block_level_box(
                run,
                child,
                wrapper_block_container,
                child_input,
                FfiCssPixelPoint::default(),
                None,
            );
            if invisible {
                self.laying_out_invisible_line_clamp_content.set(false);
            }
            self.fold_in_child(&mut summary, wrapper, child, outcome.as_ref());
        }
        self.block_offset_of_current_block_container.set(saved);
        summary
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements
    fn layout_fieldset_with_rendered_legend(
        &self,
        run: &FormattingContextRun<'pass>,
        fieldset_block_container: BlockContainer,
        input: LayoutInput,
    ) -> ChildrenSummary {
        let fieldset = fieldset_block_container.node;
        let available_space = input.available_space;
        let child_input = self.child_layout_input(fieldset_block_container, input, available_space);
        let legend = self.facts(fieldset).rendered_legend();
        assert!(!legend.is_invalid());

        // Lay out the legend to determine its dimensions.
        let mut legend_outcome = {
            let saved = self
                .block_offset_of_current_block_container
                .replace(Some(CssPixels::default()));
            let legend_outcome = self.layout_block_level_box(
                run,
                legend,
                fieldset_block_container,
                child_input.clone(),
                FfiCssPixelPoint::default(),
                None,
            );
            self.block_offset_of_current_block_container.set(saved);
            legend_outcome
        };

        // The space allocated for the element's border on the block-start side is expected to be the element's
        // 'border-block-start-width' or the rendered legend's margin box size in the fieldset's block-flow direction,
        // whichever is greater.
        let legend_cells = legend_outcome
            .as_ref()
            .expect("the rendered legend is laid out in its fieldset")
            .cells;
        let effective_border = fieldset_block_container
            .cells
            .border_top
            .max(legend_cells.margin_box_block_size(false));
        let extra_top = effective_border - fieldset_block_container.cells.border_top;

        // Lay out non-legend children below the legend accommodation.
        self.margin_state_mut().reset();
        let mut summary = ChildrenSummary::default();
        let fieldset_is_root = fieldset == self.run.box_;
        if fieldset_is_root {
            self.root_flow_children.borrow_mut().clear();
        }
        let mut index_of_legend_in_root_flow_children = None;
        {
            let saved = self.block_offset_of_current_block_container.replace(Some(extra_top));
            for child in self.children(fieldset) {
                // NB: The legend keeps its place among the root's children, and its offset once it is placed.
                if child == legend
                    && fieldset_is_root
                    && let Some(legend_outcome) = legend_outcome.as_ref()
                {
                    let mut root_flow_children = self.root_flow_children.borrow_mut();
                    index_of_legend_in_root_flow_children = Some(root_flow_children.len());
                    root_flow_children.push(RootFlowChild::of(legend, legend_outcome));
                }
                if child != legend {
                    let invisible = self.line_clamp_reached() && !self.facts(child).is_absolutely_positioned();
                    if invisible {
                        self.laying_out_invisible_line_clamp_content.set(true);
                    }
                    let outcome = self.layout_block_level_box(
                        run,
                        child,
                        fieldset_block_container,
                        child_input.clone(),
                        FfiCssPixelPoint::default(),
                        None,
                    );
                    if invisible {
                        self.laying_out_invisible_line_clamp_content.set(false);
                    }
                    self.fold_in_child(&mut summary, fieldset, child, outcome.as_ref());
                }
            }
            self.block_offset_of_current_block_container.set(saved);
        }

        // The element is expected to be positioned in the block-flow direction such that its border box is centered over
        // the border on the block-start side of the fieldset element.
        // FIXME: Take writing modes into consideration.
        let legend_border_box_centering_offset = (effective_border - legend_cells.border_box_block_size(false)) / 2;
        let fieldset_border_box_block_start_in_content =
            -(fieldset_block_container.cells.border_top + fieldset_block_container.cells.padding_top);
        let legend_content_block_offset = fieldset_border_box_block_start_in_content
            + legend_border_box_centering_offset
            + legend_cells.border_box_top(false);
        if let Some(DeferredLegend {
            flow_position: legend_flow_position,
            placed_child: placed_legend,
            fragment_arrival: legend_fragment_arrival,
        }) = legend_outcome
            .as_mut()
            .and_then(|outcome| outcome.deferred_legend.take())
            .map(|deferred_legend| *deferred_legend)
        {
            formatting_context::place_child(
                &self.run,
                legend,
                placed_legend,
                FfiCssPixelPoint {
                    x: legend_flow_position.inline_offset,
                    y: legend_content_block_offset,
                },
                None,
                legend_fragment_arrival,
            );
            if let Some(index) = index_of_legend_in_root_flow_children
                && let Some(legend_outcome) = legend_outcome.as_ref()
            {
                self.root_flow_children.borrow_mut()[index].border_box_block_end = legend_content_block_offset
                    + legend_outcome.content_block_size()
                    + legend_outcome.border_box_bottom();
            }
            self.translate_floats_in_subtree(
                legend,
                FfiCssPixelPoint {
                    x: CssPixels::default(),
                    y: legend_content_block_offset - legend_flow_position.block_offset,
                },
            );
        }
        summary
    }

    fn lay_out_root_contents(&self, run: &FormattingContextRun<'pass>, input: LayoutInput) {
        let available_space = input.available_space;
        if self.is_line_clamp_container && self.style(self.run.box_).max_lines() == 0 {
            let automatic_block_size = self.resolve_automatic_line_clamp_block_size(input.clone());
            // NB: The measurement run below builds no fragments, so it finds the lines itself.
            if run.fragments.is_none() {
                self.automatic_line_clamp_block_size.set(automatic_block_size);
            } else if automatic_block_size.is_some() {
                let measurement_result = formatting_context::lay_out_measurement_root_for_its_result(
                    self.run.pass,
                    self.run.box_,
                    self.root_cells,
                    LayoutInput {
                        participation: ParticipationInParentFormattingContext::Root,
                        ..input
                    },
                );
                self.max_lines.set(
                    measurement_result
                        .automatic_line_clamp_max_lines
                        .map(|lines| lines as usize),
                );
                if self.max_lines.get() == Some(0) {
                    self.line_clamp_point_found.set(true);
                }
            }
        }
        if self.lays_out_multicol_container() {
            self.layout_multicol_container_rows(run, input.clone());
            if self.facts(self.run.box_).is_list_item_box() {
                self.layout_list_item_marker(
                    run,
                    self.root_block_container(),
                    input.sizing.outer_float_intrusion_before_list_item_children,
                    self.derived_baselines_of_root_box().first,
                );
            }
            return;
        }

        let outer_float_intrusion_before_list_item_children =
            input.sizing.outer_float_intrusion_before_list_item_children;
        let root_input = input;
        let root_facts = self.facts(self.run.box_);
        if root_facts.is_fieldset_box() && !root_facts.rendered_legend().is_invalid() {
            let baselines = self
                .layout_fieldset_with_rendered_legend(run, self.root_block_container(), root_input)
                .baselines;
            self.record_derived_baselines_of_root_box(baselines);
            return;
        }
        // NB: A fieldset places no outside marker.
        let outside_marker_laid_out_before_contents =
            (root_facts.is_list_item_box() && self.run.fragmentainer.is_none() && !root_facts.is_fieldset_box())
                .then(|| self.layout_outside_marker_before_contents(run, self.root_block_container()));
        let mut children_summary = if root_facts.is_table_wrapper() {
            self.layout_table_wrapper_children(run, root_input, available_space)
        } else if root_facts.children_are_inline() {
            self.layout_inline_children(
                run,
                self.root_block_container(),
                root_input,
                FfiCssPixelPoint::default(),
                available_space,
            )
        } else {
            self.layout_block_level_children(
                run,
                self.root_block_container(),
                root_input,
                FfiCssPixelPoint::default(),
                available_space,
            )
        };
        if let Some(lines) = children_summary.lines.take() {
            *self.root_lines.borrow_mut() = used_values::LineDataState::Building(Box::new(lines));
        }
        if let Some(outside_marker) = &outside_marker_laid_out_before_contents {
            self.finish_contents_of_list_item(self.run.box_, outside_marker, &mut children_summary);
            self.outside_marker_line_box_block_size_of_root
                .set(children_summary.outside_marker_line_box_block_size);
        }
        let baselines = children_summary.baselines;
        self.record_derived_baselines_of_root_box(baselines);

        // Fieldsets without a rendered legend skip collapsed margin assignment.
        if root_facts.is_fieldset_box() {
            return;
        }

        // The run's trailing collapsed margin hangs below the last real in-flow child, but it
        // aggregates margins of trailing collapse-through siblings laid out after that child was
        // placed. It is run output, not a property of that child: the child keeps its own placed
        // margin_bottom, and only the root's automatic block size consumes the aggregate.
        let collapsed_margin = self.margin_state().collapsed_margin_at_block_end_of(&root_facts);
        // NB: Only the automatic block size of a root with block-level children reads the trailing collapsed margin.
        if !root_facts.children_are_inline() {
            let index_of_last_child_margins_do_not_collapse_through =
                self.root_flow_children.borrow().iter().rposition(|child| {
                    !self.facts(child.node).is_floating_or_absolutely_positioned() && !child.collapses_through
                });
            self.trailing_collapsed_margin.set(Some((
                index_of_last_child_margins_do_not_collapse_through,
                collapsed_margin,
            )));
        }

        if let Some((Some(outside_marker), _)) = outside_marker_laid_out_before_contents {
            self.place_outside_marker(
                outside_marker,
                self.root_block_container(),
                outer_float_intrusion_before_list_item_children,
                self.derived_baselines_of_root_box().first,
            );
        }
    }

    /// Lays out `node`, a block-level box that interrupts the lines of `containing_block`, and returns whether margins
    /// collapse through it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_interrupting_block_inside_inline_context(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        containing_block: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        line_builder: &mut line_builder::LineBuilder<'_, '_>,
        is_after_clamp_point: bool,
        offset_from_relatively_positioned_inline_ancestors: FfiCssPixelPoint,
    ) -> bool {
        let line_index = line_builder.line_index_for_block_level_box();
        // NB: The outside marker line goes to the first line box in the contents of its list item. A line before this
        // block holding content is past that; otherwise the block's own contents may hold it.
        let line_box_precedes_block = line_builder.has_line_box_before(line_index);
        if line_box_precedes_block {
            self.outside_marker_line.set(None);
        }
        let current_block_offset = line_builder.current_block_offset();
        let saved = self
            .block_offset_of_current_block_container
            .replace(Some(current_block_offset));
        if is_after_clamp_point {
            self.laying_out_invisible_line_clamp_content.set(true);
        }
        let break_mode_outside = self.break_mode.replace(BreakMode::NoBreaks);
        let outcome = self.layout_block_level_box(
            run,
            node,
            containing_block,
            input,
            containing_block_position_in_root,
            Some(InterruptedInlineContent {
                line: (!is_after_clamp_point).then_some(used_values::LineBoxFragmentCoordinate {
                    line_box_index: line_index,
                }),
                offset_from_relatively_positioned_inline_ancestors,
            }),
        );
        self.break_mode.set(break_mode_outside);
        if is_after_clamp_point {
            self.laying_out_invisible_line_clamp_content.set(false);
        }
        // SAFETY: The builder remains live and no reference escaped.
        let block_bottom = self
            .block_offset_of_current_block_container
            .get()
            .unwrap_or_else(|| line_builder.current_block_offset());
        self.block_offset_of_current_block_container.set(saved);
        if !line_box_precedes_block {
            line_builder.set_outside_marker_line(self.outside_marker_line.get());
        }
        let outcome = outcome.expect("the flow holds a block-level box that interrupts its lines");
        assert!(
            outcome.is_placed,
            "a block-level box is placed before its line takes it"
        );
        // The margin after the block counts toward the block size of its block container only where the block ends it,
        // where a quirks-mode body or table cell leaves out the quirky margins.
        let block_end_margin = self
            .margin_state()
            .collapsed_margin_at_block_end_of(&self.facts(containing_block.node));
        line_builder.append_block_level_box(
            node,
            line_index,
            block_bottom,
            block_end_margin,
            line_box::BlockLevelBoxOnLine {
                content_offset: outcome.content_offset,
                cells: outcome.cells,
                baselines: formatting_context::baselines_of_block_level_box_on_line(
                    &self.run.pass,
                    node,
                    &outcome.cells,
                    outcome.content_baselines,
                    outcome.content_offset.y,
                ),
            },
        );
        outcome.collapses_through
    }

    /// Resolves the block size of a float that has no run of its own, sized at the inline size its block formatting
    /// context gave it, where that follows without laying out its contents.
    pub(crate) fn resolve_float_root_block_size_in_parent(&self, sized_float: ChildSizedHere<'_>, input: &LayoutInput) {
        let node = sized_float.node;
        let available_space = input.available_space;
        self.resolve_used_block_size_if_not_treated_as_auto(
            sized_float,
            available_space,
            input.containing_block_constraints,
        );
        let block_size_is_definite_from_aspect_ratio = self.metrics_of(sized_float).has_definite_inline_size()
            && self.facts(node).has_preferred_aspect_ratio()
            && self.sizing().box_is_sized_as_replaced_element(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_float)),
                available_space,
                input.containing_block_constraints,
            );
        if self.facts(node).has_auto_content_box_size()
            || block_size_is_definite_from_aspect_ratio
            || self.style(node).display().is_flex_inside()
        {
            self.resolve_used_block_size_if_treated_as_auto(
                sized_float,
                available_space,
                input.containing_block_constraints,
                None,
                None,
            );
        }
    }

    /// Resolves the vertical box model and the inline size of a float, which depends on the floats placed beside the
    /// content box of its containing block, at `containing_block_position_in_root`, before.
    pub(crate) fn dimension_float_root_inline_size(
        &self,
        sized_float: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: &LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) {
        let available_space = input.available_space;
        let block_container_inline_size = block_container.cells.content_inline_size;
        self.resolve_vertical_box_model_metrics(
            sized_float,
            block_container_inline_size,
            input.containing_block_constraints,
        );
        let containing_block_rect = self.containing_block_rect(block_container, containing_block_position_in_root);
        let containing_block_rect_now = containing_block_rect.translated(
            CssPixels::default(),
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container.node),
        );
        let content_sizes_asked_for_before = self.run.state.content_sizes_asked_for();
        self.compute_inline_size(
            sized_float,
            available_space,
            input.containing_block_constraints,
            FfiCssPixelPoint {
                x: containing_block_rect_now.x,
                y: containing_block_rect_now.y,
            },
        );
        // NB: The floats placed before have a say in an automatic and in a stretch inline size of a float.
        let follows_layout_input =
            self.inline_size_follows_layout_input(sized_float, available_space, true, content_sizes_asked_for_before);
        self.update_cells_of(sized_float, |cells| {
            cells.note_size_follows_layout_input(fragment_tree::SizeHeld::INLINE, follows_layout_input);
        });
    }

    /// Which sizes of a float the layout of its contents cannot change. This flow places the float with the cells
    /// `cells`. Only a horizontal flow that is not fragmented holds anything. No float beside a float reaches into it.
    fn size_held_by_float(&self, node: Node, cells: &used_values::RootInputCells) -> fragment_tree::SizeHeld {
        use fragment_tree::SizeHeld;
        if self.run.pass.frame != geometry::Frame::PHYSICAL || self.run.fragmentainer.is_some() {
            return SizeHeld::NONE;
        }
        let held = cells.sizes_following_layout_input().with(SizeHeld::SEALED);
        if self.own_style_takes_in_block_size_of_containing_block(node) {
            held.with(SizeHeld::TAKES_IN_BLOCK_SIZE_OF_CONTAINING_BLOCK)
        } else {
            held
        }
    }

    /// Lays out and places `node`, a float, and returns what its insets resolved to, which is nothing for a float it
    /// leaves unplaced, the box a run of its own handed back where one laid it out, and the offset of its content box
    /// in its containing block where it placed the float.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_floating_box(
        &self,
        run: &FormattingContextRun<'pass>,
        sized_float: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        block_offset: CssPixels,
        line_builder: Option<&mut line_builder::LineBuilder<'_, '_>>,
        fragment_facts: run_state::FragmentFactsDecidedByParent,
    ) -> (
        abspos_engine::InFlowBoxInsets,
        Option<LaidOutBox>,
        Option<FfiCssPixelPoint>,
    ) {
        let laid_out_float = self.lay_out_float_ahead_of_its_position(
            run,
            sized_float,
            block_container,
            input.clone(),
            containing_block_position_in_root,
        );
        self.position_laid_out_float(
            run,
            laid_out_float,
            block_container,
            input,
            containing_block_position_in_root,
            block_offset,
            line_builder,
            fragment_facts,
        )
    }

    /// Sizes a float in the cells of `sized_float`, and returns the input of its run.
    fn size_float_for_its_run(
        &self,
        sized_float: ChildSizedHere<'_>,
        block_container: BlockContainer,
        input: &LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> LayoutInput {
        let node = sized_float.node;
        let available_space = input.available_space;
        assert!(self.facts(node).is_floating());
        // NB: This is found ahead of the float's inline size, which can make its block size transfer through its aspect
        //     ratio.
        let flex_container_resolves_its_own_automatic_block_size =
            formatting_context::flex_self_block_size_resolution_space(
                &self.sizing(),
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_float)),
                available_space,
                input.containing_block_constraints,
            )
            .is_some();
        let float_input = LayoutInput {
            available_space,
            containing_block_constraints: input.containing_block_constraints,
            sizing: RootSizingDirectives::default(),
            participation: ParticipationInParentFormattingContext::Float {
                flex_container_resolves_its_own_automatic_block_size,
            },
        };
        self.dimension_float_root_inline_size(
            sized_float,
            block_container,
            &float_input,
            containing_block_position_in_root,
        );
        float_input
    }

    /// Lays out the contents of a float, which does not depend on where the float goes.
    pub(crate) fn lay_out_float_ahead_of_its_position(
        &self,
        run: &FormattingContextRun<'pass>,
        sized_float: ChildSizedHere<'_>,
        block_container: BlockContainer,
        mut input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> FloatLaidOutAheadOfItsPosition {
        let node = sized_float.node;
        self.adjust_table_cell_child_input(node, &block_container, &mut input);
        let float_input =
            self.size_float_for_its_run(sized_float, block_container, &input, containing_block_position_in_root);
        let layout = self.layout_inside(run, sized_float, block_container, float_input, false);
        FloatLaidOutAheadOfItsPosition {
            node,
            placed_float: layout.placed_child(),
            cells: layout.cells(),
            laid_out_float_handed_back_by_its_run: layout.result().is_some().then(|| LaidOutBox::of_layout(&layout)),
            fragment_arrival: layout.into_fragment_arrival(run),
        }
    }

    /// Positions and places a float laid out ahead of its position.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn position_laid_out_float(
        &self,
        run: &FormattingContextRun<'pass>,
        laid_out_float: FloatLaidOutAheadOfItsPosition,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        block_offset: CssPixels,
        mut line_builder: Option<&mut line_builder::LineBuilder<'_, '_>>,
        fragment_facts: run_state::FragmentFactsDecidedByParent,
    ) -> (
        abspos_engine::InFlowBoxInsets,
        Option<LaidOutBox>,
        Option<FfiCssPixelPoint>,
    ) {
        let node = laid_out_float.node;
        let Some(side) = Self::float_side(self.style(node)) else {
            formatting_context::leave_child_unplaced(
                run,
                laid_out_float.placed_float.with_fragment_facts(fragment_facts),
                laid_out_float.fragment_arrival,
            );
            return (
                abspos_engine::InFlowBoxInsets::default(),
                laid_out_float.laid_out_float_handed_back_by_its_run,
                None,
            );
        };
        let (floating_box, content_block_offset) = self.add_float_beside_lines(
            node,
            side,
            &laid_out_float.cells,
            block_container,
            input,
            containing_block_position_in_root,
            block_offset,
            line_builder.as_deref_mut(),
        );
        if line_builder.is_none()
            && self.run.fragmentainer.is_some()
            && self.allows_unforced_breaks()
            && self.defer_float_past_column(floating_box, true)
        {
            if let Some(fragments) = run.fragments {
                fragments.discard_unplaced_subtree(node, laid_out_float.fragment_arrival);
            }
            return (
                abspos_engine::InFlowBoxInsets::default(),
                laid_out_float.laid_out_float_handed_back_by_its_run,
                None,
            );
        }
        if let Some(line_builder) = line_builder {
            line_builder.recalculate_available_space();
        }
        self.place_positioned_float(
            run,
            PositionedFloat {
                laid_out_float,
                floating_box,
                content_block_offset,
            },
            block_container,
            fragment_facts,
        )
    }

    pub(crate) fn place_positioned_float(
        &self,
        run: &FormattingContextRun<'pass>,
        positioned: PositionedFloat,
        block_container: BlockContainer,
        fragment_facts: run_state::FragmentFactsDecidedByParent,
    ) -> (
        abspos_engine::InFlowBoxInsets,
        Option<LaidOutBox>,
        Option<FfiCssPixelPoint>,
    ) {
        let PositionedFloat {
            laid_out_float,
            floating_box,
            content_block_offset,
        } = positioned;
        let FloatLaidOutAheadOfItsPosition {
            node,
            placed_float,
            cells,
            laid_out_float_handed_back_by_its_run,
            fragment_arrival,
        } = laid_out_float;
        let margin_box_rect = floating_box.margin_box_rect_in_root_coordinate_space;

        let bottom_margin_edge = margin_box_rect.bottom();
        if self.keeps_column_box_layouts() {
            self.note_column_content_block_end(
                bottom_margin_edge + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node),
            );
        }
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref()
            && self.allows_unforced_breaks()
        {
            let bottom_margin_edge_in_column =
                bottom_margin_edge + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node);
            fragmentainer.note_unbreakable_block_size(margin_box_rect.height);
            if fragmentainer.exceeds(bottom_margin_edge_in_column) {
                fragmentainer.note_space_shortage(bottom_margin_edge_in_column);
                fragmentainer.outcome_mut().overflows = true;
            }
        }
        self.lowest_floating_descendant_bottom_margin_edge.set(Some(
            self.lowest_floating_descendant_bottom_margin_edge
                .get()
                .map_or(bottom_margin_edge, |lowest| lowest.max(bottom_margin_edge)),
        ));
        let insets = self.compute_inset(run, node, block_container);

        let inline_offset = if floating_box.side == FloatSide::Left {
            floating_box.offset_from_edge
        } else {
            floating_box.percentage_basis_inline_size.unwrap_or_default() - floating_box.offset_from_edge
        };
        let content_offset = FfiCssPixelPoint {
            x: inline_offset,
            y: content_block_offset,
        };
        formatting_context::place_child(
            &self.run,
            node,
            placed_float
                .with_in_flow_box_insets(insets)
                .with_fragment_facts(fragment_facts)
                .with_size_held(self.size_held_by_float(node, &cells)),
            content_offset,
            None,
            fragment_arrival,
        );
        (insets, laid_out_float_handed_back_by_its_run, Some(content_offset))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn position_inline_float_in_column(
        &self,
        laid_out_float: FloatLaidOutAheadOfItsPosition,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        line_builder: &mut line_builder::LineBuilder<'_, '_>,
    ) -> (PositionedFloat, bool) {
        let node = laid_out_float.node;
        let side = Self::float_side(self.style(node)).expect("an inline float has a floating side");
        let (floating_box, content_block_offset) = self.add_float_beside_lines(
            node,
            side,
            &laid_out_float.cells,
            block_container,
            input,
            containing_block_position_in_root,
            CssPixels::default(),
            Some(&mut *line_builder),
        );
        let deferred = self.defer_float_past_column(floating_box, true);
        line_builder.recalculate_available_space();
        (
            PositionedFloat {
                laid_out_float,
                floating_box,
                content_block_offset,
            },
            deferred,
        )
    }

    // https://drafts.csswg.org/css-break-3/#parallel-flows
    // The contents of a float vs. the content wrapping outside the float.
    // AD-HOC: These flows can fragment independently, but a float's contents are laid out as an unbroken box here.
    //         Move the whole float when it doesn't fit, until its layout can return a continuation of its contents.
    fn defer_float_past_column(&self, floating_box: FloatingBox, records_measurement: bool) -> bool {
        let Some(fragmentainer) = self.run.fragmentainer.as_ref() else {
            return false;
        };
        let rect = floating_box.margin_box_rect_in_root_coordinate_space.translated(
            CssPixels::default(),
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_),
        );
        if records_measurement {
            fragmentainer.note_unbreakable_block_size(rect.height);
        }
        let deferred = self.deferred_float_sides.get() != 0
            || (rect.y > CssPixels::default() && fragmentainer.exceeds(rect.bottom()));
        if !deferred {
            return false;
        }
        if records_measurement {
            fragmentainer.note_space_shortage(rect.bottom());
        }
        self.deferred_float_sides
            .set(self.deferred_float_sides.get() | if floating_box.side == FloatSide::Left { 1 } else { 2 });
        self.floats.borrow_mut().pop();
        self.rebuild_float_bands();
        true
    }

    pub(crate) fn retain_inline_floats(&self, first: usize, kept: &HashSet<Node>) {
        let mut floats = self.take_floating_boxes_from(first);
        floats.retain(|float| kept.contains(&float.box_));
        self.append_floating_boxes(floats);
    }

    /// Adds a float laid out in `float_box` beside the lines `line_builder` builds, only to find where they break.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_float_for_finding_line_breaks(
        &self,
        node: Node,
        float_box: &used_values::RootInputCells,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        line_builder: &mut line_builder::LineBuilder<'_, '_>,
        fragments_lines: bool,
    ) {
        let Some(side) = Self::float_side(self.style(node)) else {
            return;
        };
        let (floating_box, _) = self.add_float_beside_lines(
            node,
            side,
            float_box,
            block_container,
            input,
            containing_block_position_in_root,
            CssPixels::default(),
            Some(&mut *line_builder),
        );
        if fragments_lines {
            self.defer_float_past_column(floating_box, false);
        }
        line_builder.recalculate_available_space();
    }

    /// The floats and margins of this context before finding where lines break changes them.
    pub(crate) fn state_before_finding_line_breaks(&self) -> StateBeforeFindingLineBreaks {
        StateBeforeFindingLineBreaks {
            float_count: self.floating_box_count(),
            deferred_float_sides: self.deferred_float_sides.get(),
            bands: self.bands.borrow().clone(),
            lowest_left_margin_edge: self.lowest_left_margin_edge.get(),
            lowest_right_margin_edge: self.lowest_right_margin_edge.get(),
            margin_state: self.margin_state().clone(),
        }
    }

    /// Takes out the floats added and restores the margins committed to find where lines break since `state` was the
    /// state of this context.
    pub(crate) fn restore_state_after_finding_line_breaks(&self, state: StateBeforeFindingLineBreaks) {
        *self.margin_state_mut() = state.margin_state;
        self.deferred_float_sides.set(state.deferred_float_sides);
        if self.floating_box_count() == state.float_count {
            return;
        }
        self.floats.borrow_mut().truncate(state.float_count);
        *self.bands.borrow_mut() = state.bands;
        self.lowest_left_margin_edge.set(state.lowest_left_margin_edge);
        self.lowest_right_margin_edge.set(state.lowest_right_margin_edge);
    }

    fn float_side(style: StyleValues<'_>) -> Option<FloatSide> {
        // FIXME: Honor writing-mode, direction and text-orientation.
        if matches!(style.float_(), float::LEFT | float::INLINE_START) {
            Some(FloatSide::Left)
        } else if matches!(style.float_(), float::RIGHT | float::INLINE_END) {
            Some(FloatSide::Right)
        } else {
            None
        }
    }

    /// Floats the box laid out in `float_box` to `side`, below the content `line_builder` already put on its line
    /// where the float does not fit beside it, and adds it to the floats of this context.
    #[allow(clippy::too_many_arguments)]
    fn add_float_beside_lines(
        &self,
        node: Node,
        side: FloatSide,
        float_box: &used_values::RootInputCells,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        block_offset: CssPixels,
        line_builder: Option<&mut line_builder::LineBuilder<'_, '_>>,
    ) -> (FloatingBox, CssPixels) {
        let style = self.style(node);
        let containing_block_rect = self.containing_block_rect(block_container, containing_block_position_in_root);
        let containing_block_rect_now = containing_block_rect.translated(
            CssPixels::default(),
            self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container.node),
        );
        let mut margin_box_ceiling = if let Some(line_builder) = line_builder {
            line_builder.ceiling_for_float_to_be_inserted_here(float_box.margin_box_inline_size(false))
        } else {
            block_offset
        };
        // NB: A float that ends above this position cannot reach the float being placed, whichever edge of it the steps
        //     below compare with.
        self.note_float_read_from(containing_block_rect_now.y + margin_box_ceiling);
        // https://www.w3.org/TR/CSS2/visuren.html#flow-control
        // A float clears the floats of the sides its 'clear' names, whichever side it floats to itself.
        if matches!(style.clear(), clear::LEFT | clear::BOTH | clear::INLINE_START)
            && let Some(lowest_left_margin_edge) = self.lowest_left_margin_edge.get()
        {
            margin_box_ceiling = margin_box_ceiling.max(lowest_left_margin_edge - containing_block_rect_now.y);
        }
        if matches!(style.clear(), clear::RIGHT | clear::BOTH | clear::INLINE_END)
            && let Some(lowest_right_margin_edge) = self.lowest_right_margin_edge.get()
        {
            margin_box_ceiling = margin_box_ceiling.max(lowest_right_margin_edge - containing_block_rect_now.y);
        }
        let mut ceiling_in_root = containing_block_rect_now.y + margin_box_ceiling;
        if let Some(last) = self.floats.borrow().last().copied() {
            ceiling_in_root = ceiling_in_root.max(
                last.margin_box_rect_in_root_coordinate_space.y
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(last.box_),
            );
        }
        let placement = self.place_float(
            side,
            float_box,
            input.available_space,
            containing_block_rect_now,
            ceiling_in_root,
        );
        let content_block_offset = placement.block_start - containing_block_rect_now.y
            + float_box.margin_top()
            + float_box.border_box_top(false);
        let mut margin_box_rect = Self::margin_box_rect(float_box)
            .translated(CssPixels::default(), content_block_offset)
            .translated(containing_block_rect.x, containing_block_rect.y);
        let mut floating_box = FloatingBox {
            box_: node,
            side,
            offset_from_edge: placement.offset_from_edge,
            left_margin_edge_to_content_edge: float_box.margin_left() + float_box.border_box_left(false),
            left_content_edge_to_right_margin_edge: float_box.content_inline_size()
                + float_box.margin_right()
                + float_box.border_box_right(false),
            bottom_margin_edge: content_block_offset
                + float_box.content_block_size()
                + float_box.margin_box_bottom(false),
            margin_box_rect_in_root_coordinate_space: margin_box_rect,
            containing_block_rect_in_root_coordinate_space: containing_block_rect,
            percentage_basis_inline_size: input.containing_block_constraints.percentage_basis_inline_size,
        };
        margin_box_rect.x = floating_box.margin_box_left_in_root_coordinate_space();
        floating_box.margin_box_rect_in_root_coordinate_space = margin_box_rect;
        self.floats.borrow_mut().push(floating_box);
        self.add_float_to_bands(floating_box);
        (floating_box, content_block_offset)
    }

    fn layout_inline_children(
        &self,
        run: &FormattingContextRun<'pass>,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        available_space_for_children: AvailableSpace,
    ) -> ChildrenSummary {
        assert!(self.facts(block_container.node).children_are_inline());
        debug_assert!(
            block_container.cells.has_definite_inline_size,
            "lines are laid out in a block container of definite inline size"
        );
        let inline_input = self.child_layout_input(block_container, input, available_space_for_children);
        let mut context = inline_formatting_context::InlineFormattingContext::new_with_rust_parent(
            run,
            block_container,
            inline_input,
            containing_block_position_in_root,
            self.run.pass,
            self,
        );
        let summary = context.run();
        if summary.baselines.first.is_some() {
            self.outside_marker_line.set(None);
        }
        summary
    }

    fn compute_automatic_block_size_for_block_level_element(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        automatic_content_block_size_of_completed_run: Option<CssPixels>,
        children: Option<&ChildrenSummary>,
    ) -> CssPixels {
        let node = sized_child.node;
        let automatic_content_block_size = self.automatic_block_size_for_block_level_element_disregarding_marker(
            sized_child,
            available_space,
            constraints,
            automatic_content_block_size_of_completed_run,
            true,
            children,
        );
        floor_list_item_automatic_block_size_by_marker_line_height(self.run.pass, node, automatic_content_block_size)
            .max(
                children
                    .and_then(|children| children.outside_marker_line_box_block_size)
                    .unwrap_or_default(),
            )
    }

    fn automatic_block_size_for_block_level_element_disregarding_marker(
        &self,
        sized_child: ChildSizedHere<'_>,
        available_space: AvailableSpace,
        constraints: ContainingBlockConstraints,
        automatic_content_block_size_of_completed_run: Option<CssPixels>,
        applies_editing_host_floor: bool,
        children: Option<&ChildrenSummary>,
    ) -> CssPixels {
        let node = sized_child.node;
        let facts = self.facts(node);
        let style = self.style(node);
        // https://drafts.csswg.org/css-contain-2/#containment-size
        // Giving an element size containment makes its principal box a size containment box and has the following
        // effects:
        // 1. The intrinsic sizes of the size containment box are determined as if the element had no content, following
        //    the same logic as when sizing as if empty.
        if facts.node_has_size_containment() {
            // https://drafts.csswg.org/css-sizing-4/#intrinsic-size-override
            // If an element has an explicit intrinsic inner size in an axis, then after laying out the element as
            // normal for size containment, the size of the contents in that axis are instead treated as being the
            // explicit intrinsic inner size instead of what was calculated in layout, and layout is performed again if
            // necessary.
            // FIXME: Nothing re-runs layout here. The substituted size replaces the block size the contents produced,
            //        and size containment keeps those contents from depending on it, so a second pass has nothing to
            //        change today.
            if style.contain_intrinsic_height_has_length() {
                return CssPixels::nearest_value_for(style.contain_intrinsic_height_px());
            }
            return CssPixels::default();
        }
        if facts.creates_block_formatting_context()
            || style.display().is_flex_inside()
            || style.display().is_grid_inside()
            || style.display().is_table_inside()
        {
            return formatting_context::independent_root_automatic_block_size(
                &self.sizing(),
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                available_space,
                constraints,
                automatic_content_block_size_of_completed_run,
            );
        }

        if let Some(automatic_content_block_size) = automatic_content_block_size_of_completed_run {
            return automatic_content_block_size;
        }

        // https://www.w3.org/TR/CSS22/visudet.html#normal-block
        // 10.6.3 Block-level non-replaced elements in normal flow when 'overflow' computes to 'visible'

        // The element's block size is the distance from its block-start content edge to the first applicable edge below.
        // 1. the bottom edge of the last line box, if the box establishes a inline formatting context with one or more lines
        if facts.children_are_inline()
            && let Some(last_line) = children.and_then(|children| children.last_line)
        {
            let mut block_size = last_line.physical_vertical_end();
            if last_line.has_block_level_box {
                let mut margin_state = self.margin_state_mut();
                let mut margin_bottom =
                    if children.is_some_and(|children| children.pending_margins_collapse_through_block_start) {
                        CssPixels::default()
                    } else {
                        margin_state.collapsed_margin_at_block_end_of(&facts)
                    };
                let metrics = self.metrics_of(sized_child);
                if metrics.padding_bottom() == CssPixels::default() && metrics.border_bottom() == CssPixels::default() {
                    margin_state.box_last_in_flow_child_margin_bottom_collapsed = true;
                    margin_bottom = CssPixels::default();
                }
                block_size = (block_size + margin_bottom).max(CssPixels::default());
            }
            return block_size;
        }

        // 2. the bottom edge of the bottom (possibly collapsed) margin of its last in-flow child, if the child's bottom margin does not collapse with the element's bottom margin
        // 3. the bottom border edge of the last in-flow child whose top margin doesn't collapse with the element's bottom margin
        if !facts.children_are_inline()
            && let Some(last_in_flow_child) = children.and_then(|children| children.last_in_flow_child)
        {
            let mut margin_state = self.margin_state_mut();
            let mut margin_bottom = if self.line_clamp_reached() {
                last_in_flow_child.margin_bottom
            } else {
                margin_state.collapsed_margin_at_block_end_of(&facts)
            };
            // https://drafts.csswg.org/css2/#collapsing-margins
            // If the top and bottom margins of an element with clearance are adjoining, its margins collapse with the
            // adjoining margins of following siblings but that resulting margin does not collapse with the bottom
            // margin of the parent block.
            // NB: So the collapsed margin stays inside this box, and starts where the margins of that child began.
            if let Some(margins_after_clearance) = last_in_flow_child.collapsed_margin_after_clearance
                && !self.line_clamp_reached()
            {
                return (last_in_flow_child.border_box_block_end - margins_after_clearance + margin_bottom)
                    .max(CssPixels::default());
            }
            let used = self.cells_laid_out_here(sized_child);
            if used.padding_bottom() == CssPixels::default() && used.border_bottom() == CssPixels::default() {
                margin_state.box_last_in_flow_child_margin_bottom_collapsed = true;
                margin_bottom = CssPixels::default();
            }
            return (last_in_flow_child.border_box_block_end + margin_bottom).max(CssPixels::default());
        }
        // NB: Where margins collapse through every in-flow child, and that collapsed margin can't collapse with this
        //     box's top margin either, it's the margin of the last of those children: Unless it collapses with this
        //     box's bottom margin as well, the box runs to its bottom edge, from the block-start content edge.
        if !facts.children_are_inline()
            && children.is_some_and(|children| !children.pending_margins_collapse_through_block_start)
        {
            let margin_bottom = self.margin_state_mut().collapsed_margin_at_block_end_of(&facts);
            let used = self.cells_laid_out_here(sized_child);
            if margin_bottom != CssPixels::default()
                && (used.padding_bottom() != CssPixels::default() || used.border_bottom() != CssPixels::default())
            {
                return margin_bottom.max(CssPixels::default());
            }
        }

        // AD-HOC: Contenteditable elements must have a minimum block size (line-height) when empty, to remain clickable
        //         and usable for text input, even though this is not specified.
        //         See: https://github.com/w3c/editing/issues/70.
        if facts.is_editing_host() && applies_editing_host_floor {
            return style.line_height();
        }
        // 4. zero, otherwise
        CssPixels::default()
    }

    fn resolve_automatic_line_clamp_block_size(&self, input: LayoutInput) -> Option<CssPixels> {
        if self.root_cells.has_definite_block_size {
            return Some(self.root_cells.content_block_size);
        }

        let style = self.style(self.run.box_);
        let sizing = self.sizing();
        if style.max_height().is_auto()
            || sizing.should_treat_max_block_size_as_none(
                self.run.box_,
                input.available_space.block_size,
                input.containing_block_constraints,
            )
        {
            return None;
        }
        let mut block_size = sizing.calculate_inner_block_size(
            sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.root_cells, self.run.pass.frame),
            input.available_space,
            style.max_height(),
            input.containing_block_constraints,
        );
        if !crate::layout::sizing_context::is_plain_auto(style.min_height()) {
            block_size = block_size.max(sizing.calculate_inner_block_size(
                sizing_context::SizedBox::of_own_metrics(self.run.box_, &self.root_cells, self.run.pass.frame),
                input.available_space,
                style.min_height(),
                input.containing_block_constraints,
            ));
        }
        Some(block_size)
    }

    fn automatic_line_clamp_max_lines(&self) -> Option<usize> {
        // https://drafts.csswg.org/css-overflow-4/#line-clamp-containers
        // The auto clamp point will be set to the last possible clamp point such that, for it and all previous
        // possible clamp points, the line-clamp container's automatic block size is not greater than the block size
        // the box would have if its automatic block size were infinite.
        let automatic_block_size = self.automatic_line_clamp_block_size.get()?;
        if self.automatic_content_block_size() <= automatic_block_size {
            return None;
        }
        self.automatic_line_clamp_max_lines
            .get()
            .or_else(|| (self.line_clamp_line_count.get() == 0).then_some(0))
    }

    fn automatic_content_block_size(&self) -> CssPixels {
        self.block_size_of_contents(self.run.fragmentainer.is_none())
    }

    fn block_size_of_contents(&self, honors_size_containment: bool) -> CssPixels {
        if let Some(block_size) = self.multicol_automatic_content_block_size.get() {
            return block_size;
        }
        let line_clamp_reached = self.line_clamp_reached();
        let block_size = automatic_block_size_for_bfc_root(
            self.root_lines.borrow().last_line(),
            self.run.pass,
            self.run.box_,
            &self.root_flow_children.borrow(),
            honors_size_containment,
            (!line_clamp_reached)
                .then_some(self.lowest_floating_descendant_bottom_margin_edge.get())
                .flatten(),
            (!line_clamp_reached)
                .then_some(self.trailing_collapsed_margin.get())
                .flatten(),
        );
        if self.run.fragmentainer.is_some() {
            return block_size;
        }
        floor_list_item_automatic_block_size_by_marker_line_height(self.run.pass, self.run.box_, block_size).max(
            self.outside_marker_line_box_block_size_of_root
                .get()
                .unwrap_or_default(),
        )
    }

    fn line_clamp_subtree_contains_line(&self, node: Node) -> bool {
        let facts = self.facts(node);
        if facts.is_text_node() {
            return !self.run.pass.text_content(node).untransformed_text_is_ascii_whitespace;
        }
        if facts.is_atomic_inline() || (facts.is_anonymous() && facts.children_are_inline()) {
            return true;
        }
        if facts.has_dom_node()
            && (facts.is_floating()
                || facts.is_absolutely_positioned()
                || facts.uses_button_layout()
                || self.style(node).own_style_establishes_block_formatting_context()
                || !self.style(node).display().is_flow_inside())
        {
            return false;
        }
        self.children(node)
            .any(|child| self.line_clamp_subtree_contains_line(child))
    }

    fn line_clamp_has_future_content(&self, anchor: Node) -> Option<bool> {
        let mut node = anchor;
        let mut has_intervening_in_flow_box = false;
        while node != self.run.box_ {
            let mut sibling = self.next_sibling(node);
            while !sibling.is_invalid() {
                let facts = self.facts(sibling);
                if !facts.is_absolutely_positioned() && self.floats.borrow().iter().all(|float| float.box_ != sibling) {
                    if self.line_clamp_subtree_contains_line(sibling) {
                        return Some(!has_intervening_in_flow_box);
                    }
                    if facts.is_flow_layout_participant() {
                        has_intervening_in_flow_box = true;
                    }
                }
                sibling = self.next_sibling(sibling);
            }
            node = self.run.pass.parent(node);
        }
        has_intervening_in_flow_box.then_some(true)
    }
}

pub(crate) fn is_line_clamp_container(pass: &LayoutPass<'_>, node: Node) -> bool {
    let style = StyleValues::for_node(pass, node);
    let computed_continue = style.continue_();
    // https://drafts.csswg.org/css-overflow-4/#continue
    // If the box is a block container, then it must establish an independent formatting context that also becomes
    // a line-clamp container.
    // https://drafts.csswg.org/css-overflow-4/#webkit-line-clamp
    // The -webkit-legacy value behaves identically to collapse, except that it only takes effect if the specified
    // value of the display property is -webkit-box or -webkit-inline-box and the value of the -webkit-box-orient
    // property is vertical.
    (computed_continue == continue_value::COLLAPSE
        || (computed_continue == continue_value::_WEBKIT_LEGACY
            && style.display_before_box_type_transformation().is_webkit_box_inside()
            && style.webkit_box_orient() == webkit_box_orient::VERTICAL))
        && !NodeFacts::new(pass, node).lays_out_in_columns()
}

pub(crate) fn is_column_spanner(pass: &LayoutPass<'_>, node: Node) -> bool {
    let facts = NodeFacts::new(pass, node);
    facts.is_flow_layout_participant()
        && !facts.is_floating()
        && facts.display().is_block_outside()
        && StyleValues::for_node(pass, node).column_span() == column_span::ALL
}

pub(crate) fn box_avoids_floats_because_it_establishes_formatting_context(pass: &LayoutPass<'_>, node: Node) -> bool {
    // https://drafts.csswg.org/css2/#floats
    // The border box of a table, a block-level replaced element, or an element in the normal flow that establishes
    // a new block formatting context (such as an element with 'overflow' other than 'visible') must not overlap the
    // margin box of any floats in the same block formatting context as the element itself. If necessary,
    // implementations should clear the said element by placing it below any preceding floats, but may place it
    // adjacent to such floats if there is sufficient space. They may even make the border box of said element
    // narrower than defined by section 10.3.3. CSS2 does not define when a UA may put said element next to the
    // float or by how much said element may become narrower.

    // https://drafts.csswg.org/css-flexbox/#flex-containers
    // A flex container establishes a new flex formatting context for its contents. This is the same as establishing
    // a block formatting context, except that flex layout is used instead of block layout. For example, floats do
    // not intrude into the flex container, and the flex container’s margins do not collapse with the margins of its
    // contents.

    // https://drafts.csswg.org/css-grid/#grid-containers
    // A grid container that is not a subgrid establishes an independent grid formatting context for its contents.
    // This is the same as establishing an independent block formatting context, except that grid layout is used
    // instead of block layout: floats do not intrude into the grid container, and the grid container’s margins do
    // not collapse with the margins of its contents.
    let facts = NodeFacts::new(pass, node);
    facts.is_replaced_box()
        || matches!(
            formatting_context::formatting_context_type_created_by_box(facts),
            Some(
                formatting_context::FormattingContextType::Block
                    | formatting_context::FormattingContextType::Flex
                    | formatting_context::FormattingContextType::Grid
                    | formatting_context::FormattingContextType::Math
            )
        )
}

fn table_box_of_wrapper(pass: LayoutPass<'_>, wrapper: Node) -> Node {
    for child in pass.children(wrapper) {
        if NodeFacts::new(&pass, child).is_box() && StyleValues::for_node(&pass, child).display().is_table_inside() {
            return child;
        }
    }
    unreachable!("a table wrapper contains its table box")
}

// Flow-ordered children of a table wrapper's block formatting context: top captions in document
// order, then the table box, then bottom captions in document order. Captions are tree children
// of the table box; absolutely positioned captions are out of flow and are registered by
// register_table_abspos_descendants instead.
pub(crate) fn table_wrapper_flow_children(pass: LayoutPass<'_>, wrapper: Node) -> Vec<Node> {
    let table_box = table_box_of_wrapper(pass, wrapper);
    let mut flow_children = Vec::new();
    let mut bottom_captions = Vec::new();
    for child in pass.children(table_box) {
        let facts = NodeFacts::new(&pass, child);
        if facts.is_box() && facts.is_table_caption() && !facts.is_absolutely_positioned() {
            if StyleValues::for_node(&pass, child).caption_side() == caption_side::TOP {
                flow_children.push(child);
            } else {
                bottom_captions.push(child);
            }
        }
    }
    flow_children.push(table_box);
    flow_children.extend(bottom_captions);
    flow_children
}

/// Whether margins can collapse through `node` as far as the box itself goes, before its children are considered, where
/// `introduced_clearance` says if placing it introduced clearance. The block size of its border box is read only where
/// nothing else keeps margins from collapsing through it.
pub(crate) fn margins_can_collapse_through_box_itself(
    facts: NodeFacts<'_>,
    introduced_clearance: bool,
    border_box_block_size: impl FnOnce() -> CssPixels,
) -> bool {
    // https://drafts.csswg.org/css2/#adjoining-margins
    // Two margins are adjoining if and only if:
    // - both belong to in-flow block-level boxes that participate in the same block formatting context
    //   NB: Yes, we're dealing with one and the same box here.

    // - no line boxes, no clearance, no padding and no border separate them (Note that certain zero-height line boxes
    //   (see 9.4.2) are ignored for this purpose.)
    // NB: Border and padding are handled further down. A box with clear introduces clearance only where there's a float
    //     for it to clear; otherwise clear has no effect, and margins collapse through it like through any other box.
    if introduced_clearance {
        return false;
    }
    // - both belong to vertically-adjacent box edges, i.e. form one of the following pairs:
    //   - top and bottom margins of a box that does not establish a new block formatting context and that has zero
    //     computed 'min-height', zero or 'auto' computed 'height', and no in-flow children
    if facts.creates_block_formatting_context() {
        return false;
    }
    // https://drafts.csswg.org/css-display-3/#independent-formatting-context
    // NOTE: [..] margins do not collapse across formatting context boundaries.
    if formatting_context::formatting_context_type_created_by_box(facts).is_some() {
        return false;
    }
    // NB: This should take care of the height and min-height constraints.
    //     ( also see https://github.com/w3c/csswg-drafts/pull/13699#issuecomment-4103045370 for spec ambiguity )
    // https://drafts.csswg.org/css-sizing-4/#aspect-ratio-margin-collapse
    // FIXME: For the purpose of margin collapsing (CSS 2 §8.3.1 Collapsing margins), if the block axis is the
    //        ratio-dependent axis, it is not considered to have a computed block-size of auto.
    border_box_block_size() == CssPixels::default()
}

// https://www.w3.org/TR/CSS22/visudet.html#root-height
pub(crate) fn automatic_block_size_for_bfc_root(
    root_last_line: Option<inline_content::LineRecord>,
    pass: LayoutPass<'_>,
    root: Node,
    flow_children: &[RootFlowChild],
    honors_size_containment: bool,
    lowest_floating_descendant_bottom_margin_edge: Option<CssPixels>,
    trailing_collapsed_margin: Option<(Option<usize>, CssPixels)>,
) -> CssPixels {
    let facts = NodeFacts::new(&pass, root);
    // https://drafts.csswg.org/css-contain-2/#containment-size
    // A size-contained box is sized as if it had no contents.
    if honors_size_containment && facts.node_has_size_containment() {
        return CssPixels::default();
    }
    let mut bottom = None;
    if facts.children_are_inline() {
        // If it only has inline-level children, the block size is the distance between
        // the top content edge and the bottom of the bottommost line box.
        if let Some(last_line) = root_last_line {
            bottom = Some(last_line.physical_vertical_end());
            // A trailing interrupting block's bottom margin cannot collapse out of a BFC root,
            // so it contributes to the root's automatic block size. The line box bottom excludes it.
            if last_line.has_block_level_box {
                bottom = Some((bottom.unwrap() + last_line.block_level_box_block_end_margin).max(CssPixels::default()));
            }
        }
    } else {
        // If it has block-level children, the block size is the distance between
        // the top margin-edge of the topmost block-level child box
        // and the bottom margin-edge of the bottommost block-level child box.
        // NOTE: The top margin edge of the topmost block-level child box is the same as the top content edge of the root box.
        // NB: Captions flow in a table wrapper's formatting context while remaining tree children of the table box, so
        //     the flow children of a wrapper are its captions and its table box.
        let participates = |child: &RootFlowChild| {
            let child_facts = NodeFacts::new(&pass, child.node);
            child_facts.is_flow_layout_participant() && !child_facts.is_floating()
        };
        // AD-HOC: The spec ends the root at "the bottom margin-edge of the bottommost block-level child box". The
        //         root ends at the bottom margin edge of its last in-flow child instead, which is where its flow
        //         ends — and what pages are written to: A negative margin that pulls the last child up, over the
        //         child before it, pulls the end of the root up with it, and the child before it overflows the root.
        // https://drafts.csswg.org/css2/#collapsing-margins
        // NB: The margins of a box that margins collapse through collapse with those of the boxes around it, so the
        //     box reaches no further than the collapsed margin they all end with, which the box before it accounts
        //     for, or the run's start where there's no such box.
        let last_child =
            flow_children.iter().enumerate().rev().find(|(_, child)| {
                participates(child) && !child.is_invisible_for_line_clamp && !child.collapses_through
            });
        if let Some((index, child)) = last_child {
            // Margins cannot collapse out of a BFC root: below the last real in-flow
            // child, the run's trailing collapsed margin (which folds in any trailing
            // collapse-through siblings) replaces that child's own bottom margin.
            let margin_bottom = match trailing_collapsed_margin {
                Some((Some(index_of_last_real_child), aggregate)) if index_of_last_real_child == index => aggregate,
                _ => child.margin_bottom,
            };
            // NB: The margins that collapse through a box with clearance start before the box, past the clearance.
            bottom = Some(
                child.border_box_block_end - child.collapsed_margin_after_clearance.unwrap_or_default() + margin_bottom,
            );
        }
        // Where margins collapse through every in-flow child, their collapsed margin starts at the top content edge.
        if let Some((None, aggregate)) = trailing_collapsed_margin {
            bottom = Some(bottom.map_or(aggregate, |value| value.max(aggregate)));
        }
    }
    // In addition, if the element has any floating descendants
    // whose bottom margin edge is below the element's bottom content edge,
    // then the block size is increased to include those edges.
    if let Some(lowest) = lowest_floating_descendant_bottom_margin_edge {
        bottom = Some(bottom.map_or(lowest, |value| value.max(lowest)));
    }
    bottom.unwrap_or_default().max(CssPixels::default())
}

/// The automatic block size a block formatting context gives a box with a formatting context of its own ahead of the
/// box's run, while none of the box's contents are laid out.
pub(crate) fn automatic_block_size_of_independent_root_ahead_of_its_contents(
    sizing: &sizing_context::SizingContext<'_, '_>,
    sized: sizing_context::SizedBox<'_>,
    available_space: AvailableSpace,
    constraints: ContainingBlockConstraints,
) -> CssPixels {
    let node = sized.node;
    let pass = *sizing.pass();
    let facts = NodeFacts::new(&pass, node);
    let style = StyleValues::for_node(&pass, node);
    let display = style.display();
    let automatic_content_block_size = if facts.node_has_size_containment() {
        if style.contain_intrinsic_height_has_length() {
            CssPixels::nearest_value_for(style.contain_intrinsic_height_px())
        } else {
            CssPixels::default()
        }
    } else if facts.creates_block_formatting_context()
        || display.is_flex_inside()
        || display.is_grid_inside()
        || display.is_table_inside()
    {
        formatting_context::independent_root_automatic_block_size(sizing, sized, available_space, constraints, None)
    } else if facts.is_editing_host() {
        style.line_height()
    } else {
        CssPixels::default()
    };
    floor_list_item_automatic_block_size_by_marker_line_height(pass, node, automatic_content_block_size)
}

pub(crate) fn floor_list_item_automatic_block_size_by_marker_line_height(
    pass: LayoutPass<'_>,
    node: Node,
    automatic_content_block_size: CssPixels,
) -> CssPixels {
    let facts = NodeFacts::new(&pass, node);
    if !facts.is_list_item_box() {
        return automatic_content_block_size;
    }
    let marker = facts.list_item_marker();
    if marker.is_invalid() {
        return automatic_content_block_size;
    }
    automatic_content_block_size.max(StyleValues::for_node(&pass, marker).line_height())
}

/// The inline layout of the table box inside `child` that `kept` holds for the run of `child`, which stays kept for
/// another child.
pub(crate) fn take_table_inline_layout_kept_for(
    kept: &Cell<Option<(Node, std::sync::Arc<table_formatting_context::TableInlineLayout>)>>,
    child: Node,
) -> Option<std::sync::Arc<table_formatting_context::TableInlineLayout>> {
    let (kept_for, layout) = kept.take()?;
    if kept_for != child {
        kept.set(Some((kept_for, layout)));
        return None;
    }
    Some(layout)
}

/// What a block container does with a child ahead of the walk over its children.
enum ChildAheadPlan {
    /// The child is laid out on another thread.
    Job(ChildJobAhead),
    /// The walk reuses the layout that is stored for the child, so there is nothing to do ahead.
    ReusesStoredLayout,
    /// The child is not one that can be laid out ahead.
    NotEligible,
}
