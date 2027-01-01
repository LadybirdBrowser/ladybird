/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::in_flow_block_cache::FlowMemoFlags;
use super::*;
use smallvec::{SmallVec, smallvec};

const MAXIMUM_BALANCING_ROUNDS: usize = 16;
const MAXIMUM_EARLY_BREAK_ATTEMPTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FragmentationStep {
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
    collapses_through: bool,
    is_invisible_for_line_clamp: bool,
    has_unbreakable_lines: bool,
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

struct IndependentBlockLayout {
    layout: formatting_context::ChildLayout,
    pre_run_table_border_box: Option<(CssPixels, CssPixels)>,
    broken_inside: Option<BrokenInside>,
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

/// What a block container hands to its children before any adjustment for an individual child.
/// The sizing directives and participation are the same for every child at this point.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ChildSpace {
    available_space: AvailableSpace,
    pub(super) constraints: ContainingBlockConstraints,
}

impl ChildSpace {
    fn layout_input(self) -> LayoutInput {
        LayoutInput::new(
            self.available_space,
            self.constraints,
            ParticipationInParentFormattingContext::BlockLevel,
        )
    }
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
    /// The baselines the box gives its container, from the block-start edge of its content box, where this flow placed
    /// the box and worked them out.
    baselines_given_from_content_top: Option<DerivedBaselines>,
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
            baselines_given_from_content_top: None,
            fragment_facts,
            content_offset: None,
            margin_box_block_end: None,
            collapsed_margin_after_clearance: None,
            deferred_legend: None,
        }
    }
}

/// Which axes the flow can size directly from the available space or the contents.
/// A child with an independent formatting context sizes both axes in the usual way.
#[derive(Default)]
struct InFlowBlockSizing {
    auto_width_basis: Option<CssPixels>,
    sizes_to_contents: bool,
}

/// What a flow settled about a block-level box before laying it out.
#[derive(Default)]
struct BlockLevelBoxLayoutPrelude {
    sizing: InFlowBlockSizing,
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
    /// The block start of the border box in the flow root, where the box has its position.
    border_box_block_start_in_root: Option<CssPixels>,
    has_unbreakable_lines: bool,
    broken_inside: Option<BrokenInside>,
    fragment_facts: run_state::FragmentFactsDecidedByParent,
    /// Whether placing the box introduced clearance.
    introduced_clearance: bool,
    /// See [`BlockLevelBoxLayoutPrelude::margins_after_clearance`].
    margins_after_clearance: Option<CollapsedMargins>,
}

/// The floats and margins of a block formatting context before finding where lines break changes them.
pub(crate) struct StateBeforeFindingLineBreaks {
    float_count: usize,
    bands: FloatBands,
    line_bands: FloatBands,
    shaped_floats: SmallVec<[usize; 2]>,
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
    facts: &'sized NodeFacts<'sized>,
    sized_in: SizedIn<'sized>,
}

#[derive(Clone, Copy)]
enum SizedIn<'sized> {
    LaidOutHere(&'sized Cell<used_values::RootInputCells>),
    CellsAheadOfItsRun(&'sized Cell<used_values::RootInputCells>),
}

impl<'sized> ChildSizedHere<'sized> {
    /// The box, laid out in `cells`, which its layout owns.
    pub(crate) fn laid_out_in(
        facts: &'sized NodeFacts<'sized>,
        cells: &'sized Cell<used_values::RootInputCells>,
    ) -> Self {
        Self {
            facts,
            sized_in: SizedIn::LaidOutHere(cells),
        }
    }

    /// The box, a child sized in `cells` ahead of its layout, which takes them.
    pub(crate) fn ahead_of_its_run(
        facts: &'sized NodeFacts<'sized>,
        cells: &'sized Cell<used_values::RootInputCells>,
    ) -> Self {
        Self {
            facts,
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
    pub(crate) lines: used_values::LineDataState,
    /// The break token of the container, where the fragmentainer stopped while its children were laid out.
    pub(crate) fragmentainer_stop_token: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    /// Whether the lines of the container are kept together in one fragmentainer.
    pub(crate) lines_are_unbreakable: bool,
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

impl ChildrenSummary {
    fn has_in_flow_content_edge(&self) -> bool {
        self.lines.last_line().is_some() || self.last_in_flow_child.is_some()
    }

    fn has_unbreakable_lines(&self) -> bool {
        self.lines_are_unbreakable && self.lines.last_line().is_some()
    }

    /// The block end of the content of the container: of its last line, or of the lowest child placed in it.
    fn block_end_of_content(&self) -> CssPixels {
        match self.lines.last_line() {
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

pub(super) struct FragmentationState {
    container_content_box_block_start_in_root: CssPixels,
    /// The break token of the container, once the fragmentainer stops inside it.
    pub(super) container_stop_token: Option<std::rc::Rc<fragmentation::BlockBreakToken>>,
    pub(super) resume: Option<fragmentation::BlockResume>,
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

    /// How much further up from its box, at most, a read of floats after these margins starts after the margins `now`
    /// instead. The margins of the box itself, which join them below that read, can only make it less.
    pub(super) fn rise_of_reads_above_box(self, now: Self) -> CssPixels {
        let positive = |margins: Self| margins.largest_positive.max(margins.largest_quirky);
        (positive(self) - positive(now)).max(CssPixels::default())
            + (self.most_negative - now.most_negative).max(CssPixels::default())
    }

    /// The collapsed margin of these margins, leaving out the quirky ones.
    fn collapsed_margin_without_quirky_margins(self) -> CssPixels {
        self.largest_positive + self.most_negative
    }
}

/// The margins that collapse into the block-start margin of a block container while its contents are laid out, until
/// content of the container closes the group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

/// A flow always has the margin state of its innermost block container. It only needs a stack for the
/// containers whose contents it entered on the way there.
struct FlowMargins {
    innermost: BlockMarginState,
    enclosing: Vec<BlockMarginState>,
}

impl FlowMargins {
    fn iter_from_innermost(&self) -> impl Iterator<Item = &BlockMarginState> {
        std::iter::once(&self.innermost).chain(self.enclosing.iter().rev())
    }
}

/// Collapses the block-start margin of a reused child whose contents left `margins_left_by_contents` with the margins in
/// `margin_state`, as laying the child out does where it is not floated and margins do not collapse through it, and
/// returns what separates its border box from the flow position.
fn collapse_block_start_margin_of_reused_child(
    margin_state: &mut BlockMarginState,
    sizes: &BlockAxisSizes,
    margin_top_is_quirky: bool,
    margins_left_by_contents: Option<&mut BlockMarginState>,
) -> CssPixels {
    margin_state.add_margin_of_box(sizes.margin_top, margin_top_is_quirky);
    margin_state.update_open_top_margin_group();
    let Some(margins_left_by_contents) = margins_left_by_contents else {
        // The block end resets the margins, so only the distance to the block start matters.
        return margin_state.pending_margin_for_next_box();
    };
    if sizes.border_top > CssPixels::default() || sizes.padding_top > CssPixels::default() {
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
        margin_state.block_start_margin_collapsing(group)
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

    /// These margins as a memo keeps them, where no quirky margin is among them: the largest positive and the most
    /// negative of the margins since the last reset and of those of the top margin group, and flags for the rest.
    pub(super) fn compact(&self) -> Option<([CssPixels; 4], FlowMemoFlags)> {
        let group = self.top_margin_group.unwrap_or_default();
        // The only fields omitted by the compact representation are the two
        // quirky margins. Avoid unpacking all the flags to check them.
        if self.margins_since_reset.largest_quirky != CssPixels::default()
            || group.margins.largest_quirky != CssPixels::default()
        {
            return None;
        }
        let margins = [
            self.margins_since_reset.largest_positive,
            self.margins_since_reset.most_negative,
            group.margins.largest_positive,
            group.margins.most_negative,
        ];
        let flags = FlowMemoFlags::of(&[
            (
                FlowMemoFlags::MARGINS_CONTINUE_ENCLOSING,
                self.continues_enclosing_margins,
            ),
            (FlowMemoFlags::MARGINS_HAVE_TOP_GROUP, self.top_margin_group.is_some()),
            (FlowMemoFlags::TOP_GROUP_JOINS_ENCLOSING, group.joins_enclosing_group),
            (FlowMemoFlags::TOP_GROUP_OPEN, group.open),
            (FlowMemoFlags::TOP_GROUP_PINNED_BY_CLEARANCE, group.pinned_by_clearance),
            (
                FlowMemoFlags::LAST_CHILD_MARGIN_BOTTOM_COLLAPSED,
                self.box_last_in_flow_child_margin_bottom_collapsed,
            ),
            (FlowMemoFlags::MARGINS_IGNORE_QUIRKY, self.ignores_quirky_margins),
        ]);
        // NB: Only a state that reads back the same is kept compact.
        debug_assert_eq!(Self::of_compact(self.block_container, margins, flags), *self);
        Some((margins, flags))
    }

    /// The margins of the contents of `block_container` that a memo keeps compact as `margins` and `flags`.
    pub(super) fn of_compact(block_container: Node, margins: [CssPixels; 4], flags: FlowMemoFlags) -> Self {
        let [
            since_reset_positive,
            since_reset_negative,
            group_positive,
            group_negative,
        ] = margins;
        Self {
            block_container,
            margins_since_reset: CollapsedMargins {
                largest_positive: since_reset_positive,
                most_negative: since_reset_negative,
                largest_quirky: CssPixels::default(),
            },
            continues_enclosing_margins: flags.holds(FlowMemoFlags::MARGINS_CONTINUE_ENCLOSING),
            top_margin_group: flags
                .holds(FlowMemoFlags::MARGINS_HAVE_TOP_GROUP)
                .then(|| TopMarginGroup {
                    joins_enclosing_group: flags.holds(FlowMemoFlags::TOP_GROUP_JOINS_ENCLOSING),
                    margins: CollapsedMargins {
                        largest_positive: group_positive,
                        most_negative: group_negative,
                        largest_quirky: CssPixels::default(),
                    },
                    open: flags.holds(FlowMemoFlags::TOP_GROUP_OPEN),
                    pinned_by_clearance: flags.holds(FlowMemoFlags::TOP_GROUP_PINNED_BY_CLEARANCE),
                }),
            box_last_in_flow_child_margin_bottom_collapsed: flags
                .holds(FlowMemoFlags::LAST_CHILD_MARGIN_BOTTOM_COLLAPSED),
            ignores_quirky_margins: flags.holds(FlowMemoFlags::MARGINS_IGNORE_QUIRKY),
        }
    }

    pub(super) fn joining_no_enclosing_group(&self) -> Self {
        let mut contents = self.clone();
        if let Some(group) = contents.top_margin_group.as_mut() {
            group.joins_enclosing_group = false;
        }
        contents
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

/// What keeping a memo of the layout of an in-flow child needs of the flow before the child.
struct MemoToKeep {
    key: in_flow_block_cache::InFlowBlockKey,
    validity: fc_run_cache::FcRunCacheValidity,
    notes_before_child: (u64, u64),
    float_reads_before_child: FloatReads,
    float_count_before_child: usize,
    margins_before_box: CollapsedMargins,
    in_open_top_margin_group: bool,
    containing_block_position_in_root: FfiCssPixelPoint,
    lowest_column_content_block_end_before_child: Option<CssPixels>,
}

/// What a table cell with a length height has its children resolve percentages against while its row is measured.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct TableCellBasis {
    basis_of_replaced_boxes: CssPixels,
    cell_has_definite_block_size: bool,
}

/// The stamp of the key of the walk of `container` over its children, which their kept layouts are stored under.
#[derive(Clone, Copy)]
struct ChildrenStamp {
    container: Node,
    stamp: u32,
    lays_out_content_against_its_own_block_size: bool,
}

/// A layout of a child that no box committed yet: the memo, the cells and the baselines of the contents it left.
#[derive(Clone)]
pub(super) struct KeptLayout {
    pub(super) memo: in_flow_block_cache::FlowMemo,
    pub(super) cells: used_values::RootInputCells,
    pub(super) baselines: DerivedBaselines,
}

/// A child of a walk with a kept layout, which the walk places instead of laying it out where that layout stands.
struct CleanFlowChild<'a> {
    memo: &'a in_flow_block_cache::FlowMemo,
    /// The fragment and the placement the box committed it with, or none where no box committed it yet: a layout made
    /// ahead of the walk, or kept by a column from the pass that measured the contents of its multicol container.
    committed: Option<&'a fragment_tree::FragmentLink>,
    inline_size_if_laid_out_ahead: Option<CssPixels>,
    sizes: BlockAxisSizes,
}

/// The block-axis sizes of a box in the frame of its flow, as its committed link or a layout made elsewhere has them.
///
/// OPTIMIZATION: Placing a clean child reads only these, which are cheaper to take from its link than all its cells.
struct BlockAxisSizes {
    margin_top: CssPixels,
    margin_bottom: CssPixels,
    border_top: CssPixels,
    padding_top: CssPixels,
    content_block_size: CssPixels,
    border_box_bottom: CssPixels,
}

impl BlockAxisSizes {
    fn of_cells(cells: &used_values::RootInputCells) -> Self {
        Self {
            margin_top: cells.margin_top(),
            margin_bottom: cells.margin_bottom(),
            border_top: cells.border_top(),
            padding_top: cells.padding_top(),
            content_block_size: cells.content_block_size(),
            border_box_bottom: cells.border_box_bottom(false),
        }
    }

    fn of_link(link: &fragment_tree::FragmentLink, frame: geometry::Frame) -> Self {
        let sides = link.fragment.sides.in_frame(geometry::Frame::PHYSICAL, frame);
        let margins = link.placement.margins().in_frame(geometry::Frame::PHYSICAL, frame);
        Self {
            margin_top: margins.top,
            margin_bottom: margins.bottom,
            border_top: sides.border.top,
            padding_top: sides.padding.top,
            content_block_size: sides.content_size.height,
            border_box_bottom: sides.border.bottom + sides.padding.bottom,
        }
    }

    fn border_box_top(&self) -> CssPixels {
        self.border_top + self.padding_top
    }
}

/// What a block container takes from a child it laid out or placed again into the summary of its children.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ChildFold {
    is_placed: bool,
    border_box_block_end: CssPixels,
    margin_bottom: CssPixels,
    collapses_through: bool,
    is_invisible_for_line_clamp: bool,
    collapsed_margin_after_clearance: Option<CssPixels>,
    is_in_flow: bool,
    is_list_item_marker: bool,
    gives_container_baselines: bool,
    /// The baselines the child gives its container, relative to the container's content box.
    baselines_in_containing_block: DerivedBaselines,
}

/// Where placing a clean child again put it: what the walk folds in, and what a check compares with laying the child out.
struct PlacementOfCleanChild {
    /// The fragment placed anew, where no box committed it yet.
    placed: Option<fragment_tree::PlacedFragment>,
    content_offset: FfiCssPixelPoint,
    fold: ChildFold,
}

/// What placing a child from its kept layout changes of the flow, so that a check can take the placement back and
/// compare what it left with what laying the child out leaves.
struct FlowState {
    flow_position: CssPixels,
    margin_state: BlockMarginState,
    outside_marker_line: Option<OutsideMarkerLine>,
    float_count: usize,
    float_reads: FloatReads,
    percentage_block_size_dependencies: run_state::PercentageBlockSizeDependenciesSoFar,
    /// How many lines the layout trace held, so that the check leaves none of the placement and the layout.
    trace_line_count: Option<usize>,
}

/// A clean child the walk placed from its kept layout and then lays out and places again, and what the placement left
/// of the flow and the run, which the check compares with what laying the child out leaves.
struct CleanChildToCheck {
    memo: in_flow_block_cache::FlowMemo,
    placed: PlacementOfCleanChild,
    link: Option<fragment_tree::PendingLink>,
    after: FlowState,
    float_count_before: usize,
    trace_line_count_before: Option<usize>,
    floats_placed: Vec<FloatingBox>,
    /// The memos the placement left, which the check puts back after the layout kept its own, where they are not
    /// those the layout leaves.
    memos_left: Option<in_flow_block_cache::KeptMemos>,
}

/// What laying out a child ahead of the walk over its siblings leaves of the child, which that walk places.
struct OutcomeOfChildLaidOutAhead {
    float_count_before_box: usize,
    geometry: fragment_tree::FragmentGeometry,
    cells: used_values::RootInputCells,
    content_offset: FfiCssPixelPoint,
    baselines: DerivedBaselines,
    margins_left_by_contents: BlockMarginState,
    depends_on_percentage_block_size: bool,
    outgoing_outside_marker_line: Option<OutsideMarkerLine>,
}

/// Inputs that all in-flow children laid out ahead of the same walk read.
struct InFlowSiblings {
    run_root: Node,
    root_cells: used_values::RootInputCells,
    block_container: BlockContainer,
    containing_block_inline_position_in_root: CssPixels,
    treat_block_axis_percentage_insets_as_auto_beyond_root: bool,
}

struct InFlowChildJob {
    child: Node,
    margins_before_box: CollapsedMargins,
    input: LayoutInput,
    key: in_flow_block_cache::InFlowBlockKey,
    validity: fc_run_cache::FcRunCacheValidity,
}

/// The layout of an in-flow child before placing it in the walk over its siblings.
struct UncommittedChildLayout {
    node: Node,
    kept: KeptLayout,
    root: fragment_tree::RunRootFragment,
    host_findings: Option<Box<run_state::HostFindings>>,
}

/// The children laid out ahead of one walk. Both fork selection and the collection of results keep sibling
/// order, even when jobs run in reverse. The walk can only reach the first remaining result next.
#[derive(Default)]
struct ChildrenLaidOutAhead {
    tasks: std::vec::IntoIter<Option<UncommittedChildLayout>>,
}

impl ChildrenLaidOutAhead {
    fn has_layout_for(&self, child: Node) -> bool {
        self.tasks
            .as_slice()
            .first()
            .and_then(Option::as_ref)
            .is_some_and(|layout| layout.node == child)
    }

    fn take_layout_for(&mut self, child: Node) -> Option<UncommittedChildLayout> {
        if self.has_layout_for(child) {
            self.tasks.next()?
        } else {
            None
        }
    }
}

/// A child to lay out ahead of the walk over its siblings.
enum ChildJobAhead {
    /// A float or a block-level box with a formatting context of its own, whose run goes in the run cache.
    Run(formatting_context::ChildRunShape),
    InFlow(InFlowChildJob),
}

impl ChildJobAhead {
    /// An in-flow job does not start further in-flow jobs. If one large subtree
    /// leaves too little other work for a fork, look for parallelism inside it.
    fn should_fork_inside_child(pass: &LayoutPass<'_>, jobs: &[Self]) -> bool {
        const MINIMUM_SIBLING_WORK: usize = parallel_layout::MINIMUM_BOXES_FORKED_ONTO_STYLE_LAYOUT_THREADS;
        const LARGE_SUBTREE: usize = 8 * MINIMUM_SIBLING_WORK;

        if jobs.len() < 2 || jobs.len() > MINIMUM_SIBLING_WORK || parallel_layout::forces_forks(pass) {
            return false;
        }
        let mut found_large_child = false;
        let mut sibling_work = 0;
        for job in jobs {
            let could_be_large_child = !found_large_child && matches!(job, Self::InFlow(_));
            let limit = if could_be_large_child {
                LARGE_SUBTREE
            } else {
                MINIMUM_SIBLING_WORK
            };
            let work = parallel_layout::work_in_subtree_up_to(pass.arena(), job.child(), limit);
            if work == LARGE_SUBTREE {
                found_large_child = true;
            } else {
                sibling_work += work;
                if sibling_work >= MINIMUM_SIBLING_WORK {
                    return false;
                }
            }
        }
        found_large_child
    }

    /// Only overlap placement with a run large enough to keep a worker busy
    /// after the other jobs finish, with enough earlier siblings to place.
    fn sibling_to_overlap_with_placement(pass: &LayoutPass<'_>, jobs: &[Self]) -> Option<usize> {
        const MINIMUM_EARLIER_JOBS: usize = 16;
        const MINIMUM_WORK: usize = 2048;

        let forced = parallel_layout::forces_forks(pass);
        let earlier = if forced { 1 } else { MINIMUM_EARLIER_JOBS };
        jobs.iter().enumerate().skip(earlier).find_map(|(index, job)| {
            let Self::Run(shape) = job else { return None };
            (forced || parallel_layout::work_in_subtree_up_to(pass.arena(), shape.node, MINIMUM_WORK) == MINIMUM_WORK)
                .then_some(index)
        })
    }

    fn child(&self) -> Node {
        match self {
            Self::Run(shape) => shape.node,
            Self::InFlow(job) => job.child,
        }
    }

    fn lay_out(self, pass: LayoutPass<'_>, siblings: &InFlowSiblings) -> Option<UncommittedChildLayout> {
        match self {
            Self::Run(shape) => {
                formatting_context::lay_out_shape_for_its_result(pass, shape);
                None
            }
            Self::InFlow(job) => lay_out_in_flow_child_ahead(pass, siblings, job),
        }
    }
}

/// Lays out an in-flow child in a flow of its own with no floats, at its true inline position and the block position
/// zero, and leaves it unplaced.
fn lay_out_in_flow_child_ahead(
    pass: LayoutPass<'_>,
    siblings: &InFlowSiblings,
    job: InFlowChildJob,
) -> Option<UncommittedChildLayout> {
    let InFlowSiblings {
        run_root,
        root_cells,
        block_container,
        containing_block_inline_position_in_root,
        treat_block_axis_percentage_insets_as_auto_beyond_root,
    } = *siblings;
    let InFlowChildJob {
        child,
        margins_before_box,
        input,
        key,
        validity,
    } = job;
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
            // An in-flow job can lose all its work, e.g. if the box turns out to have zero
            // height. Starting more such jobs inside it and again when retrying it in order
            // can double the work at each level of nesting.
            flow.can_start_in_flow_jobs.set(false);
            flow.block_offset_of_current_block_container
                .set(Some(CssPixels::default()));
            let containing_block_position_in_root = FfiCssPixelPoint {
                x: containing_block_inline_position_in_root,
                y: CssPixels::default(),
            };
            flow.margin_state_mut().margins_since_reset = margins_before_box;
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
            if outcome.cells.border_box_block_size(false) == CssPixels::default() {
                return None;
            }
            // OPTIMIZATION: The child has its final sizes and box sides here, so the absolutely positioned boxes it contains
            //               are laid out with it, rather than one after the other in the walk that places it.
            formatting_context::lay_out_abspos_contained_by_run_root(&run, outcome.cells, run.pass.frame, None);
            if !fragments.hands_everything_to_the_placement_of_its_root(&run.pass) {
                return None;
            }
            let float_reads = flow.float_reads.get();
            let (read_start_from_border_box, floats_in_reach) = flow.floats_in_reach_of_contents_laid_out_here(
                child,
                float_reads,
                outcome.float_count_before_box,
                &outcome.cells,
                outcome.content_offset,
                containing_block_position_in_root,
            );
            let root = fragments.take_run_contents(&run.pass).into_run_root_fragment(
                &run.pass,
                outcome.geometry,
                fragment_tree::PendingPayload::default(),
            );
            let memo = in_flow_block_cache::FlowMemo::new(in_flow_block_cache::FlowMemoParts {
                key,
                validity,
                fragment_identity: root.fragment.identity,
                // NB: Margins collapse through no box whose border box has a block size.
                flags: flow.facts_kept_of_flow_child(child, outcome.depends_on_percentage_block_size, false),
                content_inline_offset: outcome.content_offset.x,
                baselines_from_content_top: flow.baselines_child_gives_container_from_content_top(
                    child,
                    &outcome.cells,
                    outcome.baselines,
                ),
                margins_left_by_contents: Some(outcome.margins_left_by_contents),
                floats_read_by_contents: in_flow_block_cache::FloatsReadByContents {
                    margins_before_box,
                    stored_in_open_top_margin_group: false,
                    read_before_top_margins_settled: float_reads.before_top_margins_settled,
                    read_start_from_border_box,
                    floats_in_reach,
                },
                floats_placed_by_contents: flow.floats_placed_by_contents_since(
                    outcome.float_count_before_box,
                    outcome.content_offset,
                    containing_block_position_in_root,
                ),
                outgoing_outside_marker_line: outcome.outgoing_outside_marker_line,
            });
            Some(UncommittedChildLayout {
                node: child,
                kept: KeptLayout {
                    memo,
                    cells: outcome.cells,
                    baselines: outcome.baselines,
                },
                root,
                host_findings: state.take_host_findings(),
            })
        },
    )
}

/// What a flow read of its floats so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

    /// Whether these reads notice every float that `other` does. They may start further up.
    fn covers(self, other: Self) -> bool {
        self.before_top_margins_settled == other.before_top_margins_settled
            && match (self.block_start_in_root, other.block_start_in_root) {
                (Some(own), Some(other)) => own <= other,
                (own, other) => own == other,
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
    /// Whether the float has a shape-outside, which the lines beside it wrap around.
    has_shape: bool,
}

/// A float that the contents of a box placed, as a memo of the box keeps it, with the float area of its shape-outside.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlacedFloat {
    floating_box: FloatingBox,
    shape: Option<std::sync::Arc<float_shapes::FloatShape>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// The inline start and end of the containing block in the root, which are all of it a float reads.
    containing_block_inline_extent_in_root: (CssPixels, CssPixels),
    percentage_basis_inline_size: Option<CssPixels>,
    /// Whether the float has a shape-outside, which the line boxes beside it wrap around instead of its margin box.
    has_shape: bool,
}

impl FloatingBox {
    fn translated(mut self, x: CssPixels, y: CssPixels) -> Self {
        self.margin_box_rect_in_root_coordinate_space = self.margin_box_rect_in_root_coordinate_space.translated(x, y);
        let (start, end) = self.containing_block_inline_extent_in_root;
        self.containing_block_inline_extent_in_root = (start + x, end + x);
        self
    }

    fn margin_box_left_in_root_coordinate_space(&self) -> CssPixels {
        let (start, end) = self.containing_block_inline_extent_in_root;
        if self.side == FloatSide::Left {
            start + self.offset_from_edge - self.left_margin_edge_to_content_edge
        } else {
            end - self.offset_from_edge - self.left_margin_edge_to_content_edge
        }
    }

    fn inline_intrusion_into_root(&self, root_content_inline_size: CssPixels) -> CssPixels {
        let (start, end) = self.containing_block_inline_extent_in_root;
        if self.side == FloatSide::Left {
            start + self.offset_from_edge + self.left_content_edge_to_right_margin_edge
        } else {
            (root_content_inline_size - end) + self.offset_from_edge + self.left_margin_edge_to_content_edge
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

type FloatBands = SmallVec<[FloatBand; 4]>;

/// The block containers whose pending block-start margins move their descendants, with how far.
type PendingBlockStartMargins = SmallVec<[(Node, CssPixels); 2]>;

impl FloatBand {
    /// The first band of a flow, which starts above every position in the flow and which no float touches until one is
    /// placed at its start.
    fn above_every_float() -> Self {
        Self {
            block_start: CssPixels::from_raw(i32::MIN),
            ..Self::default()
        }
    }

    /// The first band covers even the smallest offset. Each boundary after that at or
    /// before `block_offset` advances the index of the band containing it by one.
    fn index_at(bands: &[Self], block_offset: CssPixels) -> usize {
        bands[1..].partition_point(|band| band.block_start <= block_offset)
    }

    /// Return the index of the band starting at `block_start`, splitting its band if needed.
    fn ensure_boundary(bands: &mut FloatBands, block_start: CssPixels) -> usize {
        let index = Self::index_at(bands, block_start);
        if bands[index].block_start == block_start {
            return index;
        }
        let band = Self {
            block_start,
            ..bands[index]
        };
        bands.insert(index + 1, band);
        index + 1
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
    pub(super) fieldset_subgrid_parent: Option<&'pass grid_formatting_context::SubgridParent<'pass>>,
    run: FormattingContextRun<'pass>,
    /// The cells of the run's root, in the frame its contents are laid out in. The root does not change while its
    /// contents are laid out.
    root_cells: used_values::RootInputCells,
    /// The lines the stored run of the root laid out, which inline layout of the root's own lines may reuse a prefix of.
    pub(super) previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
    block_offset_of_current_block_container: Cell<Option<CssPixels>>,
    /// The stamp of the walk over the children of the current block container, where their layouts may be kept.
    children_stamp: Cell<Option<ChildrenStamp>>,
    /// The last containing block whose block size dependency we computed without a children stamp.
    last_unstamped_container: Cell<Option<(Node, bool)>>,
    /// The margin states of the block containers whose contents this flow is laying out, the innermost last.
    margin_states: RefCell<FlowMargins>,
    /// The adjustment for the last box we measured, until a margin it depends on changes.
    last_margin_adjustment: Cell<Option<(Node, CssPixels)>>,
    /// The outside markers of the list items whose first line box is yet to be laid out.
    outside_marker_line: Cell<Option<OutsideMarkerLine>>,
    /// The block size of the line box that the outside marker of the root creates, where its contents hold no line
    /// box for it.
    outside_marker_line_box_block_size_of_root: Cell<Option<CssPixels>>,
    floats: RefCell<Vec<FloatingBox>>,
    /// The float areas of the floats with a shape-outside.
    float_shapes: RefCell<HashMap<Node, std::sync::Arc<float_shapes::FloatShape>>>,
    deferred_float_sides: Cell<u8>,
    bands: RefCell<FloatBands>,
    /// The bands of the floats without a shape-outside, beside which line boxes go as beside the floats in `bands`.
    line_bands: RefCell<FloatBands>,
    /// The pending ancestor block-start margins that every float in the bands was placed with, or None where the bands
    /// don't hold every float, or hold them placed with different margins.
    pending_margins_of_bands: RefCell<Option<PendingBlockStartMargins>>,
    /// The indices in `floats` of the floats with a shape-outside that take up space, whose float areas line boxes wrap
    /// around.
    shaped_floats: RefCell<SmallVec<[usize; 2]>>,
    lowest_left_margin_edge: Cell<Option<CssPixels>>,
    lowest_right_margin_edge: Cell<Option<CssPixels>>,
    lowest_floating_descendant_bottom_margin_edge: Cell<Option<CssPixels>>,
    /// The block size that laying out a box that avoids floats gave its border box, while the flow places the box
    /// again with it: the floats beside the box are those beside all of it.
    laid_out_block_size_of_box_avoiding_floats: Cell<Option<(Node, CssPixels)>>,
    float_reads: Cell<FloatReads>,
    /// Whether this walk can still lay out children of this flow ahead of their placement.
    can_start_in_flow_jobs: Cell<bool>,
    /// Whether the flow takes back the placement of each clean child it places from its kept layout, lays the child out
    /// and places it again, and checks that both gave the same (see [`Self::take_back_placement_to_check`]): debug
    /// builds always do, and tests can ask for it.
    verifies_reused_layouts: bool,
    /// The clean children whose placement a check took back, the innermost last, which the walks over them check once
    /// they laid them out again.
    clean_children_to_check: RefCell<Vec<(Node, Box<CleanChildToCheck>)>>,
    derived_baselines_of_root_box: Cell<DerivedBaselines>,
    /// The last visible in-flow child of the root whose margins do not collapse through it.
    last_in_flow_child_of_root: Cell<Option<LastInFlowChild>>,
    /// The collapsed margin that the run's in-flow children leave at its end.
    trailing_collapsed_margin: Cell<Option<CssPixels>>,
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
    /// The lines laid out in the run's root, which the run finishes once it has sized the root.
    root_lines: RefCell<used_values::LineDataState>,
    column_early_breaks: RefCell<ColumnEarlyBreaks>,
    multicol_automatic_content_block_size: Cell<Option<CssPixels>>,
    /// The columns of a multi-column root, which its fragment shows.
    multicol_layout_data: Cell<Option<std::sync::Arc<fragmentation::MulticolLayoutData>>>,
    discard_block_start_margin_of_next_child: Cell<bool>,
    fragmentainer_has_content: Cell<bool>,
    fresh_column_block_size: Cell<Option<CssPixels>>,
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
    early_break_before: Option<fragmentation::EarlyBreak>,
    allows_early_break_requests: bool,
}

impl ColumnEarlyBreaks {
    fn seed(
        &self,
        block_size: Option<CssPixels>,
        column_index: usize,
        incoming: Option<&fragmentation::BlockBreakToken>,
    ) -> Option<(Option<fragmentation::EarlyBreak>, bool)> {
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
        seed: (Option<fragmentation::EarlyBreak>, bool),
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
        || is_line_clamp_container(&facts)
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
        let automatic_line_clamp_max_lines = self
            .automatic_line_clamp_max_lines()
            .map(|lines| u32::try_from(lines).unwrap_or(u32::MAX));
        let mut result = formatting_context::ChildLayoutResult {
            automatic_content_block_size: self.automatic_content_block_size(),
            baselines: self.derived_baselines_of_root_box(),
            ..formatting_context::ChildLayoutResult::default()
        }
        .with_rare(|rare| {
            rare.automatic_line_clamp_max_lines = automatic_line_clamp_max_lines;
            rare.table_wrapper_content_inline_size = self.table_box_in_wrapper_border_box_inline_size.get();
            rare.table_box_in_wrapper_border_box_block_size = self.table_box_in_wrapper_border_box_block_size.get();
        });
        let mut root_cells = input.root_cells;
        let mut root_payload = fragment_tree::PendingPayload::default();
        if let Some(multicol_layout_data) = self.multicol_layout_data.take() {
            root_payload.set(fragment_tree::FcPayload::Multicol(multicol_layout_data));
        }
        let has_line_clamp_point = self.line_clamp_point_found.get();
        if has_line_clamp_point || self.clamped_content_is_scrollable_overflow {
            root_payload.line_clamp =
                fragment_tree::LineClampFacts::new(has_line_clamp_point, self.clamped_content_is_scrollable_overflow);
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

pub(super) fn measure_fieldset_block_start_border(
    pass: LayoutPass<'_>,
    shape: formatting_context::ChildRunShape,
    legend: Node,
) -> CssPixels {
    RunState::with_root(pass, shape.node, shape.root_containing_block, None, |state, pass| {
        let run = FormattingContextRun::new(
            state,
            shape.node,
            pass,
            formatting_context::RunMode::Measure,
            false,
            None,
        );
        let flow = BlockFormattingContext::new(&run, shape.key.root_cells, None, None);
        let fieldset = flow.root_block_container();
        let available_space = shape.key.input.available_space;
        let child_space = flow.child_space(fieldset, shape.key.input.containing_block_constraints, available_space);
        flow.layout_fieldset_legend(fieldset, legend, child_space.layout_input())
            .1
    })
}

impl<'pass> BlockFormattingContext<'pass> {
    pub(crate) fn new(
        run: &FormattingContextRun<'pass>,
        root_cells: used_values::RootInputCells,
        previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
        inline_layout_of_child_table_box: Option<std::sync::Arc<table_formatting_context::TableInlineLayout>>,
    ) -> Self {
        let facts = NodeFacts::new(&run.pass, run.box_);
        let style = facts.style();
        let is_line_clamp_container = is_line_clamp_container(&facts);
        // AD-HOC: Content after the clamp point of a vertical -webkit-box stays scrollable overflow, matching other
        //         engines. Sites detect clamped text by comparing scrollHeight with clientHeight.
        let clamped_content_is_scrollable_overflow = is_line_clamp_container && is_vertical_webkit_box(*style);
        Self {
            fieldset_subgrid_parent: None,
            run: run.clone(),
            root_cells,
            previous_line_data: previous_line_data.filter(|_| !aligns_content_in_block_axis(&facts)),
            block_offset_of_current_block_container: Cell::new(None),
            children_stamp: Cell::new(None),
            last_unstamped_container: Cell::new(None),
            last_margin_adjustment: Cell::new(None),
            margin_states: RefCell::new(FlowMargins {
                innermost: BlockMarginState::of_flow_root(run.box_)
                    .ignoring_quirky_margins(facts.ignores_quirky_margins_at_its_edges()),
                enclosing: Vec::new(),
            }),
            outside_marker_line: Cell::new(None),
            outside_marker_line_box_block_size_of_root: Cell::new(None),
            floats: RefCell::new(Vec::new()),
            float_shapes: RefCell::new(HashMap::default()),
            deferred_float_sides: Cell::new(0),
            bands: RefCell::new(smallvec![FloatBand::above_every_float()]),
            line_bands: RefCell::new(smallvec![FloatBand::above_every_float()]),
            pending_margins_of_bands: RefCell::new(None),
            shaped_floats: RefCell::new(SmallVec::new()),
            lowest_left_margin_edge: Cell::new(None),
            lowest_right_margin_edge: Cell::new(None),
            lowest_floating_descendant_bottom_margin_edge: Cell::new(None),
            laid_out_block_size_of_box_avoiding_floats: Cell::new(None),
            float_reads: Cell::new(FloatReads::default()),
            can_start_in_flow_jobs: Cell::new(true),
            // NB: A kept layout holds the skipped contents a script had laid out, which a fresh one leaves out.
            verifies_reused_layouts: (cfg!(debug_assertions) || run.pass.arena().verifies_reused_layouts())
                && !run.pass.arena().keeps_layout_of_skipped_contents(),
            clean_children_to_check: RefCell::new(Vec::new()),
            derived_baselines_of_root_box: Cell::new(DerivedBaselines::default()),
            last_in_flow_child_of_root: Cell::new(None),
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
            root_lines: RefCell::new(used_values::LineDataState::Empty),
            column_early_breaks: RefCell::new(ColumnEarlyBreaks::default()),
            multicol_automatic_content_block_size: Cell::new(None),
            multicol_layout_data: Cell::new(None),
            discard_block_start_margin_of_next_child: Cell::new(false),
            fragmentainer_has_content: Cell::new(run.fragmentainer.is_some_and(|space| space.has_content)),
            fresh_column_block_size: Cell::new(run.fragmentainer.and_then(|space| space.fresh_column_block_size)),
            propagated_break_values: RefCell::new(HashMap::default()),
            pending_continuation_token: RefCell::new(None),
            incoming_container_token: RefCell::new(None),
            break_before_child_is_avoided: Cell::new(
                run.fragmentainer
                    .filter(|space| space.break_before_is_avoided)
                    .map(|_| run.box_),
            ),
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
    pub(super) fn facts(&self, node: Node) -> NodeFacts<'_> {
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
        self.run.in_flow_containing_block(node)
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
        std::cell::Ref::map(self.margin_states.borrow(), |states| &states.innermost)
    }

    fn margin_states_mut(&self) -> std::cell::RefMut<'_, FlowMargins> {
        self.last_margin_adjustment.set(None);
        self.margin_states.borrow_mut()
    }

    fn margin_state_mut(&self) -> std::cell::RefMut<'_, BlockMarginState> {
        std::cell::RefMut::map(self.margin_states_mut(), |states| &mut states.innermost)
    }

    fn enter_margin_state_of_contents(&self, contents: BlockMarginState) {
        let mut states = self.margin_states_mut();
        let enclosing = std::mem::replace(&mut states.innermost, contents);
        states.enclosing.push(enclosing);
    }

    /// Leaves the margin state of the contents of `block_container`, and returns what they left in it.
    fn leave_margin_state_of_contents(&self, block_container: Node) -> BlockMarginState {
        let mut states = self.margin_states_mut();
        let enclosing = states
            .enclosing
            .pop()
            .expect("the flow of the run's root keeps its margin state");
        let contents = std::mem::replace(&mut states.innermost, enclosing);
        debug_assert!(contents.block_container == block_container);
        contents
    }

    /// Moves the flow past a block-level box whose border box ends at `border_box_block_end`, and collapses the
    /// margins after it. Returns the collapsed margin to record on the placed child.
    /// Margins that collapse through the box leave the flow where it is. And where they would but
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
    ) -> CssPixels {
        if let Some(margins_after_clearance) = margins_after_clearance {
            self.block_offset_of_current_block_container
                .set(Some(border_box_block_end - margins_after_clearance.collapsed_margin()));
            return self.margin_state_mut().collapse_margins_through_box_with_clearance(
                margins_after_clearance,
                margins_left_by_contents,
                margin_bottom,
            );
        }
        if !collapses_through {
            self.block_offset_of_current_block_container
                .set(Some(border_box_block_end));
        }
        let group_before = self.margin_state().top_margin_group;
        let margin = self.margin_state_mut().collapse_margins_after_block_level_box(
            margins_left_by_contents,
            collapses_through,
            continues_in_next_fragment,
            margin_bottom,
            margin_bottom_is_quirky,
        );
        if self.has_floating_boxes() && self.margin_state().top_margin_group != group_before {
            self.update_float_bands();
        }
        margin
    }

    /// Takes out the top margin group of the innermost margin state, whose margins collapse into the block-start margin
    /// of its block container, and returns it with that margin, collapsed with the margins before the container.
    fn resolve_own_top_margin_group(&self) -> (TopMarginGroup, CssPixels) {
        let mut states = self.margin_states_mut();
        let group = states.innermost.take_own_top_margin_group();
        let enclosing = states
            .enclosing
            .last_mut()
            .expect("a block container's contents have an enclosing margin state");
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
            .unwrap_or_else(|| panic!("{:?} is sized ahead of its run, not laid out here", child.facts.node()))
    }

    /// `child`, a box this block formatting context lays out itself, as a box its sizing steps size there.
    #[track_caller]
    fn sized_cells_of<'cells>(&self, child: ChildSizedHere<'cells>) -> sizing_context::SizedCells<'cells> {
        sizing_context::SizedCells::new(child.facts.node(), self.cells_laid_out_here(child), self.run.pass.frame)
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
            inline_safe_fallback: None,
            block_safe_fallback: None,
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
        let fold = outcome.map(|outcome| self.fold_of_laid_out_child(block_container, child, outcome));
        self.fold_in(summary, block_container, child, fold);
    }

    /// Folds `fold`, what `block_container` takes from `child`, into the summary of the children laid out before it.
    fn fold_in(&self, summary: &mut ChildrenSummary, block_container: Node, child: Node, fold: Option<ChildFold>) {
        // A list item can have many children and no marker. Only search for
        // the marker when the child itself could be it.
        if self.facts(child).is_list_item_marker_box() && self.facts(block_container).list_item_marker() == child {
            summary.includes_list_item_marker = true;
        }
        let Some(fold) = fold else {
            return;
        };
        if fold.gives_container_baselines {
            summary
                .baselines
                .fold_in_later_child(fold.baselines_in_containing_block);
        }
        if fold.is_placed {
            summary.include_placed_child(fold.border_box_block_end);
        }
        if fold.is_in_flow && !fold.collapses_through {
            summary.has_child_whose_margins_do_not_collapse_through = true;
        }
        // https://drafts.csswg.org/css-overflow-4/#line-clamp-containers
        // If a block container contains a clamp point, within itself or in any of its descendants, its automatic block
        // size will not take into account any invisible boxes, nor any clipped float.
        if fold.is_in_flow && !fold.is_list_item_marker && !fold.is_invisible_for_line_clamp && !fold.collapses_through
        {
            summary.last_in_flow_child = Some(LastInFlowChild {
                border_box_block_end: fold.border_box_block_end,
                margin_bottom: fold.margin_bottom,
                collapsed_margin_after_clearance: fold.collapsed_margin_after_clearance,
            });
        }
    }

    /// The baselines `node`, laid out in `cells` with `content_baselines`, gives its container, from the block-start
    /// edge of its content box. Where the box lands in its container moves them along with it.
    fn baselines_child_gives_container_from_content_top(
        &self,
        node: Node,
        cells: &used_values::RootInputCells,
        content_baselines: DerivedBaselines,
    ) -> DerivedBaselines {
        formatting_context::baselines_laid_out_child_gives_container(
            &self.run.pass,
            formatting_context::LaidOutChild {
                node,
                metrics: cells,
                content_baselines,
                content_offset: FfiCssPixelPoint::default(),
            },
        )
    }

    /// What placing the in-flow child `node` from its kept layout takes of its style, and whether it depends on a
    /// percentage block size and margins collapse through it without clearance.
    fn facts_kept_of_flow_child(
        &self,
        node: Node,
        depends_on_percentage_block_size: bool,
        collapses_through_without_clearance: bool,
    ) -> FlowMemoFlags {
        let facts = self.facts(node);
        let cleared_sides = FloatSides::cleared_by(&facts.style());
        FlowMemoFlags::of(&[
            (
                FlowMemoFlags::HAS_QUIRKY_BLOCK_START_MARGIN,
                facts.has_quirky_block_start_margin(),
            ),
            (
                FlowMemoFlags::HAS_QUIRKY_BLOCK_END_MARGIN,
                facts.has_quirky_block_end_margin(),
            ),
            (FlowMemoFlags::CLEARS_LEFT_FLOATS, cleared_sides.left),
            (FlowMemoFlags::CLEARS_RIGHT_FLOATS, cleared_sides.right),
            (FlowMemoFlags::RELATIVELY_POSITIONED, facts.is_relatively_positioned()),
            (
                FlowMemoFlags::GIVES_CONTAINER_BASELINES,
                formatting_context::child_gives_container_baselines(&self.run.pass, self.containing_block(node), node),
            ),
            (
                FlowMemoFlags::DEPENDS_ON_PERCENTAGE_BLOCK_SIZE,
                depends_on_percentage_block_size,
            ),
            (
                FlowMemoFlags::COLLAPSES_THROUGH_WITHOUT_CLEARANCE,
                collapses_through_without_clearance,
            ),
        ])
    }

    /// What `block_container` takes from `child`, which it laid out with `outcome`, into the summary of its children.
    fn fold_of_laid_out_child(&self, block_container: Node, child: Node, outcome: &BlockLevelBoxOutcome) -> ChildFold {
        let child_facts = self.facts(child);
        ChildFold {
            is_placed: outcome.is_placed,
            border_box_block_end: outcome.border_box_block_end(),
            margin_bottom: outcome.margin_bottom(),
            collapses_through: outcome.collapses_through,
            is_invisible_for_line_clamp: outcome.is_invisible_for_line_clamp,
            collapsed_margin_after_clearance: outcome.collapsed_margin_after_clearance,
            is_in_flow: !child_facts.is_floating_or_absolutely_positioned(),
            is_list_item_marker: child_facts.is_list_item_marker_box(),
            gives_container_baselines: formatting_context::child_gives_container_baselines(
                &self.run.pass,
                block_container,
                child,
            ),
            baselines_in_containing_block: outcome.baselines_in_containing_block,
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
        let node = sized_child.facts.node();
        let style = sized_child.facts.style();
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

    fn box_should_avoid_floats_because_it_establishes_fc(&self, child: ChildSizedHere<'_>) -> bool {
        // Replaced boxes and boxes establishing a formatting context both have a run
        // of their own. A child laid out in this flow can overlap floats.
        if child.cells_laid_out_here().is_some() {
            return false;
        }
        box_avoids_floats_because_it_establishes_formatting_context(*child.facts)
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
        if !matches!(available_space.inline_size, AvailableSize::Definite(_))
            || !self.box_should_avoid_floats_because_it_establishes_fc(sized_child)
        {
            return None;
        }
        let style = sized_child.facts.style();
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
        let node = sized_child.facts.node();
        let facts = *sized_child.facts;
        let style = facts.style();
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
        let node = sized_child.facts.node();
        if self.run.pass.frame != geometry::Frame::PHYSICAL || self.run.fragmentainer.is_some() {
            return SizeHeld::NONE;
        }
        let facts = *sized_child.facts;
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
        let style = facts.style();
        // Laying out a child in this flow already tested its own percentage sizes in
        // resolve_percentage_block_size_dependency(), including for a child laid out ahead.
        // An independent run reports its dependency directly to the containing block.
        if depends_on_percentage_block_size
            || (sized_child.cells_laid_out_here().is_none()
                && self.sizing().own_style_depends_on_percentage_block_size(node))
            || Self::depends_on_block_size_through_stretch_calc_or_insets(style)
        {
            held = held.with(SizeHeld::TAKES_IN_BLOCK_SIZE_OF_CONTAINING_BLOCK);
        }
        let avoids_floats = self.box_should_avoid_floats_because_it_establishes_fc(sized_child);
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
        let container = self.containing_block(node);
        // OPTIMIZATION: The child layout key already includes this dependency.
        if let Some(walk) = self.children_stamp_of_walk(container) {
            return walk.lays_out_content_against_its_own_block_size;
        }
        // NB: Without a stamp, looking for a list marker can scan every child of the container.
        if let Some((previous, answer)) = self.last_unstamped_container.get()
            && previous == container
        {
            return answer;
        }
        let answer = root_lays_out_content_against_its_own_block_size(&self.sizing(), container);
        self.last_unstamped_container.set(Some((container, answer)));
        answer
    }

    /// A box in the flow can also read its containing block's block size through stretch,
    /// calc-size() or a percentage inset. No anchor resolves these sizes for such a box or a float.
    fn depends_on_block_size_through_stretch_calc_or_insets(style: StyleValues<'_>) -> bool {
        [
            style.unresolved_height(),
            style.unresolved_min_height(),
            style.unresolved_max_height(),
        ]
        .iter()
        .any(|size| size.is_stretch() || size.calc_size().is_some())
            || (style.position() != crate::css::css_enums::positioning::STATIC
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
        let node = sized_child.facts.node();
        let facts = *sized_child.facts;
        let style = facts.style();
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
        // https://www.w3.org/TR/CSS22/tables.html#model
        // The margins of a table are used on its table wrapper box and not on the table box. The wrapper takes the
        // size of the table box, so a table box whose specified inline size its contents outgrow is not
        // over-constrained, and its margins do not take up the difference.
        let is_table_box_in_wrapper = facts.is_table_box() && self.facts(containing_block).is_table_wrapper();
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
                    // NB: A width that cannot shrink past zero leaves the box over-constrained, and in a right-to-left
                    //     containing block the line-left margin takes up the difference, as with a specified width.
                    if underflow < CssPixels::default()
                        && containing_block_direction == direction::RTL
                        && !is_table_box_in_wrapper
                    {
                        *margin_left += underflow;
                    }
                } else if !*margin_left_is_auto && !*margin_right_is_auto {
                    if containing_block_direction == direction::RTL && !is_table_box_in_wrapper {
                        *margin_left += underflow;
                    } else if !is_content_sized_orthogonal_flow && !is_auto_sized_legend && !is_table_box_in_wrapper {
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
        } else if (facts.uses_button_layout() || facts.is_select_box() || facts.is_form_control_sized_by_its_content())
            && style.width().is_auto()
        {
            // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
            // If the computed value of 'inline-size' is 'auto', then the used value is the fit-content inline size.
            // AD-HOC: The spec gives a select, a date and time input, or a text control with "field-sizing: content" no
            //         such rule, but pages expect a block-level one to fit its content, rather than to stretch to the
            //         width of its container.
            Some(sizing.calculate_fit_content_size(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
                SizingAxis::Inline,
                remaining_available_space,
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
        let node = sized_child.facts.node();
        // 10.3.5 Floating, non-replaced elements
        let style = sized_child.facts.style();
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
        let node = sized_child.facts.node();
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
        let node = sized_child.facts.node();
        let automatic_block_size = Cell::new(None);
        let resolved = self.sizing().used_block_size_if_treated_as_auto(
            sizing_context::SizedBox::new(node, &self.metrics_of(sized_child)),
            available_space,
            constraints,
            child_automatic_block_size,
            || {
                let block_size = self.compute_automatic_block_size_for_block_level_element(
                    sized_child,
                    available_space,
                    constraints,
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

    fn band_at(&self, block_offset: CssPixels) -> FloatBand {
        let bands = self.bands.borrow();
        bands[FloatBand::index_at(&bands, block_offset)]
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

    /// Whether the space beside floats is independent of line height from this block offset onwards.
    pub(crate) fn line_space_is_independent_of_height_from(&self, block_offset_in_root: CssPixels) -> bool {
        if self.has_shaped_floats() {
            return false;
        }
        // Committing the pending margins on the first line must leave its position in the flow unchanged.
        let margins = self.margin_state();
        if margins.pending_margin_for_next_box() != CssPixels::default()
            || margins
                .top_margin_group
                .is_some_and(|group| group.open && group.margins != margins.margins_since_reset)
        {
            return false;
        }
        // merged_band_of takes the maximum intrusion on each side over the line's height.
        // If neither increases, both maxima occur at the top of the line.
        let bands = self.bands.borrow();
        bands[FloatBand::index_at(&bands, block_offset_in_root)..]
            .windows(2)
            .all(|pair| {
                pair[1].left_intrusion <= pair[0].left_intrusion && pair[1].right_intrusion <= pair[0].right_intrusion
            })
    }

    pub(crate) fn next_float_band_block_start_after(&self, block_offset_in_root: CssPixels) -> Option<CssPixels> {
        self.note_float_read_from(block_offset_in_root);
        let bands = self.bands.borrow();
        bands
            .get(FloatBand::index_at(&bands, block_offset_in_root) + 1)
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
        self.merged_band_of(&self.bands, block_start_in_root, block_end_in_root)
    }

    fn merged_band_of(
        &self,
        bands: &RefCell<FloatBands>,
        block_start_in_root: CssPixels,
        block_end_in_root: CssPixels,
    ) -> FloatBand {
        self.note_float_read_from(block_start_in_root);
        let bands = bands.borrow();
        let first = FloatBand::index_at(&bands, block_start_in_root);
        let mut merged = bands[first];
        if block_end_in_root <= block_start_in_root {
            return merged;
        }
        merged.block_start = block_start_in_root;
        for band in &bands[first + 1..] {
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

    /// The space that floats take up beside a line box between the two block offsets of a box. A line box wraps around
    /// the float area of a float with a shape-outside, where other boxes avoid its margin box.
    // https://drafts.csswg.org/css-shapes-1/#relation-to-box-model-and-float-behavior
    pub(crate) fn line_intrusion_by_floats_into_rect(
        &self,
        box_in_root_rect: FfiCssPixelRect,
        block_start_in_box: CssPixels,
        block_end_in_box: CssPixels,
    ) -> inline_formatting_context::SpaceUsedByFloats {
        if self.shaped_floats.borrow().is_empty() {
            return self.intrusion_by_floats_into_rect(box_in_root_rect, block_start_in_box, block_end_in_box);
        }
        let rect = CssPixelRect {
            x: box_in_root_rect.x,
            y: box_in_root_rect.y,
            width: box_in_root_rect.width,
            height: box_in_root_rect.height,
        };
        let (block_start, block_end) = (rect.y + block_start_in_box, rect.y + block_end_in_box);
        let mut band = self.merged_band_of(&self.line_bands, block_start, block_end);
        let root_content_inline_size = self.root_cells.content_inline_size;
        let shapes = self.float_shapes.borrow();
        let floats = self.floats.borrow();
        for &index in self.shaped_floats.borrow().iter() {
            let floating_box = &floats[index];
            let Some(shape) = shapes.get(&floating_box.box_) else {
                continue;
            };
            let margin_box = floating_box.margin_box_rect_in_root_coordinate_space.translated(
                CssPixels::default(),
                self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_),
            );
            // NB: These are the floats whose margin boxes merged_band() would merge.
            let reaches_line = if block_end <= block_start {
                block_start >= margin_box.y && block_start < margin_box.bottom()
            } else {
                block_start < margin_box.bottom() && block_end > margin_box.y
            };
            if !reaches_line {
                continue;
            }
            let Some((low, high)) = shape.excluded_interval(
                (block_start - margin_box.y).to_float(),
                (block_end - margin_box.y).to_float(),
            ) else {
                continue;
            };
            if floating_box.side == FloatSide::Left {
                let intrusion = margin_box.x + CssPixels::nearest_value_for_f32(high);
                band.left_intrusion = band.left_intrusion.max(Some(intrusion));
            } else {
                let intrusion = root_content_inline_size - (margin_box.x + CssPixels::nearest_value_for_f32(low));
                band.right_intrusion = band.right_intrusion.max(Some(intrusion));
            }
        }
        self.intrusions_for_band_into_rect(band, rect)
    }

    /// Whether line boxes in this flow wrap around the float area of a float with a shape-outside.
    pub(crate) fn has_shaped_floats(&self) -> bool {
        !self.shaped_floats.borrow().is_empty()
    }

    /// Where a line box that does not fit at the given block offset tries next. Beside the float area of a float with
    /// a shape-outside, the space for lines can grow at offsets within a band, where the edges of the area end or slope.
    pub(crate) fn next_line_block_start_after(&self, block_offset_in_root: CssPixels) -> Option<CssPixels> {
        let mut next = self.next_float_band_block_start_after(block_offset_in_root);
        let shapes = self.float_shapes.borrow();
        let floats = self.floats.borrow();
        for &index in self.shaped_floats.borrow().iter() {
            let floating_box = &floats[index];
            let Some(shape) = shapes.get(&floating_box.box_) else {
                continue;
            };
            let margin_box = floating_box.margin_box_rect_in_root_coordinate_space.translated(
                CssPixels::default(),
                self.block_offset_adjustment_from_pending_ancestor_block_start_margins(floating_box.box_),
            );
            let offset_in_shape = (block_offset_in_root - margin_box.y).to_float();
            // NB: Beyond its float area, a shape takes up no space that could change.
            if block_offset_in_root < margin_box.y || !shape.reaches_block_offset(offset_in_shape) {
                continue;
            }
            let narrowing =
                margin_box.y + CssPixels::nearest_value_for_f32(shape.next_narrowing_offset_after(offset_in_shape));
            let narrowing = narrowing.max(block_offset_in_root + CssPixels::from_raw(1));
            next = Some(next.map_or(narrowing, |next| next.min(narrowing)));
        }
        next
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
            // https://www.w3.org/TR/CSS22/visuren.html#float-rules
            // A float that is too wide for its containing block sticks out of it, unless a float of the same side is
            // beside it or it would overlap a float of the opposite side.
            let (intrusion_of_same_side, room_until_opposite_side) = match side {
                FloatSide::Left => (
                    band.left_intrusion,
                    band.right_intrusion.map(|intrusion| {
                        self.root_cells.content_inline_size - intrusion - containing_block_rect_in_root.x
                    }),
                ),
                FloatSide::Right => (
                    band.right_intrusion,
                    band.left_intrusion
                        .map(|intrusion| containing_block_rect_in_root.right() - intrusion),
                ),
            };
            let may_stick_out = intrusion_of_same_side.is_none()
                && room_until_opposite_side.is_none_or(|room| margin_box_inline_size <= room);
            let fits = available_space.inline_size == AvailableSize::Indefinite
                || margin_box_inline_size <= available_inline_size
                || may_stick_out;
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

    /// Adds `floating_box`, the float at `index` in the floats of this context, to the bands.
    fn add_float_to_bands(&self, index: usize, floating_box: FloatingBox) {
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
        let intrusion = floating_box.inline_intrusion_into_root(self.root_cells.content_inline_size);
        let add_to = |bands: &RefCell<FloatBands>| {
            let mut bands = bands.borrow_mut();
            let start = FloatBand::ensure_boundary(&mut bands, block_start);
            let end = FloatBand::ensure_boundary(&mut bands, block_end);
            for band in &mut bands[start..end] {
                if floating_box.side == FloatSide::Left {
                    band.left_intrusion = band.left_intrusion.max(Some(intrusion));
                } else {
                    band.right_intrusion = band.right_intrusion.max(Some(intrusion));
                }
            }
        };
        add_to(&self.bands);
        // NB: Line boxes wrap around the float area of a float with a shape-outside, which no band holds.
        if floating_box.has_shape {
            self.shaped_floats.borrow_mut().push(index);
        } else {
            add_to(&self.line_bands);
        }
    }

    fn pending_block_start_margins(&self) -> PendingBlockStartMargins {
        let mut margins = PendingBlockStartMargins::new();
        self.for_each_pending_ancestor_block_start_margin(None, |block_container, adjustment| {
            margins.push((block_container, adjustment));
        });
        margins
    }

    fn float_bands_are_current(&self) -> bool {
        self.pending_margins_of_bands
            .borrow()
            .as_ref()
            .is_some_and(|margins| *margins == self.pending_block_start_margins())
    }

    /// Rebuilds the float bands if the pending block-start margins changed since they were built.
    // OPTIMIZATION: This runs for most block-level boxes beside floats, and a rebuild visits every float.
    fn update_float_bands(&self) {
        if !self.float_bands_are_current() {
            self.rebuild_float_bands();
            return;
        }
        if cfg!(debug_assertions) {
            let bands = self.bands.borrow().clone();
            let line_bands = self.line_bands.borrow().clone();
            self.rebuild_float_bands();
            debug_assert!(bands == *self.bands.borrow() && line_bands == *self.line_bands.borrow());
        }
    }

    fn rebuild_float_bands(&self) {
        for bands in [&self.bands, &self.line_bands] {
            let mut bands = bands.borrow_mut();
            bands.clear();
            bands.push(FloatBand::above_every_float());
        }
        self.shaped_floats.borrow_mut().clear();
        self.lowest_left_margin_edge.set(None);
        self.lowest_right_margin_edge.set(None);
        let floats = self.floats.borrow();
        for (index, &floating_box) in floats.iter().enumerate() {
            self.add_float_to_bands(index, floating_box);
        }
        *self.pending_margins_of_bands.borrow_mut() = Some(self.pending_block_start_margins());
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

    /// Whether a border box reaches past the space that the floats beside it leave in its containing block. Unlike
    /// [`Self::border_box_overlaps_floats`], this also catches a border box with no inline size, which has no area to
    /// overlap a float with, but still has to fit in the space between them.
    fn border_box_crosses_float_intrusions(
        &self,
        border_rect: CssPixelRect,
        containing_block_rect_in_root: CssPixelRect,
    ) -> bool {
        if border_rect.height <= CssPixels::default() {
            return false;
        }
        let band_rect = CssPixelRect {
            y: border_rect.y,
            height: border_rect.height,
            ..containing_block_rect_in_root
        };
        let space = self.intrusions_for_band_into_rect(self.merged_band(band_rect.y, band_rect.bottom()), band_rect);
        let left = border_rect.x - containing_block_rect_in_root.x;
        let right = left + border_rect.width;
        (space.left > CssPixels::default() && left < space.left)
            || (space.right > CssPixels::default() && right > containing_block_rect_in_root.width - space.right)
    }

    /// The block size of the border box of `sized_child`, a box that avoids floats, which the floats beside it are
    /// measured over, and whether its contents may still grow it. A box that was laid out has the block size that gave
    /// it (see [`Self::laid_out_block_size_of_box_avoiding_floats`]).
    fn block_extent_of_box_avoiding_floats(&self, sized_child: ChildSizedHere<'_>) -> (CssPixels, bool) {
        if let Some((node, block_size)) = self.laid_out_block_size_of_box_avoiding_floats.get()
            && node == sized_child.facts.node()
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
        let node = sized_child.facts.node();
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

    /// A block laid out in this flow takes the available width even in the presence of floats.
    /// With plain auto width and no limits, its margins and the remainder determine both its
    /// size and its position, without measuring any contents.
    fn auto_width_block_inline_space(
        &self,
        node: Node,
        facts: &NodeFacts<'_>,
        containing_block: Node,
        input: &LayoutInput,
    ) -> Option<CssPixels> {
        let AvailableSize::Definite(available) = input.available_space.inline_size else {
            return None;
        };
        let style = facts.style();
        if !sizing_context::is_plain_auto(style.width())
            || !sizing_context::is_plain_auto(style.min_width())
            || !style.max_width().is_none()
            || facts.is_inline()
            || facts.is_floating()
            || facts.is_table_wrapper()
            || facts.is_table_box()
            || facts.is_replaced_box()
            || facts.data().is_rendered_legend()
            || facts.uses_button_layout()
            || facts.is_select_box()
            || facts.is_form_control_sized_by_its_content()
            || geometry::Frame::of(style.writing_mode()).is_orthogonal_to(self.run.pass.frame)
            || self
                .prefixed_block_alignment_in(node, containing_block, style)
                .is_some()
        {
            return None;
        }

        Some(available)
    }

    fn in_flow_block_sizing(
        &self,
        node: Node,
        facts: &NodeFacts<'_>,
        containing_block: Node,
        input: &LayoutInput,
    ) -> InFlowBlockSizing {
        let auto_width_basis = self.auto_width_block_inline_space(node, facts, containing_block, input);
        let style = facts.style();
        // With initial block sizes on a normal box the contents alone decide its block size.
        let sizes_to_contents = sizing_context::is_plain_auto(style.height())
            && sizing_context::is_plain_auto(style.min_height())
            && style.max_height().is_none()
            && !facts.document_in_quirks_mode()
            && !style.display().is_table_inside()
            && !style.display().is_flex_inside();
        if (auto_width_basis.is_some() || sizes_to_contents)
            && (facts.has_auto_content_box_size()
                || facts.has_preferred_aspect_ratio()
                || facts.default_preferred_width().is_some())
        {
            return InFlowBlockSizing::default();
        }
        InFlowBlockSizing {
            auto_width_basis,
            sizes_to_contents,
        }
    }

    fn initial_block_cells(
        &self,
        node: Node,
        sizing: &InFlowBlockSizing,
        input: &LayoutInput,
    ) -> Cell<used_values::RootInputCells> {
        // For a block sized directly on both axes, the only initial size could
        // be a tentative inline size. Placement writes the actual inline size
        // before any contents can read it. The vertical sides are resolved separately.
        if sizing.auto_width_basis.is_some() && sizing.sizes_to_contents {
            return Cell::default();
        }
        Cell::new(used_values::cells_before_sizing(
            &self.run.pass,
            node,
            input.containing_block_constraints,
        ))
    }

    fn place_auto_width_block(
        cells: &Cell<used_values::RootInputCells>,
        style: StyleValues<'_>,
        available: CssPixels,
        content_block_offset: CssPixels,
        containing_block_is_right_to_left: bool,
    ) -> InFlowBoxPlacement {
        use fragment_tree::SizeHeld;
        let mut metrics = cells.get();
        metrics.resolve_horizontal_box_model(&style, available);
        // As in the general constraint equation, auto margins resolve to zero.
        let total = metrics.border_left
            + metrics.border_right
            + metrics.margin_left
            + metrics.padding_left
            + metrics.padding_right
            + metrics.margin_right;
        let underflow = available - total;
        let content_inline_size = underflow.max(CssPixels::default());
        // NB: A width that cannot shrink past zero leaves the box over-constrained, and in a right-to-left containing
        //     block the line-left margin takes up the difference.
        if containing_block_is_right_to_left && underflow < CssPixels::default() {
            metrics.margin_left += underflow;
        }
        let content_inline_offset = metrics.margin_left + metrics.border_box_left(false);
        metrics.set_content_inline_size(content_inline_size);
        metrics.note_size_follows_layout_input(SizeHeld::INLINE.with(SizeHeld::INLINE_BESIDE_FLOATS), true);
        cells.set(metrics);
        InFlowBoxPlacement {
            content_inline_offset,
            content_inline_size,
            content_block_offset,
        }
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
        let mut content_inline_size = self.resolve_root_inline_metrics_and_content_size(
            sized_child,
            available_space,
            input.containing_block_constraints,
            opportunity,
        );
        // Only a box with a definite opportunity tries to find a better one below the floats.
        let content_block_offset = if opportunity.is_some() {
            self.avoid_float_intrusions(
                sized_child,
                available_space,
                input.containing_block_constraints,
                content_block_offset,
                containing_block_rect_in_root_now,
                &mut content_inline_size,
            )
        } else {
            content_block_offset
        };
        let facts = *sized_child.facts;
        let mut forced_by_table_wrapper = false;
        if let Some(forced) = input.sizing.forced_table_box_border_box_inline_size.get()
            && self.facts(block_container.node).is_table_wrapper()
            && sized_child.facts.style().display().is_table_inside()
        {
            // NB: A flex container sized the wrapper of this table box along its inline axis, and the table box takes
            //     that size (see TableFormattingContext::used_table_inline_size).
            let metrics = self.metrics_of(sized_child);
            let offsets = metrics.border_box_left(false) + metrics.border_box_right(false);
            content_inline_size = Some((forced - offsets).max(CssPixels::default()));
            forced_by_table_wrapper = true;
        }
        if let Some(content_inline_size) = content_inline_size {
            let avoids_floats = opportunity.is_some();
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
        let content_inline_size =
            content_inline_size.unwrap_or_else(|| self.metrics_of(sized_child).content_inline_size());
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
        content_inline_size: &mut Option<CssPixels>,
    ) -> CssPixels {
        let node = sized_child.facts.node();
        let alignment = self.prefixed_block_alignment(node);
        // https://drafts.csswg.org/css2/#floats
        // If necessary, implementations should clear the said element by placing it below any preceding floats, but may
        // place it adjacent to such floats if there is sufficient space.
        loop {
            let metrics = self.metrics_of(sized_child);
            let (border_box_block_size, block_size_is_unresolved) =
                self.block_extent_of_box_avoiding_floats(sized_child);
            let candidate_border_box_inline_size = content_inline_size.unwrap_or_else(|| metrics.content_inline_size())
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
            // A saturated content offset can leave the border edge in the same band, even if the local offset grew.
            if position.y - metrics.border_box_top(false) <= border_box_block_offset_in_root {
                break;
            }
            // Deliberately re-run inline sizing after every band descent,
            // without committing: only the winning candidate is committed.
            let opportunity = self.float_reduced_inline_opportunity(sized_child, available_space, position, true);
            *content_inline_size = self.resolve_root_inline_metrics_and_content_size(
                sized_child,
                available_space,
                constraints,
                opportunity,
            );
        }
        content_block_offset
    }

    pub(crate) fn block_offset_adjustment_from_pending_ancestor_block_start_margins(&self, node: Node) -> CssPixels {
        // Lines and reused children of the same block container can ask for the same adjustment.
        if let Some((previous, adjustment)) = self.last_margin_adjustment.get()
            && previous == node
        {
            return adjustment;
        }
        let adjustment = self
            .block_offset_adjustment_from_pending_ancestor_block_start_margins_where_innermost_group_holds(node, None);
        self.last_margin_adjustment.set(Some((node, adjustment)));
        adjustment
    }

    /// As [`Self::block_offset_adjustment_from_pending_ancestor_block_start_margins`], with
    /// `margins_of_innermost_group` as what the open top margin group of the innermost margin state holds, where it
    /// has one and they are given.
    fn block_offset_adjustment_from_pending_ancestor_block_start_margins_where_innermost_group_holds(
        &self,
        node: Node,
        margins_of_innermost_group: Option<CollapsedMargins>,
    ) -> CssPixels {
        let mut adjustment = CssPixels::default();
        self.for_each_pending_ancestor_block_start_margin(
            margins_of_innermost_group,
            |block_container, adjustment_of_group| {
                if self.is_inclusive_ancestor_of(block_container, node) {
                    adjustment += adjustment_of_group;
                }
            },
        );
        adjustment
    }

    /// Calls `callback` with each block container whose pending block-start margins move its descendants, and how far
    /// they move them, from the innermost out. `margins_of_innermost_group` is as in
    /// [`Self::block_offset_adjustment_from_pending_ancestor_block_start_margins_where_innermost_group_holds`].
    fn for_each_pending_ancestor_block_start_margin(
        &self,
        mut margins_of_innermost_group: Option<CollapsedMargins>,
        mut callback: impl FnMut(Node, CssPixels),
    ) {
        let states = self.margin_states.borrow();
        // NB: Contents that join the top margin group of their enclosing margin state hold their margins until they are
        //     laid out, so the group they join collapses theirs too.
        let mut margins_joining_enclosing_group = CollapsedMargins::default();
        // NB: This runs for many boxes, over the margin states of all their ancestors, so it walks them from the
        //     innermost out with the enclosing one at hand instead of looking that up by index.
        let mut states_from_innermost = states.iter_from_innermost().peekable();
        while let Some(state) = states_from_innermost.next() {
            let margins_of_group_given = margins_of_innermost_group.take();
            let Some(mut group) = state.top_margin_group else {
                continue;
            };
            if group.open
                && let Some(margins) = margins_of_group_given
            {
                group.margins = margins;
            }
            if group.joins_enclosing_group {
                margins_joining_enclosing_group = margins_joining_enclosing_group.collapsed_with(group.margins);
                continue;
            }
            let margins_before_block_container = states_from_innermost
                .peek()
                .map_or_else(CollapsedMargins::default, |enclosing| enclosing.margins_since_reset);
            if !group.pinned_by_clearance {
                let adjustment_of_group = margins_before_block_container
                    .collapsed_with(group.margins)
                    .collapsed_with(margins_joining_enclosing_group)
                    .collapsed_margin()
                    - margins_before_block_container.collapsed_margin();
                // NB: Most groups hold no margin, and the walk up the ancestors costs much more than this sum.
                if adjustment_of_group != CssPixels::default() {
                    callback(state.block_container, adjustment_of_group);
                }
            }
            margins_joining_enclosing_group = CollapsedMargins::default();
        }
    }

    pub(super) fn pending_margin_before_inline_content(&self) -> CssPixels {
        self.margin_state().pending_margin_for_next_box()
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

    pub(crate) fn append_floating_boxes(
        &self,
        floating_boxes: impl IntoIterator<Item = FloatingBox, IntoIter: ExactSizeIterator>,
    ) {
        let floating_boxes = floating_boxes.into_iter();
        if floating_boxes.len() == 0 {
            return;
        }
        let first = self.floating_box_count();
        self.floats.borrow_mut().extend(floating_boxes);
        self.update_lowest_floating_descendant_bottom_margin_edge();
        if self.float_bands_are_current() {
            for (index, &floating_box) in self.floats.borrow().iter().enumerate().skip(first) {
                self.add_float_to_bands(index, floating_box);
            }
        } else {
            self.rebuild_float_bands();
        }
    }

    /// Notes what clearing floats reads of them for `node`, a block-level box at `flow_position`, or a line where none.
    fn note_float_read_to_clear(
        &self,
        node: Node,
        flow_position: Option<CssPixels>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) {
        self.note_float_read_from(
            containing_block_position_in_root.y
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                + flow_position.map_or(CssPixels::default(), |position| position.min(CssPixels::default())),
        );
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
        self.note_float_read_to_clear(
            node,
            inline_context.is_none().then_some(flow_position),
            containing_block_position_in_root,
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
            .iter_from_innermost()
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
        self.resolve_used_block_size_if_not_treated_as_auto(sized_child, available_space, constraints);
        // NOTE: Flex containers with an automatic block size are treated as max-content, so resolve it early.
        if sized_child.facts.has_auto_content_box_size() || sized_child.facts.style().display().is_flex_inside() {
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
        let node = sized_child.facts.node();
        let mut automatic_block_size = None;
        // NB: Tables set their block size during their run in every case.
        if !sized_child.facts.style().display().is_table_inside() {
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
                available_space,
                constraints,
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
        let facts = self.facts(node);
        let sized_box = ChildSizedHere::laid_out_in(&facts, &cells);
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
            let space_available_for_contents = if facts.is_anonymous_box() {
                input.available_space
            } else {
                cells.available_inner_space_or_constraints_from(input.available_space)
            };
            // NB: The input of the contents doesn't depend on what their block-axis percentage insets resolve against.
            let input_of_contents = self
                .child_space(
                    BlockContainer {
                        node,
                        cells,
                        percentage_block_insets_have_definite_basis: false,
                    },
                    input.containing_block_constraints,
                    space_available_for_contents,
                )
                .layout_input();
            let content_inline_size = cells.content_inline_size();
            for child in self.children(node) {
                let child_facts = self.facts(child);
                let child_style = child_facts.style();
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
        // NB: A margin can take the box up beside floats that the flow is already past, which it then reads, also where
        //     no float is on a side it clears yet, as one placed there before the box would give it clearance.
        if without_clearance.flow_position < flow_position {
            self.note_float_read_from(
                containing_block_position_in_root.y
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
                    + without_clearance.flow_position,
            );
        }
        if !self.has_float_on(cleared_sides) {
            return None;
        }
        self.flow_position_past_floats_on(
            node,
            cleared_sides,
            &without_clearance,
            containing_block_position_in_root,
        )
        .map(|position| (position, without_clearance.margins_of_box))
    }

    /// Whether a float is placed, or deferred, on one of `sides`, which a box that clears them may get clearance from.
    fn has_float_on(&self, sides: FloatSides) -> bool {
        let deferred_float_sides = if self.run.fragmentainer.is_some() {
            self.deferred_float_sides.get()
        } else {
            0
        };
        (sides.left && (self.lowest_left_margin_edge.get().is_some() || deferred_float_sides & 1 != 0))
            || (sides.right && (self.lowest_right_margin_edge.get().is_some() || deferred_float_sides & 2 != 0))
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
        self.prefixed_block_alignment_in(node, self.containing_block(node), self.style(node))
    }

    fn prefixed_block_alignment_in(
        &self,
        node: Node,
        containing_block: Node,
        style: StyleValues<'_>,
    ) -> Option<box_alignment::SelfAlignment> {
        use box_alignment::{AxisDirections, OverflowSafety, SelfKeyword};
        let facts = self.facts(containing_block);
        let container = facts.style();
        let directions = || AxisDirections {
            self_start_is_low: geometry::start_is_low_side_in_frame(
                self.run.pass.frame,
                style.writing_mode(),
                style.direction(),
                true,
            ),
            ..AxisDirections::of(container.direction() != direction::RTL, Some(true))
        };
        let margins_are_auto = style.margin_left().is_auto() || style.margin_right().is_auto();

        // https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements
        // The element is expected to be positioned in the inline direction as is normal for blocks (e.g., taking into
        // account margins and the 'justify-self' property).
        if !margins_are_auto && facts.rendered_legend() == node {
            let (keyword, safety) = SelfKeyword::justify_self_of(*style, Some(*container));
            if !matches!(
                keyword,
                SelfKeyword::Normal | SelfKeyword::Stretch | SelfKeyword::Baseline
            ) {
                return Some(keyword.resolve(safety, directions()));
            }
            // AD-HOC: A legend without a justify-self of its own aligns by its text-align, which it inherits from its
            //         fieldset, as pages expect.
            let legend_keyword = match style.text_align() {
                text_align::LEFT => Some(SelfKeyword::Left),
                text_align::CENTER => Some(SelfKeyword::Center),
                text_align::RIGHT => Some(SelfKeyword::Right),
                _ => None,
            };
            if let Some(legend_keyword) = legend_keyword {
                return Some(legend_keyword.resolve(OverflowSafety::Safe, directions()));
            }
        }

        let legacy_keyword = match container.text_align() {
            text_align::_WEBKIT_LEFT => Some(SelfKeyword::Left),
            text_align::_WEBKIT_CENTER => Some(SelfKeyword::Center),
            text_align::_WEBKIT_RIGHT => Some(SelfKeyword::Right),
            _ => None,
        };
        legacy_keyword.filter(|_| !margins_are_auto).map(|legacy| {
            let (keyword, safety) = SelfKeyword::justify_self_of(*style, Some(*container));
            if keyword == SelfKeyword::Normal {
                legacy.resolve(OverflowSafety::Safe, directions())
            } else {
                keyword.resolve(safety, directions())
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
        let node = sized_child.facts.node();
        let metrics = self.metrics_of(sized_child);
        let alignment = self.prefixed_block_alignment(node);
        let available_inline_size = available_space.inline_size.to_px_or_zero();
        let space = if self.box_should_avoid_floats_because_it_establishes_fc(sized_child) {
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
        let marker = self.facts(list_item.node).list_item_marker();
        let marker = self.layout_outside_marker(run, list_item, marker)?;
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
        marker: Node,
    ) -> (Option<LaidOutOutsideMarker>, Option<OutsideMarkerLine>) {
        let previous = self.outside_marker_line.get();
        let marker = self.layout_outside_marker(run, list_item, marker);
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
        // NB: The marker's extents lie around its first baseline, the dominant baseline of its line, which the strut's
        //     dominant baseline lines up with.
        let strut_ascent = line_builder::LineBuilder::baseline_for_style(style, style.line_height())
            - formatting_context::distance_from_alphabetic_to_dominant_baseline(style);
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
        marker: Node,
    ) -> Option<LaidOutOutsideMarker> {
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
        let end_spacing = if super::generated_content::marker_shows_predefined_symbol(*marker_style, *list_item_style) {
            // INTEROP: The letter-spacing and word-spacing of the list item don't move its symbol away in other engines,
            //          so what they add between the symbol and the list item is left out.
            // NB: Negative spacing that leaves the marker no size at all doesn't show in its size.
            let spacing_after_symbol = if marker_inline_size == CssPixels::default() {
                CssPixels::default()
            } else {
                let letters_after_symbol = if list_item_style.direction() == direction::LTR {
                    2
                } else {
                    1
                };
                marker_style.letter_spacing() * letters_after_symbol + marker_style.word_spacing()
            };
            CssPixels::from_integer(generated_content::PREDEFINED_SYMBOL_MARKER_END_SPACING)
                .scaled(f64::from(marker_style.effective_zoom()))
                - spacing_after_symbol
        } else if generated_content::marker_shows_list_style_image(*marker_style) {
            CssPixels::from_integer(generated_content::IMAGE_MARKER_END_SPACING)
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

    pub(super) fn subgrid_parent_for_fieldset_content(
        &self,
        child: Node,
    ) -> Option<grid_formatting_context::SubgridParent<'pass>> {
        let parent = self.fieldset_subgrid_parent?;
        if self.facts(self.run.box_).fieldset_content_wrapper() != Some(child) {
            return None;
        }
        let cells = &self.root_cells;
        let edges = geometry::Sides {
            top: cells.margin_box_top(false) + self.block_offset_of_current_block_container.get().unwrap_or_default(),
            right: cells.margin_right + cells.border_box_right(false),
            bottom: cells.margin_box_bottom(false),
            left: cells.margin_left + cells.border_box_left(false),
        };
        Some(parent.for_fieldset_content(self.run.pass.frame, edges))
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
            sized_child.facts.node(),
            input,
            self.metrics_of(sized_child),
            self.take_table_inline_layout_of(sized_child.facts.node()),
            force_independent_context_run,
            block_container.percentage_block_insets_have_definite_basis,
        );
        layout.report_percentage_block_size_dependency_of(run, sized_child.facts.node());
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
        if let Some(basis) = self.table_cell_basis_of_children_of(containing_block) {
            self.adjust_child_input_for_table_cell(node, basis, input);
        }
    }

    /// What the children of `containing_block` resolve percentages against where it is a table cell with a length
    /// height, or an anonymous box in one, as `adjust_child_input_for_table_cell` gives each child.
    pub(super) fn table_cell_basis_of_children_of(&self, containing_block: &BlockContainer) -> Option<TableCellBasis> {
        if self.run.pass.document_in_quirks_mode {
            return None;
        }
        let mut cell = containing_block.node;
        loop {
            if cell.is_invalid() {
                return None;
            }
            let facts = self.facts(cell);
            if facts.is_table_cell() {
                break;
            }
            if !facts.is_anonymous() {
                return None;
            }
            cell = self.containing_block(cell);
        }
        let metrics = if cell == containing_block.node {
            &containing_block.cells
        } else if cell == self.run.box_ {
            &self.root_cells
        } else {
            return None;
        };
        let cell_style = self.style(cell);
        if !cell_style.height().is_length() {
            return None;
        }
        // https://drafts.csswg.org/css-tables-3/#row-layout
        // AD-HOC: Row layout gives a replaced descendant with a percentage height an automatic height while the
        //         row is measured. For web compatibility, it resolves against the cell's specified height instead,
        //         before the rows are sized and after.
        let mut basis_of_replaced_boxes = cell_style.height().to_px(CssPixels::default());
        if cell_style.box_sizing() == box_sizing::BORDER_BOX {
            let collapsed = metrics.uses_collapsing_borders_model;
            basis_of_replaced_boxes -= metrics.border_box_top(collapsed) + metrics.border_box_bottom(collapsed);
        }
        Some(TableCellBasis {
            basis_of_replaced_boxes: basis_of_replaced_boxes.max(CssPixels::default()),
            cell_has_definite_block_size: metrics.has_definite_block_size,
        })
    }

    fn adjust_child_input_for_table_cell(&self, node: Node, cell_basis: TableCellBasis, input: &mut LayoutInput) {
        let facts = self.facts(node);
        if !facts.is_box() || facts.is_absolutely_positioned() {
            return;
        }
        let basis = if facts.is_replaced_box() {
            cell_basis.basis_of_replaced_boxes
        } else if !cell_basis.cell_has_definite_block_size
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

    fn child_space(
        &self,
        containing_block: BlockContainer,
        containing_constraints: ContainingBlockConstraints,
        available_space: AvailableSpace,
    ) -> ChildSpace {
        let sizing = self.sizing();
        let containing_block_constraints = sizing.constraints_for_child_context(
            containing_block.node,
            &containing_block.cells,
            containing_constraints,
        );
        let mut available_space = available_space;
        if self.facts(containing_block.node).is_anonymous_button_content_box()
            && let Some(block_size) = containing_block_constraints.percentage_basis_block_size
        {
            // NB: Percentage heights inside the anonymous content box use the button's height, including during
            //     intrinsic measurement of the content box itself.
            available_space.block_size = AvailableSize::definite(block_size);
        }
        ChildSpace {
            available_space,
            constraints: containing_block_constraints,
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
        Some(self.block_level_box_outcome(node, block_container, containing_block_position_in_root, laid_out))
    }

    fn block_level_box_outcome(
        &self,
        node: Node,
        block_container: BlockContainer,
        containing_block_position_in_root: FfiCssPixelPoint,
        laid_out: LaidOutBlockLevelBox,
    ) -> BlockLevelBoxOutcome {
        let content_offset = laid_out.content_offset.unwrap_or_default();
        let laid_out_box = laid_out.laid_out_box;
        let cells = laid_out_box.cells;
        let content_baselines = laid_out_box.baselines;
        let baselines_in_containing_block = laid_out
            .baselines_given_from_content_top
            .unwrap_or_else(|| self.baselines_child_gives_container_from_content_top(node, &cells, content_baselines))
            .moved_down_by(content_offset.y);
        if baselines_in_containing_block.first.is_some() {
            self.outside_marker_line.set(None);
        }
        let outcome = BlockLevelBoxOutcome {
            content_offset,
            is_placed: laid_out.content_offset.is_some(),
            cells,
            collapses_through: laid_out.collapses_through,
            is_invisible_for_line_clamp: laid_out.fragment_facts.show.is_invisible_for_line_clamp,
            has_unbreakable_lines: laid_out.has_unbreakable_lines,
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
        outcome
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
            // Only a run that builds fragments needs to register the static position.
            self.run.fragments?;
            debug_assert!(!facts.is_leading_static_position_marker());
            // The static position sits where the next in-flow box would be placed, so the
            // collapsed margin pending from preceding siblings applies to it as well.
            let block_offset = self.flow_position() + self.margin_state().pending_margin_for_next_box();
            self.register_contained_abspos_child(node, block_offset, block_container);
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
        let context = formatting_context::formatting_context_type_created_by_box(facts);
        let has_independent_formatting_context = context.is_some();
        let sizing = if has_independent_formatting_context || !facts.is_block_container() {
            InFlowBlockSizing::default()
        } else {
            self.in_flow_block_sizing(node, &facts, block_container.node, &input)
        };
        let cells_of_child = self.initial_block_cells(node, &sizing, &input);
        let sized_child = if has_independent_formatting_context {
            ChildSizedHere::ahead_of_its_run(&facts, &cells_of_child)
        } else {
            ChildSizedHere::laid_out_in(&facts, &cells_of_child)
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
            let clone = sizing_context::is_plain_auto(facts.style().height())
                && facts.style().misc_layout().box_decoration_break
                    == crate::css::css_enums::box_decoration_break::CLONE;
            self.update_cells_of(sized_child, |cells| {
                cells.margin_top = CssPixels::default();
                if !clone {
                    continuation_padding_top = cells.padding_top;
                    cells.border_top = CssPixels::default();
                    cells.padding_top = CssPixels::default();
                }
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

        let mut in_flow_reuse = None;
        // A float can change both the position and the available width of an independent block.
        let can_reuse_independent_block = context == Some(formatting_context::FormattingContextType::Block)
            && facts.data().kind.get() == NodeKind::BlockContainer
            && self.run.fragmentainer.is_none()
            && interrupted_inline_content.is_none()
            && !self.has_floating_boxes();
        if (!has_independent_formatting_context || can_reuse_independent_block)
            && (self.run.fragmentainer.is_some() || self.position_is_final_for_floats())
            && Self::in_flow_child_may_keep_layout(&facts, containing_line_box_fragment, continuation.is_some())
        {
            if let Some(column) = self
                .run
                .fragmentainer
                .as_ref()
                .filter(|column| !column.keeps_box_layouts)
            {
                if let Some(layout) = column.box_layouts.layout_of(node)
                    && let Some(placed_child) = self.place_column_layout_if_it_stands(
                        &layout,
                        node,
                        block_container,
                        containing_block_position_in_root,
                        fragment_facts,
                    )
                {
                    return Some(placed_child);
                }
            } else {
                in_flow_reuse = self.probe_in_flow_reuse(node, block_container.node, containing_block_position_in_root);
            }
        }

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
        let block_start_margin_is_quirky = facts.has_quirky_block_start_margin();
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
        if let Some(memo_to_keep) = &mut in_flow_reuse {
            memo_to_keep.float_reads_before_child =
                memo_to_keep.float_reads_before_child.including(self.float_reads.take());
        }
        self.margin_state_mut().update_open_top_margin_group();

        let style = facts.style();
        // With automatic height, no aspect ratio and no quirks there is no block
        // size to resolve before the contents. A continuation has no definite size either.
        let block_size_is_definite_from_aspect_ratio =
            !sizing.sizes_to_contents && self.resolve_block_size_known_ahead_of_contents(sized_child, &input);

        if !has_independent_formatting_context && !facts.is_block_container() {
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
                collapses_through: margins_can_collapse_through_box_itself(facts, introduced_clearance, || {
                    self.cells_laid_out_here(sized_child).border_box_block_size(false)
                }),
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
                sizing,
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
        continuation: Option<&std::rc::Rc<fragmentation::BlockBreakToken>>,
    ) -> IndependentBlockLayout {
        let node = sized_child.facts.node();
        let available_space = input.available_space;
        let is_table_formatting_context =
            formatting_context::formatting_context_type_created_by_box(*sized_child.facts)
                == Some(formatting_context::FormattingContextType::Table);
        let avoids_floats = flow_places_box
            && self.has_floating_boxes()
            && matches!(available_space.inline_size, AvailableSize::Definite(_))
            && self.box_should_avoid_floats_because_it_establishes_fc(sized_child);
        let column = run
            .fragmentainer
            .filter(|_| flow_places_box && self.allows_unforced_breaks() && self.can_fragment_flow_root(node));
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
                    table_ignores_specified_block_size: is_table_formatting_context
                        && input.sizing.table_ignores_specified_block_size,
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
            let offset = containing_block_rect_in_root_now.y + placement.content_block_offset;
            let (layout, outcome) = if let Some(column) = column {
                let space = fragmentation::FragmentainerSpace {
                    block_size: column.block_size.map(|size| size - offset),
                    fresh_column_block_size: self.fresh_column_block_size.get(),
                    has_content: self.fragmentainer_has_content.get(),
                    break_before_is_avoided: self.break_before_child_is_avoided.get() == Some(node),
                    incoming: continuation.cloned(),
                    ..(*column).clone()
                };
                let (layout, outcome) = formatting_context::run_fragmented_block(
                    run,
                    node,
                    self.metrics_of(sized_child),
                    inside_layout_input,
                    block_container.percentage_block_insets_have_definite_basis,
                    &space,
                );
                (layout, Some(outcome))
            } else {
                (
                    self.layout_inside(run, sized_child, block_container, inside_layout_input, true),
                    None,
                )
            };
            assert!(
                layout.result().is_some(),
                "a block-level box with a formatting context of its own is laid out by its run"
            );
            if !avoids_floats {
                break (layout, pre_run_table_border_box, outcome, offset);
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
            let laid_out_border_rect = CssPixelRect {
                x: containing_block_rect_in_root_now.x + placement.content_inline_offset
                    - cells.border_box_left(collapses_borders),
                y: containing_block_rect_in_root_now.y + placement.content_block_offset
                    - cells.border_box_top(collapses_borders),
                width: cells.border_box_inline_size(collapses_borders),
                height: border_box_block_size,
            };
            if is_measured_over_its_block_size
                || !(self.border_box_overlaps_floats(laid_out_border_rect)
                    || self
                        .border_box_crosses_float_intrusions(laid_out_border_rect, containing_block_rect_in_root_now))
            {
                break (layout, pre_run_table_border_box, outcome, offset);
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
                break (layout, pre_run_table_border_box, outcome, offset);
            }
            *placement = placement_beside_all_floats;
        };
        self.laid_out_block_size_of_box_avoiding_floats.set(None);
        let (layout, border_box, outcome, offset) = laid_out;
        let broken_inside = column.zip(outcome).and_then(|(column, outcome)| {
            column.include_child(&outcome, offset);
            if outcome.overflows && self.fragmentainer_has_content.get() && continuation.is_none() {
                column.request_early_break_before(node, None);
            }
            outcome.outgoing.map(|token| BrokenInside {
                token,
                block_end_of_content: outcome.content_block_end,
            })
        });
        IndependentBlockLayout {
            layout,
            pre_run_table_border_box: border_box,
            broken_inside,
        }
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
            sizing,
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
        let node = sized_child.facts.node();
        let available_space = input.available_space;
        let facts = *sized_child.facts;
        let style = facts.style();
        // We set aside cells ahead of a child's run exactly when it has a formatting
        // context of its own. A child laid out ahead of the walk is always in this flow.
        let has_independent_formatting_context = sized_child.cells_laid_out_here().is_none();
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
        if self.has_floating_boxes() {
            self.update_float_bands();
        }

        let content_block_offset_before_floats =
            block_offset + margin_top + self.metrics_of(sized_child).border_box_top(false);
        let is_list_item_box = facts.is_list_item_box();
        let marker = facts.list_item_marker();

        let mut containing_block_rect_in_root_now =
            self.containing_block_rect(block_container, containing_block_position_in_root);
        // A child in this flow can overlap floats. Only a child laid out in its own
        // formatting context or an outside marker asks where the float bands are.
        if has_independent_formatting_context || !marker.is_invalid() {
            containing_block_rect_in_root_now.y +=
                self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node);
        }

        let InFlowBlockSizing {
            auto_width_basis,
            sizes_to_contents,
        } = sizing;
        // An auto-width block in this flow goes at the original block offset. Only a
        // box that can move down has to check whether it left the top margin group.
        let mut placement = if let Some(available) = auto_width_basis {
            Self::place_auto_width_block(
                self.cells_laid_out_here(sized_child),
                style,
                available,
                content_block_offset_before_floats,
                self.style(block_container.node).direction() == direction::RTL,
            )
        } else {
            self.place_in_flow_box_past_floats(
                sized_child,
                block_container,
                &input,
                content_block_offset_before_floats,
                &mut containing_block_rect_in_root_now,
                &mut top_margins_before_child,
            )
        };
        let content_position_in_root_now = |content_block_offset: CssPixels| FfiCssPixelPoint {
            x: containing_block_rect_in_root_now.x,
            y: containing_block_rect_in_root_now.y + content_block_offset,
        };
        let InFlowBoxPlacement {
            content_inline_offset,
            content_block_offset,
            content_inline_size: content_inline_size_now,
        } = placement;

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
        if !has_independent_formatting_context && !sizes_to_contents {
            self.resolve_block_size_before_contents(
                sized_child,
                available_space_for_block_size_resolution,
                input.containing_block_constraints,
            );
        }

        if !has_independent_formatting_context
            && continuation.is_some()
            && self.cells_laid_out_here(sized_child).has_definite_block_size()
        {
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
                let marker_style = marker_facts.style();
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

        let fresh_column_block_size = self.fresh_column_block_size.get();
        if let Some(size) = fresh_column_block_size
            && is_in_flow_candidate
            && style.misc_layout().box_decoration_break == crate::css::css_enums::box_decoration_break::CLONE
        {
            self.fresh_column_block_size
                .set(Some(size - self.metrics_of(sized_child).border_box_top(false)));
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
        let mut depends_on_percentage_block_size = false;
        let mut broken_inside = None;
        if has_independent_formatting_context {
            // Margins of elements that establish new formatting contexts do not collapse with their in-flow children
            self.margin_state_mut().reset();

            let definite_content_block_size_of_fieldset_to_fill = (container_facts.is_fieldset_box()
                && node_facts::node_is_fieldset_content_wrapper(facts.data(), facts.computed_values_view_if_styled()))
            .then_some(input.containing_block_constraints.percentage_basis_block_size)
            .flatten();
            let IndependentBlockLayout {
                layout,
                pre_run_table_border_box,
                broken_inside: broken,
            } = self.lay_out_child_with_own_formatting_context_past_floats(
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
                continuation.as_ref(),
            );
            broken_inside = broken;
            fragment_facts.breaks.continues_in_next = broken_inside.is_some();
            if let Some(position) = pending_position.as_mut() {
                *position = FfiCssPixelPoint {
                    x: placement.content_inline_offset,
                    y: placement.content_block_offset,
                };
            }
            // The child reported this dependency to its parent. Reusing the placement must report it again.
            depends_on_percentage_block_size = layout.child_depends_on_percentage_block_size();
            let laid_out_box = LaidOutBox::of_layout(&layout);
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
            let space_available_for_children = if facts.is_anonymous_box() {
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
                    Some(self.layout_outside_marker_before_contents(run, node_as_block_container, marker));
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
        if sizes_to_contents {
            let size = self.compute_automatic_block_size_for_block_level_element(
                sized_child,
                available_space_for_block_size_resolution,
                input.containing_block_constraints,
                summary_of_children_laid_out_in_this_flow.as_ref(),
            );
            let resolved = sizing_context::ResolvedBlockSize {
                content_block_size: size,
                makes_block_size_definite: false,
                follows_layout_input: false,
            };
            self.update_cells_of(sized_child, |cells| resolved.apply_to_cells(cells));
            // The setter can still clamp a saturated size even without CSS min/max constraints.
            if self.metrics_of(sized_child).content_block_size != size {
                self.margin_state_mut().box_last_in_flow_child_margin_bottom_collapsed = false;
            }
        } else if !has_independent_formatting_context {
            self.resolve_block_size_after_contents(
                sized_child,
                available_space_for_block_size_resolution,
                input.containing_block_constraints,
                summary_of_children_laid_out_in_this_flow.as_ref(),
            );
        }

        if let Some(continuation) = &continuation
            && !has_independent_formatting_context
        {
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
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref()
            && !has_independent_formatting_context
        {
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
                broken_inside = Some(BrokenInside {
                    token,
                    block_end_of_content: children
                        .expect("a block breaks inside its children")
                        .block_end_of_content(),
                });
            }
        }

        self.break_mode.set(break_mode_outside);
        self.fresh_column_block_size.set(fresh_column_block_size);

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

        if !has_independent_formatting_context {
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
            .map(|summary| std::mem::take(&mut summary.lines))
            .unwrap_or_default();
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
            broken_inside,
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
        in_flow_reuse: Option<MemoToKeep>,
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
            border_box_block_start_in_root,
            has_unbreakable_lines,
            broken_inside,
            fragment_facts,
            introduced_clearance,
            margins_after_clearance,
        } = unplaced;
        let node = sized_child.facts.node();
        let has_independent_formatting_context = laid_out_box_handed_back_by_its_run.is_some();
        // NB: A child its own run laid out has the metrics that run handed back, and any other those of its cells here.
        let metrics = match &laid_out_box_handed_back_by_its_run {
            Some(handed_back) => handed_back.cells,
            None => self.metrics_of(sized_child),
        };
        // https://drafts.csswg.org/css2/#adjoining-margins
        // We already know whether the child established an independent formatting context. Only a block container
        // laid out in this flow can collapse through, and then only if its border box has zero block size and
        // margins collapse through every in-flow child. (See https://github.com/w3c/csswg-drafts/pull/13699.)
        let margins_collapse_through_without_clearance = !has_independent_formatting_context
            && metrics.border_box_block_size(false) == CssPixels::default()
            && summary_of_children_laid_out_in_this_flow
                .as_ref()
                .is_none_or(|children| !children.has_child_whose_margins_do_not_collapse_through);
        // NB: Clearance separates the margins of a box, whatever its contents left of theirs.
        let collapses_through = !introduced_clearance && margins_collapse_through_without_clearance;
        // NB: Clearance goes above the block-start margin of a box, so the margins of a box that would collapse
        //     through it without the clearance still collapse with each other.
        let margins_after_clearance = margins_after_clearance.filter(|_| margins_collapse_through_without_clearance);
        let size_held = self.size_held_by_in_flow_box(
            sized_child,
            &metrics,
            !collapses_through && pending_position.is_some(),
            !has_independent_formatting_context && depends_on_percentage_block_size,
            border_box_block_start_in_root,
        );
        // Placement only reads the collapsed margin we give it. Advance the flow once,
        // now that sizing no longer needs the pending margins of the contents.
        let margins_left_by_contents =
            (!has_independent_formatting_context).then(|| self.leave_margin_state_of_contents(node));
        let border_box_block_end = pending_position.unwrap_or_default().y
            + metrics.content_block_size()
            + metrics.border_box_bottom(metrics.uses_collapsing_borders_model());
        let block_end_margin = self.move_flow_past_block_level_box(
            border_box_block_end,
            margins_left_by_contents.as_ref(),
            collapses_through,
            margins_after_clearance,
            fragment_facts.breaks.continues_in_next,
            metrics.margin_bottom(),
            sized_child.facts.has_quirky_block_end_margin(),
        );

        let placed_child = child_to_place
            .with_offset_from_relatively_positioned_inline_ancestors(
                interrupted_inline_content.map_or(FfiCssPixelPoint::default(), |interrupted| {
                    interrupted.offset_from_relatively_positioned_inline_ancestors
                }),
            )
            .with_block_end_margin_collapsed_in_flow(block_end_margin)
            .with_size_held(size_held);
        let mut deferred_legend = None;
        let placed = match pending_position {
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
            && let Some(block_end) = placed.as_ref().and_then(|placed| placed.abspos_block_end)
        {
            summary.include_placed_child(block_end);
        }
        let content_offset = pending_position.unwrap_or_default();
        let margin_box_block_end = content_offset.y
            + metrics.content_block_size()
            + metrics.margin_box_bottom(metrics.uses_collapsing_borders_model());
        let margins_left_by_contents =
            margins_left_by_contents.map(|margins| margins.with_own_top_margin_group(own_top_margin_group_of_contents));
        let laid_out_box = laid_out_box_handed_back_by_its_run.unwrap_or_else(|| {
            Self::laid_out_box_of_box_laid_out_here(
                sized_child,
                baselines_of_contents_laid_out_in_this_flow.unwrap_or_default(),
            )
        });
        // NB: The flow and the memo of the box both take these, so they are worked out once.
        let baselines_given_from_content_top =
            self.baselines_child_gives_container_from_content_top(node, &laid_out_box.cells, laid_out_box.baselines);
        self.conclude_in_flow_reuse(
            in_flow_reuse,
            sized_child,
            &laid_out_box,
            baselines_given_from_content_top,
            placed.map(|placed| (content_offset, placed)),
            depends_on_percentage_block_size,
            margins_left_by_contents,
            broken_inside.is_some(),
            margins_collapse_through_without_clearance,
            introduced_clearance,
        );
        LaidOutBlockLevelBox {
            broken_inside,
            has_unbreakable_lines,
            collapses_through,
            laid_out_box,
            baselines_given_from_content_top: Some(baselines_given_from_content_top),
            fragment_facts,
            content_offset: pending_position,
            margin_box_block_end: Some(margin_box_block_end),
            collapsed_margin_after_clearance: margins_after_clearance.map(CollapsedMargins::collapsed_margin),
            deferred_legend,
        }
    }

    /// A paragraph laid out ahead of its siblings normally sees no floats. If it wrapped around a
    /// rectangular float last time, try the same exclusion at the new width. The placement walk
    /// checks the actual floats against the ones the lines read in floats_read_by_contents_still_stand().
    fn predict_float_beside_paragraph(
        &self,
        node: Node,
        container: BlockContainer,
        container_inline_start: CssPixels,
    ) -> Option<FloatingBox> {
        let pass = &self.run.pass;
        let store = pass.in_flow_block_cache_store()?;
        let (previous, inline_offset) = pass
            .arena()
            .with_current_committed_fragment_link(node, |link| {
                store.with_memo_shown_by(
                    node.slot_index(),
                    link.fragment.identity,
                    |_| true,
                    |memo| {
                        let [float] = memo.floats_in_reach() else { return None };
                        Some((*float, memo.content_inline_offset))
                    },
                )
            })
            .flatten()?;
        let width = container.cells.content_inline_size;
        if previous.has_shape
            || pass.frame.writing_mode() != writing_mode::HORIZONTAL_TB
            || !self.prepared_inline_content(node, width)?.can_resolve_text_directly
        {
            return None;
        }
        let mut inline_start = container_inline_start + inline_offset;
        if previous.side == FloatSide::Right {
            inline_start += width - fragment_tree::committed_content_size_of(pass, container.node).width;
        }
        let rect = previous
            .margin_box_rect_from_box
            .translated(inline_start, self.margin_state().pending_margin_for_next_box());
        let root_width = self.root_cells.content_inline_size;
        // NB: Only the margin box matters to these lines. Anchor it to the container so it
        //     stays outside the paragraph's margin group. It is an input to this job and must
        //     never be returned as a float the paragraph placed.
        Some(FloatingBox {
            box_: container.node,
            side: previous.side,
            offset_from_edge: if previous.side == FloatSide::Left {
                rect.x
            } else {
                root_width - rect.x
            },
            left_margin_edge_to_content_edge: CssPixels::default(),
            left_content_edge_to_right_margin_edge: rect.width,
            bottom_margin_edge: rect.bottom(),
            margin_box_rect_in_root_coordinate_space: rect,
            containing_block_inline_extent_in_root: (CssPixels::default(), root_width),
            percentage_basis_inline_size: None,
            has_shape: false,
        })
    }

    /// Lays out `node`, an in-flow block container and the first box of this flow, for the walk over its siblings to
    /// place. That walk also works out what `node` clears.
    fn lay_out_child_ahead_of_its_walk(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        block_container: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> OutcomeOfChildLaidOutAhead {
        let facts = self.facts(node);
        let sizing = self.in_flow_block_sizing(node, &facts, block_container.node, &input);
        let cells_of_child = self.initial_block_cells(node, &sizing, &input);
        let sized_child = ChildSizedHere::laid_out_in(&facts, &cells_of_child);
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
            facts.has_quirky_block_start_margin(),
        );
        self.margin_state_mut().update_open_top_margin_group();
        if facts.children_are_inline()
            && !facts.is_list_item_box()
            && facts.style().clear() == clear::NONE
            && let Some(float) =
                self.predict_float_beside_paragraph(node, block_container, containing_block_position_in_root.x)
        {
            self.floats.borrow_mut().push(float);
            *self.pending_margins_of_bands.borrow_mut() = None;
        }
        let float_count_before_box = self.floating_box_count();
        if !sizing.sizes_to_contents {
            self.resolve_block_size_known_ahead_of_contents(sized_child, &input);
        }
        let unplaced = self.lay_out_unplaced_block_level_box(
            run,
            sized_child,
            block_container,
            input,
            containing_block_position_in_root,
            BlockLevelBoxLayoutPrelude {
                sizing,
                ..Default::default()
            },
        );
        OutcomeOfChildLaidOutAhead {
            float_count_before_box,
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
        let facts = sized_child.facts;
        let node = facts.node();
        let box_is_html_element_in_quirks_mode = facts.document_in_quirks_mode()
            && facts.is_html_html_element()
            && crate::layout::sizing_context::is_plain_auto(facts.style().height());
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

    /// Whether this flow's child reads only what its container hands it and the floats placed before it. This
    /// holds for block containers outside line boxes, laid out in one piece.
    fn in_flow_child_may_keep_layout(
        facts: &NodeFacts<'_>,
        containing_line_box_fragment: Option<used_values::LineBoxFragmentCoordinate>,
        continues_from_previous_fragment: bool,
    ) -> bool {
        containing_line_box_fragment.is_none()
            && !continues_from_previous_fragment
            && facts.is_block_container()
            && !facts.is_anonymous_button_content_wrapper()
            && !facts.has_preferred_aspect_ratio()
    }

    /// Whether the position of the next child in the root is final where floats can read it: no float is placed, or no
    /// margin above the child may still grow.
    fn position_is_final_for_floats(&self) -> bool {
        self.floats.borrow().is_empty() || !self.margin_state().has_open_top_margin_group()
    }

    /// The stamp of the walk over the children of `block_container` that hands them `child_space`, under which the
    /// layouts of the children are kept, if they may be: in a walk that builds fragments, or a column's, with no line
    /// clamp or devtools data, of a container that is not a fieldset.
    fn children_stamp_of(
        &self,
        block_container: &BlockContainer,
        first_child: Node,
        child_space: ChildSpace,
    ) -> Option<ChildrenStamp> {
        let store = self.run.pass.in_flow_block_cache_store()?;
        if first_child.is_invalid() {
            store.forget_children_key(block_container.node.slot_index());
            return None;
        }
        if (self.run.fragments.is_none() && self.run.fragmentainer.is_none())
            || self.run.collects_devtools_layout_data()
            || self.is_line_clamp_container
            || self.facts(block_container.node).is_fieldset_box()
        {
            return None;
        }
        let key = in_flow_block_cache::ContainerKey::new(
            &self.run,
            block_container,
            child_space,
            self.table_cell_basis_of_children_of(block_container),
            root_lays_out_content_against_its_own_block_size(&self.sizing(), block_container.node),
        );
        Some(ChildrenStamp {
            container: block_container.node,
            lays_out_content_against_its_own_block_size: key.lays_out_content_against_its_own_block_size,
            stamp: store.stamp_for(block_container.node, key)?,
        })
    }

    /// The stamp of the walk over the children of `block_container`, where it keeps their layouts.
    fn children_stamp_of_walk(&self, block_container: Node) -> Option<ChildrenStamp> {
        self.children_stamp
            .get()
            .filter(|stamp| stamp.container == block_container)
    }

    /// The key of the layout of a child of `block_container` in the flow, whose contents leave out quirky margins where
    /// `contents_ignore_quirky_margins` says so. None where its container keeps no layouts of its children.
    fn in_flow_block_key_of(
        &self,
        block_container: Node,
        contents_ignore_quirky_margins: bool,
    ) -> Option<in_flow_block_cache::InFlowBlockKey> {
        Some(in_flow_block_cache::InFlowBlockKey {
            container_stamp: self.children_stamp_of_walk(block_container)?.stamp,
            incoming_outside_marker_line: self.outside_marker_line.get(),
            contents_ignore_quirky_margins,
        })
    }

    /// Borrow the memo that produced the committed fragment. The lookahead only needs to know
    /// whether the two match. Release the borrow before laying out the child again, since that
    /// can replace the memo.
    fn with_committed_kept_layout_of<R>(
        &self,
        child: Node,
        block_container: Node,
        read: impl FnOnce(&in_flow_block_cache::FlowMemo, &fragment_tree::FragmentLink) -> Option<R>,
    ) -> Option<R> {
        let pass = &self.run.pass;
        let stands = self.memo_stands_here(child, block_container)?;
        let store = pass.in_flow_block_cache_store()?;
        pass.arena()
            .with_current_committed_fragment_link(child, |link| {
                store.with_memo_shown_by(child.slot_index(), link.fragment.identity, stands, |memo| {
                    read(memo, link)
                })
            })
            .flatten()
    }

    /// Whether a memo kept of `child`, a child of `block_container`, stands for a layout of the child here: nothing in
    /// its subtree changed since that layout, and its container and the flow before it hand it the same. None where
    /// the walk keeps no layouts.
    fn memo_stands_here(
        &self,
        child: Node,
        block_container: Node,
    ) -> Option<impl Fn(&in_flow_block_cache::FlowMemo) -> bool> {
        let key = self.in_flow_block_key_of(block_container, self.margin_state().ignores_quirky_margins())?;
        let validity = fc_run_cache::run_root_validity(&self.run.pass, child);
        Some(move |memo: &in_flow_block_cache::FlowMemo| memo.stands_for(validity, &key))
    }

    /// Whether `clean`, the kept layout of `child`, whose memo stands, still holds at the next position in this flow,
    /// where the child gets no clearance.
    fn kept_layout_stands(
        &self,
        child: Node,
        clean: &CleanFlowChild<'_>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> bool {
        let memo = clean.memo;
        // NB: A box that may get clearance from the floats placed is laid out again.
        !self.has_float_on(FloatSides {
            left: memo.holds(FlowMemoFlags::CLEARS_LEFT_FLOATS),
            right: memo.holds(FlowMemoFlags::CLEARS_RIGHT_FLOATS),
        }) && self.position_is_final_for_floats()
            // NB: A column places a kept layout only where no margin above it may still grow or be discarded.
            && (self.run.fragmentainer.is_none()
                || !(self.discard_block_start_margin_of_next_child.get()
                    || self.margin_state().has_open_top_margin_group()))
            && self.floats_read_by_contents_still_stand(child, clean, containing_block_position_in_root)
    }

    /// Place the child if its committed layout still fits here. During verification, undo the
    /// placement so the caller can lay the child out again and compare the results.
    fn place_clean_child_of_walk(
        &self,
        child: Node,
        block_container: Node,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<ChildFold> {
        // NB: Placing a box notes it as an anchor by what the document anchors now, which a change of that need not
        //     mark the box for.
        if self.run.fragmentainer.is_some()
            || !self.run.pass.has_committed_fragment_link(child)
            || self.facts(child).is_anchor_candidate()
        {
            return None;
        }
        self.with_committed_kept_layout_of(child, block_container, |memo, link| {
            let clean = CleanFlowChild {
                memo,
                committed: Some(link),
                inline_size_if_laid_out_ahead: None,
                sizes: BlockAxisSizes::of_link(link, self.run.pass.frame),
            };
            if !self.kept_layout_stands(child, &clean, containing_block_position_in_root) {
                return None;
            }
            let before = self.verifies_reused_layouts.then(|| self.flow_state());
            let placement = self.place_clean_child(child, clean, containing_block_position_in_root, None);
            let fold = placement.fold;
            if let Some(before) = before {
                self.take_back_placement_to_check(child, block_container, before, placement, memo.clone());
            }
            Some(fold)
        })
    }

    /// Collapse the child's block-start margin and return the adjoining margins left by its contents
    /// and the distance from the flow position to its border box.
    fn block_start_of_clean_child(
        margin_state: &mut BlockMarginState,
        child: Node,
        clean: &CleanFlowChild<'_>,
    ) -> (Option<BlockMarginState>, CssPixels) {
        let mut margins_left_by_contents = clean.memo.adjoining_margins(child);
        let block_start_margin = collapse_block_start_margin_of_reused_child(
            margin_state,
            &clean.sizes,
            clean.memo.holds(FlowMemoFlags::HAS_QUIRKY_BLOCK_START_MARGIN),
            margins_left_by_contents.as_mut(),
        );
        (margins_left_by_contents, block_start_margin)
    }

    /// Places `clean`, the kept layout of `child`, a clean child of this flow, at the next position in the flow with
    /// the functions that place a child laid out, and returns where it went. The child gets no clearance there. Where
    /// no box committed its fragment yet, `placed_anew` holds what places the fragment.
    fn place_clean_child(
        &self,
        child: Node,
        clean: CleanFlowChild<'_>,
        containing_block_position_in_root: FfiCssPixelPoint,
        placed_anew: Option<(ChildSizedHere<'_>, BlockContainer, fragment_tree::RunRootFragment)>,
    ) -> PlacementOfCleanChild {
        self.run.pass.layout_trace().reused_in_flow_subtree(child);
        let memo = clean.memo;
        let sizes = &clean.sizes;
        let clears = memo.holds(FlowMemoFlags::CLEARS_LEFT_FLOATS) || memo.holds(FlowMemoFlags::CLEARS_RIGHT_FLOATS);
        if clears {
            self.note_float_read_to_clear(child, Some(self.flow_position()), containing_block_position_in_root);
        }
        // The float check for a new placement needs the pending ancestor margins from before this child.
        let adjustment_for_floats = (placed_anew.is_some() && !self.floats.borrow().is_empty())
            .then(|| self.block_offset_adjustment_from_pending_ancestor_block_start_margins(child));
        let mut states = self.margin_states.borrow_mut();
        let margin_state = &mut states.innermost;
        let block_container = margin_state.block_container;
        let previous_top_margin_group = margin_state.top_margin_group;
        let was_in_open_top_margin_group = margin_state.has_open_top_margin_group();
        let float_read_start_from_border_box =
            memo.float_read_start_after_margins(margin_state.margins_since_reset, was_in_open_top_margin_group);
        let (margins_left_by_contents, block_start_margin) =
            Self::block_start_of_clean_child(margin_state, child, &clean);
        let collapses_through = memo.holds(FlowMemoFlags::COLLAPSES_THROUGH_WITHOUT_CLEARANCE);
        let block_end_margin_collapsed_in_flow = margin_state.collapse_margins_after_block_level_box(
            margins_left_by_contents.as_ref(),
            collapses_through,
            false,
            sizes.margin_bottom,
            memo.holds(FlowMemoFlags::HAS_QUIRKY_BLOCK_END_MARGIN),
        );
        // Only the top margin group of the innermost state contributes to the adjustment.
        // Once it closes, the margins between siblings can change without affecting it.
        if was_in_open_top_margin_group {
            self.last_margin_adjustment.set(None);
        } else {
            debug_assert_eq!(previous_top_margin_group, margin_state.top_margin_group);
        }
        drop(states);

        let content_offset = FfiCssPixelPoint {
            x: memo.content_inline_offset,
            y: self.flow_position() + block_start_margin + sizes.border_box_top(),
        };
        let border_box_block_end = content_offset.y + sizes.content_block_size + sizes.border_box_bottom;
        // Relative insets can depend on the containing block's height even when the box's size does not.
        let relatively_positioned = memo.holds(FlowMemoFlags::RELATIVELY_POSITIONED);
        let depends_on_percentage_block_size = memo.holds(FlowMemoFlags::DEPENDS_ON_PERCENTAGE_BLOCK_SIZE);
        if depends_on_percentage_block_size || relatively_positioned {
            formatting_context::propagate_percentage_block_size_dependency_to_containing_block(
                self.run.state,
                &self.run.pass,
                child,
                depends_on_percentage_block_size,
            );
        }
        let pass = &self.run.pass;
        // NB: The placement the box committed holds what placing it again would decide, as the child and what its
        //     container hands it are the same, apart from the margin the flow leaves past its block end.
        if let Some(link) = clean.committed {
            let mut placement = link.placement.clone();
            placement.set_block_end_margin_collapsed_in_flow(block_end_margin_collapsed_in_flow);
            let offset = if relatively_positioned {
                let insets = placement.insets().in_frame(geometry::Frame::PHYSICAL, pass.frame);
                let used_insets = run_state::UsedInsets {
                    left: insets.left,
                    top: insets.top,
                    ..Default::default()
                };
                let delta = formatting_context::committed_offset_delta_at_placement(
                    &NodeFacts::new(pass, child),
                    used_insets,
                    FfiCssPixelPoint::default(),
                );
                formatting_context::point_add(content_offset, delta)
            } else {
                content_offset
            };
            let link = fragment_tree::PendingLink::new(link.fragment.clone(), offset, pass.frame, placement);
            self.run
                .fragments
                .expect("a walk that places clean children builds fragments")
                .attach_link_of_reused_box(pass, link);
        }
        let mut placed = None;
        if let Some((sized_child, block_container, root)) = placed_anew {
            let metrics = self.metrics_of(sized_child);
            placed = formatting_context::place_child(
                &self.run,
                child,
                formatting_context::PlacedChild::new(fragment_tree::FragmentGeometry {
                    cells: metrics,
                    line_data: root.fragment.line_data.clone(),
                })
                .with_in_flow_box_insets(self.compute_inset(&self.run, child, block_container))
                .with_block_end_margin_collapsed_in_flow(block_end_margin_collapsed_in_flow)
                .with_size_held(self.size_held_by_in_flow_box(
                    sized_child,
                    &metrics,
                    !collapses_through,
                    depends_on_percentage_block_size,
                    adjustment_for_floats.map(|adjustment| {
                        containing_block_position_in_root.y + adjustment + content_offset.y - sizes.border_box_top()
                    }),
                )),
                content_offset,
                None,
                // NB: A balancing probe builds no fragments, so it only finds where the box goes.
                self.run.fragments.is_some().then_some(root),
            );
        }
        if !collapses_through {
            self.block_offset_of_current_block_container
                .set(Some(border_box_block_end));
        }
        // NB: Clearing reads floats from where the border box goes, which a margin can take up beside floats the flow
        //     is already past, as laying the box out notes.
        if clears {
            self.note_float_read_from(
                containing_block_position_in_root.y
                    + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(child)
                    + content_offset.y
                    - sizes.border_box_top(),
            );
        }
        // NB: A band holds the place of a float with the block-start margins that were pending above it when the band
        //     was made. The margins the contents of this child left only count from here on, so the bands of the
        //     floats it brought back are made again.
        self.append_floating_boxes(memo.floats_placed_by_contents().iter().map(|placed_float| {
            // NB: The shape is relative to the float and needs no translation.
            if let Some(shape) = &placed_float.shape {
                self.float_shapes
                    .borrow_mut()
                    .insert(placed_float.floating_box.box_, shape.clone());
            }
            placed_float.floating_box.translated(
                containing_block_position_in_root.x + content_offset.x,
                containing_block_position_in_root.y + content_offset.y,
            )
        }));
        // The margin stack ends at the container, so its children share the adjustment.
        self.note_floats_read_by_reused_contents(
            block_container,
            &clean,
            float_read_start_from_border_box,
            content_offset,
            containing_block_position_in_root,
            was_in_open_top_margin_group,
        );
        self.outside_marker_line.set(memo.outgoing_outside_marker_line());
        let baselines = memo.baselines_from_content_top().moved_down_by(content_offset.y);
        PlacementOfCleanChild {
            placed,
            content_offset,
            fold: ChildFold {
                is_placed: true,
                border_box_block_end,
                margin_bottom: sizes.margin_bottom,
                collapses_through,
                is_invisible_for_line_clamp: false,
                collapsed_margin_after_clearance: None,
                is_in_flow: true,
                is_list_item_marker: false,
                gives_container_baselines: memo.holds(FlowMemoFlags::GIVES_CONTAINER_BASELINES),
                baselines_in_containing_block: baselines,
            },
        }
    }

    /// What placing a child from its kept layout changes of the flow, as it is now.
    fn flow_state(&self) -> FlowState {
        FlowState {
            flow_position: self.flow_position(),
            margin_state: self.margin_state().clone(),
            outside_marker_line: self.outside_marker_line.get(),
            float_count: self.floating_box_count(),
            float_reads: self.float_reads.get(),
            percentage_block_size_dependencies: self.run.state.percentage_block_size_dependencies_so_far(),
            trace_line_count: self.run.pass.layout_trace().line_count(),
        }
    }

    /// Takes back `placed`, what placing the kept layout of `child`, a child of `block_container`, gave where the flow
    /// was as `before`, so that the walk lays the child out and places it again, and keeps what the check compares with
    /// what that leaves. The check puts back the memos of a child whose box committed its fragment.
    ///
    /// NB: The check covers what placing a child from a layout made ahead adds to laying it out: placing the fragment
    ///     of such a layout notes the box as placed in the run, which nothing takes back, so that placement places no
    ///     fragment and the check compares no link. Nor does it compare the fragment of that layout with the one laying
    ///     the child out again gives: only placing a fragment completes it, as placing lays out the absolutely
    ///     positioned boxes the run hands it and a url() clip path into it. The layouts columns keep are not checked
    ///     here: a column notes how far their contents reach, which nothing takes back, and the run that lays every
    ///     column afresh checks them.
    fn take_back_placement_to_check(
        &self,
        child: Node,
        block_container: Node,
        before: FlowState,
        placed: PlacementOfCleanChild,
        memo: in_flow_block_cache::FlowMemo,
    ) {
        // Check the restored shapes before the next layout of the child replaces them.
        for placed_float in memo.floats_placed_by_contents() {
            if let Some(shape) = &placed_float.shape {
                assert_eq!(
                    self.float_shapes.borrow().get(&placed_float.floating_box.box_),
                    Some(shape),
                    "placing {child:?} again did not restore its float shape"
                );
            }
        }
        let link = self
            .run
            .fragments
            .and_then(|fragments| fragments.detach_last_link_attached_for(child, block_container));
        let check = Box::new(CleanChildToCheck {
            memo,
            memos_left: self
                .run
                .pass
                .in_flow_block_cache_store()
                .filter(|_| link.is_some())
                .map(|store| store.kept_memos(child.slot_index())),
            link,
            after: self.flow_state(),
            floats_placed: self.take_floating_boxes_from(before.float_count),
            placed,
            float_count_before: before.float_count,
            trace_line_count_before: before.trace_line_count,
        });
        self.run
            .state
            .put_back_percentage_block_size_dependencies(before.percentage_block_size_dependencies);
        self.block_offset_of_current_block_container
            .set(Some(before.flow_position));
        *self.margin_state_mut() = before.margin_state;
        self.outside_marker_line.set(before.outside_marker_line);
        self.float_reads.set(before.float_reads);
        self.clean_children_to_check.borrow_mut().push((child, check));
    }

    /// The check of `child`, whose placement from a kept layout was taken back.
    fn clean_child_to_check(&self, child: Node) -> Option<Box<CleanChildToCheck>> {
        if !self.verifies_reused_layouts {
            return None;
        }
        let mut to_check = self.clean_children_to_check.borrow_mut();
        to_check
            .last()
            .is_some_and(|(node, _)| *node == child)
            .then(|| to_check.pop().expect("checked above").1)
    }

    /// Checks that laying out and placing `child`, a child of `block_container`, again, which gave `fold` and put its
    /// content box at `content_offset`, left what placing it from its kept layout left, and kept the same layout
    /// again. The memos the store keeps of the child, and the trace, are as placing the child left them.
    // NB: Kept out of the walk over the children of a block container, whose frame each nesting level of blocks
    //     stacks once.
    #[cold]
    #[inline(never)]
    fn check_clean_child(
        &self,
        child: Node,
        block_container: Node,
        check: Box<CleanChildToCheck>,
        fold: Option<ChildFold>,
        content_offset: Option<FfiCssPixelPoint>,
    ) {
        let CleanChildToCheck {
            memo,
            placed,
            link,
            after,
            float_count_before,
            trace_line_count_before,
            floats_placed,
            memos_left,
        } = *check;
        let fragments = self
            .run
            .fragments
            .expect("a walk that places clean children builds fragments");
        if let Some(link) = &link {
            let differences = fragments
                .with_last_link_attached_for(child, block_container, |attached| attached.differences_from(link));
            assert!(
                differences.as_ref().is_some_and(Vec::is_empty),
                "placing {child:?} again attaches another link than laying it out does: {differences:?}"
            );
        }
        assert_eq!(
            content_offset,
            Some(placed.content_offset),
            "placing {child:?} again puts it elsewhere than laying it out does"
        );
        assert_eq!(
            fold,
            Some(placed.fold),
            "placing {child:?} again folds otherwise into its container than laying it out does"
        );
        assert_eq!(
            self.flow_position(),
            after.flow_position,
            "placing {child:?} again moves the flow elsewhere than laying it out does"
        );
        assert_eq!(
            *self.margin_state(),
            after.margin_state,
            "placing {child:?} again leaves other margins than laying it out does"
        );
        assert!(
            self.outside_marker_line.get() == after.outside_marker_line,
            "placing {child:?} again leaves another outside marker line than laying it out does"
        );
        assert_eq!(
            self.floats.borrow()[float_count_before..],
            floats_placed[..],
            "placing {child:?} again brings back other floats than laying it out places"
        );
        let float_reads = self.float_reads.get();
        assert!(
            after.float_reads.covers(float_reads),
            "placing {child:?} again notes {:?}, which misses reads of floats that laying it out does: {float_reads:?}",
            after.float_reads
        );
        // NB: A child placed from a layout made elsewhere is placed while its own dependency is tracked.
        let of_boxes_around = |dependencies: &run_state::PercentageBlockSizeDependenciesSoFar| {
            dependencies
                .iter()
                .take_while(|(node, _)| *node != child)
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of_boxes_around(&self.run.state.percentage_block_size_dependencies_so_far()),
            of_boxes_around(&after.percentage_block_size_dependencies),
            "placing {child:?} again reports other percentage block size dependencies than laying it out does"
        );
        let store = self.run.pass.in_flow_block_cache_store();
        match store.and_then(|store| store.kept_memos(child.slot_index())[0].take()) {
            Some(stored) => {
                let differs = stored.differences_from(&memo, child);
                assert!(
                    differs.is_empty(),
                    "laying out {child:?} again keeps another layout than the one placing it again takes: {differs:?}"
                );
            }
            None => assert!(memos_left.is_none(), "laying out {child:?} again keeps no layout of it"),
        }
        if let (Some(store), Some(memos)) = (store, memos_left) {
            store.put_back_memos(child.slot_index(), memos);
        }
        // NB: The box commits the link the placement attached, whose fragment the memos describe, as without the check.
        if let Some(link) = link {
            fragments.detach_last_link_attached_for(child, block_container);
            fragments.attach_link_of_reused_box(&self.run.pass, link);
        }
        if let Some(line_count) = trace_line_count_before {
            self.run.pass.layout_trace().forget_lines_since(line_count);
        }
        self.run.pass.layout_trace().reused_in_flow_subtree(child);
    }

    fn probe_in_flow_reuse(
        &self,
        node: Node,
        block_container: Node,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<MemoToKeep> {
        Some(MemoToKeep {
            key: self.in_flow_block_key_of(block_container, self.margin_state().ignores_quirky_margins())?,
            validity: fc_run_cache::run_root_validity(&self.run.pass, node),
            notes_before_child: self.notes_so_far(),
            float_reads_before_child: self.float_reads.take(),
            float_count_before_child: self.floating_box_count(),
            margins_before_box: self.margin_state().margins_since_reset,
            in_open_top_margin_group: self.margin_state().has_open_top_margin_group(),
            containing_block_position_in_root,
            lowest_column_content_block_end_before_child: self.lowest_column_content_block_end_in_root.take(),
        })
    }

    /// Try a measurement made on another thread only where we would suppress unforced breaks inside the child.
    /// Keep it for subsequent columns only once it has been placed in the measurement walk.
    fn place_column_child_laid_out_ahead(
        &self,
        column: &fragmentation::Fragmentainer<'_>,
        ahead: &mut ChildrenLaidOutAhead,
        node: Node,
        block_container: BlockContainer,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<BlockLevelBoxOutcome> {
        let layout = ahead.take_layout_for(node)?;
        // NB: The positions of out-of-flow children travel with the lines. Keep them
        //     relative to this box until the column places the paragraph.
        let payloads = layout.root.payloads_past_run();
        if !self.fragmentainer_has_content.get()
            || layout.host_findings.is_some()
            || !payloads.anchor_candidates.is_empty()
            || !payloads.inline_containing_block_rects.is_empty()
            || !payloads.abspos_containing_block_info.is_empty()
        {
            return None;
        }
        // A later column must be able to fit all the lines, even in a box with a specified height.
        let last_line = layout.root.fragment.line_data.as_ref()?.lines.last()?;
        if last_line.block_end > layout.kept.cells.content_block_size {
            return None;
        }
        let layout = fragmentation::ColumnBoxLayout {
            block_size_that_stays_unbroken: layout.kept.cells.border_box_block_size(false),
            kept: layout.kept,
            root: layout.root,
        };
        let _percentage_block_size_dependency_tracking = self
            .run
            .state
            .track_percentage_block_size_dependency_while_laying_out(node);
        let placed = self.place_column_layout_if_it_stands(
            &layout,
            node,
            block_container,
            containing_block_position_in_root,
            Default::default(),
        )?;
        self.forget_memo(node);
        column.box_layouts.keep(node, layout);
        Some(self.block_level_box_outcome(node, block_container, containing_block_position_in_root, placed))
    }

    /// Places a child from a measurement of its unbroken contents.
    fn place_column_layout_if_it_stands(
        &self,
        layout: &fragmentation::ColumnBoxLayout,
        node: Node,
        block_container: BlockContainer,
        containing_block_position_in_root: FfiCssPixelPoint,
        fragment_facts: run_state::FragmentFactsDecidedByParent,
    ) -> Option<LaidOutBlockLevelBox> {
        let (content_offset, fold) = self.place_uncommitted_layout_if_it_stands(
            UncommittedChildLayout {
                node,
                kept: layout.kept.clone(),
                root: layout.root.clone(),
                host_findings: None,
            },
            block_container,
            containing_block_position_in_root,
            Some(layout.block_size_that_stays_unbroken),
        )?;
        Some(LaidOutBlockLevelBox {
            content_offset: Some(content_offset),
            margin_box_block_end: Some(fold.border_box_block_end + fold.margin_bottom),
            collapses_through: fold.collapses_through,
            collapsed_margin_after_clearance: None,
            ..LaidOutBlockLevelBox::of_box(
                LaidOutBox {
                    cells: layout.kept.cells,
                    baselines: layout.kept.baselines,
                },
                fragment_facts,
            )
        })
    }

    /// An in-flow child laid out ahead of this walk already has its box metrics and knows what its container
    /// takes from it. Check its position in the flow before doing any sizing in this walk.
    fn place_child_laid_out_ahead(
        &self,
        ahead: &mut ChildrenLaidOutAhead,
        node: Node,
        block_container: BlockContainer,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> Option<ChildFold> {
        let layout = ahead.take_layout_for(node)?;
        let _percentage_block_size_dependency_tracking = self
            .run
            .state
            .track_percentage_block_size_dependency_while_laying_out(node);
        let (_, mut fold) = self.place_uncommitted_layout_if_it_stands(
            layout,
            block_container,
            containing_block_position_in_root,
            None,
        )?;
        if fold.baselines_in_containing_block.first.is_some() {
            self.outside_marker_line.set(None);
        }
        fold.is_invisible_for_line_clamp = self.laying_out_invisible_line_clamp_content.get();
        Some(fold)
    }

    /// Places a layout that no box committed yet, where it stands at the next position in this flow.
    fn place_uncommitted_layout_if_it_stands(
        &self,
        layout: UncommittedChildLayout,
        block_container: BlockContainer,
        containing_block_position_in_root: FfiCssPixelPoint,
        block_size_that_stays_unbroken: Option<CssPixels>,
    ) -> Option<(FfiCssPixelPoint, ChildFold)> {
        let UncommittedChildLayout {
            node,
            kept,
            root,
            host_findings,
        } = layout;
        let fragmentainer = self.run.fragmentainer.as_ref();
        let clean = CleanFlowChild {
            memo: &kept.memo,
            committed: None,
            inline_size_if_laid_out_ahead: fragmentainer.is_none().then_some(kept.cells.content_inline_size),
            sizes: BlockAxisSizes::of_cells(&kept.cells),
        };
        if !self
            .memo_stands_here(node, block_container.node)
            .is_some_and(|stands| stands(clean.memo))
            || !self.kept_layout_stands(node, &clean, containing_block_position_in_root)
        {
            return None;
        }
        if let (Some(fragmentainer), Some(block_size)) = (fragmentainer, block_size_that_stays_unbroken) {
            let block_end = self.border_box_block_start_of_stored_layout_in_root(
                block_container.node,
                node,
                &clean,
                containing_block_position_in_root,
            ) + block_size;
            if fragmentainer.exceeds(block_end) {
                return None;
            }
            // NB: The layout places the box's contents without laying them out, so the column notes how far they reach
            //     here.
            fragmentainer.note_content_block_end(block_end);
        }
        let cells = Cell::new(kept.cells);
        let facts = self.facts(node);
        let sized_child = ChildSizedHere::laid_out_in(&facts, &cells);
        // NB: The placement of a layout made ahead is taken back, and the child laid out and placed again. That layout
        //     has the host hear what it finds, so the host does not hear what the layout made ahead found.
        let before = (self.verifies_reused_layouts && fragmentainer.is_none()).then(|| self.flow_state());
        let margins_before_box = self.margin_state().margins_since_reset;
        let in_open_top_margin_group = self.margin_state().has_open_top_margin_group();
        let notes_before_child = self.notes_so_far();
        if before.is_none() {
            self.run.pass.receive_host_findings(host_findings);
        }
        let placement = self.place_clean_child(
            node,
            clean,
            containing_block_position_in_root,
            before.is_none().then_some((sized_child, block_container, root)),
        );
        let PlacementOfCleanChild {
            content_offset, fold, ..
        } = placement;
        if let Some(before) = before {
            self.take_back_placement_to_check(node, block_container.node, before, placement, kept.memo);
            return None;
        }
        if fragmentainer.is_none() {
            match placement
                .placed
                .filter(|placed| self.layout_may_be_kept(sized_child.facts, placed, notes_before_child, false))
            {
                Some(placed) => self.keep_memo(
                    node,
                    kept.memo
                        .placed_again(placed.fragment.identity, margins_before_box, in_open_top_margin_group),
                ),
                None => self.forget_memo(node),
            }
        }
        Some((content_offset, fold))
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

    /// A paragraph of text and plain inline boxes can't contribute a
    /// collapsing block margin. Its first line can read floats while the
    /// top margin group is still open, but the group won't move the line
    /// relative to the paragraph. Use the actual collapsed margin when
    /// checking how far the floats reach at the new position.
    fn float_reads_move_with_paragraph(&self, node: Node, clean: &CleanFlowChild<'_>) -> bool {
        let Some(inline_size) = clean.inline_size_if_laid_out_ahead else {
            return false;
        };
        let facts = self.facts(node);
        if !facts.children_are_inline() || facts.is_list_item_box() {
            return false;
        }
        self.prepared_inline_content(node, inline_size)
            .is_some_and(|prepared| prepared.can_resolve_text_directly)
    }

    fn prepared_inline_content(
        &self,
        node: Node,
        inline_size: CssPixels,
    ) -> Option<std::sync::Arc<prepared_inline_content::PreparedInlineContent>> {
        let pass = &self.run.pass;
        pass.prepared_inline_content_memos()?
            .kept(node, fc_run_cache::run_root_validity(pass, node), inline_size)
    }

    fn floats_read_by_contents_still_stand(
        &self,
        node: Node,
        clean: &CleanFlowChild<'_>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> bool {
        let memo = clean.memo;
        if memo.holds(FlowMemoFlags::INDEPENDENT_BLOCK) {
            // An independent block checks for floats before closing the top margin group.
            // Moving it into or out of an open group changes which float reads the parent records.
            return !self.has_floating_boxes()
                && memo.holds(FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP)
                    == self.margin_state().has_open_top_margin_group();
        }
        if self.floats.borrow().is_empty() {
            return memo.floats_in_reach().is_empty();
        }
        // NB: Lines that wrapped around the float area of a float with a shape-outside are laid out again, since its
        //     margin box does not tell whether the float area is the same.
        if memo.floats_in_reach().iter().any(|float| float.has_shape) {
            return false;
        }
        if memo.holds(FlowMemoFlags::READ_BEFORE_TOP_MARGINS_SETTLED)
            && (memo.holds(FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP)
                || (memo.margins_before_box() != self.margin_state().margins_since_reset
                    && !self.float_reads_move_with_paragraph(node, clean)))
        {
            return false;
        }
        let Some(read_start_from_border_box) = memo.float_read_start_from_border_box() else {
            return true;
        };
        let border_box_block_start =
            self.border_box_block_start_of_stored_layout_in_root(node, node, clean, containing_block_position_in_root);
        let lowest_margin_edge = self
            .lowest_left_margin_edge
            .get()
            .max(self.lowest_right_margin_edge.get());
        if lowest_margin_edge.is_none_or(|edge| edge <= border_box_block_start + read_start_from_border_box) {
            return memo.floats_in_reach().is_empty();
        }
        self.floats_in_reach_of_contents(
            self.floating_box_count(),
            read_start_from_border_box,
            border_box_block_start,
            containing_block_position_in_root.x + clean.memo.content_inline_offset,
        )
        .as_slice()
            == memo.floats_in_reach()
    }

    fn note_floats_read_by_reused_contents(
        &self,
        block_container: Node,
        clean: &CleanFlowChild<'_>,
        read_start_from_border_box: Option<CssPixels>,
        content_offset: FfiCssPixelPoint,
        containing_block_position_in_root: FfiCssPixelPoint,
        was_in_open_top_margin_group: bool,
    ) {
        let Some(read_start_from_border_box) = read_start_from_border_box else {
            return;
        };
        self.note_float_read_from(
            containing_block_position_in_root.y
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(block_container)
                + content_offset.y
                - clean.sizes.border_box_top()
                + read_start_from_border_box,
        );
        if was_in_open_top_margin_group && clean.memo.holds(FlowMemoFlags::READ_BEFORE_TOP_MARGINS_SETTLED) {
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
                    has_shape: floating_box.has_shape,
                })
            })
            .collect()
    }

    fn flow_position(&self) -> CssPixels {
        self.block_offset_of_current_block_container
            .get()
            .expect("a block container flow cursor is active")
    }

    /// How many abspos containing block contributions the run received so far, and how many findings it noted for the
    /// host.
    fn notes_so_far(&self) -> (u64, u64) {
        (
            self.run.fragments.map_or(0, |fragments| {
                fragments.abspos_containing_block_info_contributions_received()
            }),
            self.run.pass.host_findings_noted_so_far(),
        )
    }

    /// Whether a memo may be kept of the layout that placed `node` as `placed`, where the run had noted
    /// `notes_before_child` before it. Placing the child from a memo attaches the link its box committed and lays out
    /// nothing, so the layout must hand nothing past its fragment, have the host hear nothing, and give the box no
    /// clearance, inset or clip path that placing it resolves anew. An absolutely positioned descendant whose
    /// containing block is outside the box hands it what it needs past the box, so such a layout is not kept.
    fn layout_may_be_kept(
        &self,
        facts: &NodeFacts<'_>,
        placed: &fragment_tree::PlacedFragment,
        notes_before_child: (u64, u64),
        introduced_clearance: bool,
    ) -> bool {
        !placed.exports_payloads
            && !introduced_clearance
            && !node_facts::has_flag(facts.data(), NodeFlag::InsetsUseAnchorFunctions)
            && !facts
                .computed_values_view_if_styled()
                .is_some_and(|style| crate::painting::style_queries::references_svg_resource(style.mask()))
            && self.notes_so_far() == notes_before_child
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
        let Some(block_start_of_reads) = float_reads_of_contents.block_start_in_root else {
            return (None, SmallVec::new());
        };
        let border_box_block_start = containing_block_position_in_root.y
            + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(node)
            + content_offset.y
            - cells.border_box_top(false);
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
    ) -> Vec<PlacedFloat> {
        let shapes = self.float_shapes.borrow();
        self.floats.borrow()[float_count_before_box..]
            .iter()
            .map(|floating_box| PlacedFloat {
                floating_box: floating_box.translated(
                    -(containing_block_position_in_root.x + content_offset.x),
                    -(containing_block_position_in_root.y + content_offset.y),
                ),
                shape: shapes
                    .get(&floating_box.box_)
                    .filter(|_| floating_box.has_shape)
                    .cloned(),
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn conclude_in_flow_reuse(
        &self,
        attempt: Option<MemoToKeep>,
        sized_child: ChildSizedHere<'_>,
        laid_out_box: &LaidOutBox,
        baselines_given_from_content_top: DerivedBaselines,
        placed: Option<(FfiCssPixelPoint, fragment_tree::PlacedFragment)>,
        depends_on_percentage_block_size: bool,
        margins_left_by_contents: Option<BlockMarginState>,
        broke_inside: bool,
        margins_collapse_through_without_clearance: bool,
        introduced_clearance: bool,
    ) {
        let node = sized_child.facts.node();
        let Some(MemoToKeep {
            key,
            validity,
            notes_before_child,
            float_reads_before_child,
            float_count_before_child,
            margins_before_box,
            in_open_top_margin_group,
            containing_block_position_in_root,
            lowest_column_content_block_end_before_child,
        }) = attempt
        else {
            self.forget_memo(node);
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
        let Some((content_offset, placed)) = placed.filter(|(_, placed)| {
            self.layout_may_be_kept(sized_child.facts, placed, notes_before_child, introduced_clearance)
        }) else {
            self.forget_memo(node);
            return;
        };
        let LaidOutBox { cells, baselines } = *laid_out_box;
        let (read_start_from_border_box, floats_in_reach) = self.floats_in_reach_of_contents_laid_out_here(
            node,
            float_reads_of_contents,
            float_count_before_child,
            &cells,
            content_offset,
            containing_block_position_in_root,
        );
        let floats_read_by_contents = in_flow_block_cache::FloatsReadByContents {
            margins_before_box,
            stored_in_open_top_margin_group: in_open_top_margin_group,
            read_before_top_margins_settled: float_reads_of_contents.before_top_margins_settled,
            read_start_from_border_box,
            floats_in_reach,
        };
        let memo = in_flow_block_cache::FlowMemo::new(in_flow_block_cache::FlowMemoParts {
            key,
            validity,
            fragment_identity: placed.fragment.identity,
            flags: self.facts_kept_of_flow_child(
                node,
                depends_on_percentage_block_size,
                margins_collapse_through_without_clearance,
            ),
            content_inline_offset: content_offset.x,
            baselines_from_content_top: baselines_given_from_content_top,
            margins_left_by_contents,
            floats_read_by_contents,
            floats_placed_by_contents: self.floats_placed_by_contents_since(
                float_count_before_child,
                content_offset,
                containing_block_position_in_root,
            ),
            outgoing_outside_marker_line: self.outside_marker_line.get(),
        });
        if let Some(fragmentainer) = self.run.fragmentainer.as_ref() {
            // NB: A column keeps the layout for the columns after it only, and the memo kept across layouts is that of
            //     the latest one.
            self.forget_memo(node);
            if broke_inside || in_open_top_margin_group {
                return;
            }
            let border_box_block_size = cells.border_box_block_size(false);
            let border_box_block_start_in_root = containing_block_position_in_root.y
                + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(self.containing_block(node))
                + content_offset.y
                - cells.border_box_top(false);
            let block_size_that_stays_unbroken = lowest_block_end_of_contents
                .map_or(border_box_block_size, |block_end| {
                    (block_end - border_box_block_start_in_root).max(border_box_block_size)
                });
            fragmentainer.box_layouts.keep(
                node,
                fragmentation::ColumnBoxLayout {
                    kept: KeptLayout { memo, cells, baselines },
                    root: fragment_tree::RunRootFragment::propagating_nothing(placed.fragment),
                    block_size_that_stays_unbroken,
                },
            );
            return;
        }
        self.keep_memo(node, memo);
    }

    /// Drops the memos of `node`, which a layout that builds fragments placed without keeping one: the box may commit
    /// what that layout placed, which the memos kept do not stand for.
    fn forget_memo(&self, node: Node) {
        if self.run.fragments.is_some()
            && let Some(store) = self.run.pass.in_flow_block_cache_store()
        {
            store.remove_entry(node.slot_index());
        }
    }

    /// Keeps `memo` as the latest memo of `node`, whose layout the walk just placed. Placing the child from a memo takes
    /// the placement from the link its box committed, so where that layout placed the committed fragment otherwise, apart
    /// from the margin the flow leaves past it, it keeps nothing and drops the memos kept, as for a layout that keeps no
    /// memo.
    fn keep_memo(&self, node: Node, memo: in_flow_block_cache::FlowMemo) {
        let pass = &self.run.pass;
        let Some(store) = pass.in_flow_block_cache_store() else {
            return;
        };
        let committed = pass.arena().with_current_committed_fragment_link(node, |link| {
            let places_committed_fragment_otherwise = link.fragment.identity == memo.fragment_identity
                && !self.run.fragments.is_some_and(|fragments| {
                    fragments
                        .with_last_link_attached_for(node, self.containing_block(node), |attached| {
                            attached
                                .placement()
                                .places_as_apart_from_margin_collapsed_in_flow(&link.placement)
                        })
                        .unwrap_or(false)
                });
            (link.fragment.identity, places_committed_fragment_otherwise)
        });
        match committed {
            Some((_, true)) => store.remove_entry(node.slot_index()),
            committed => store.store(node.slot_index(), memo, committed.map(|(identity, _)| identity)),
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
        self.update_float_bands();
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
        let sized_child = ChildSizedHere::ahead_of_its_run(&facts, &cells);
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
                && self.box_should_avoid_floats_because_it_establishes_fc(sized_child))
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
        Some(plan.into_shape(&self.run.pass, child, cells.get()))
    }

    /// Whether the layout `child` keeps, as one laid out ahead, is a memo under the stamp of the walk over its
    /// container's children rather than a stored run of its own.
    fn keeps_memo_ahead(&self, child: Node) -> bool {
        let facts = self.facts(child);
        facts.is_box()
            && !facts.is_floating_or_absolutely_positioned()
            && !facts.is_list_item_marker_box()
            && formatting_context::formatting_context_type_created_by_box(facts).is_none()
            && Self::in_flow_child_may_keep_layout(&facts, None, false)
    }

    fn plan_of_child_ahead(
        &self,
        child: Node,
        block_container: BlockContainer,
        child_space: ChildSpace,
        containing_block_position_in_root: FfiCssPixelPoint,
        table_cell_basis: Option<TableCellBasis>,
        in_flow_key: Option<&in_flow_block_cache::InFlowBlockKey>,
    ) -> ChildAheadPlan {
        let mut input = child_space.layout_input();
        if let Some(basis) = table_cell_basis {
            self.adjust_child_input_for_table_cell(child, basis, &mut input);
        }
        let pass = &self.run.pass;
        if self.keeps_memo_ahead(child) {
            let Some(key) = in_flow_key else {
                return ChildAheadPlan::NotEligible;
            };
            if pass.has_committed_fragment_link(child)
                && self
                    .with_committed_kept_layout_of(child, block_container.node, |_, _| Some(()))
                    .is_some()
            {
                return ChildAheadPlan::ReusesStoredLayout;
            }
            let validity = fc_run_cache::run_root_validity(pass, child);
            // OPTIMIZATION: If a descendant reads floats before the top margins settle, a different
            //               incoming margin can make the walk lay out the whole subtree again. Try the
            //               previous sibling's last collapsed margin. The walk checks this guess like
            //               any other float input before using the result.
            let mut margins_before_box = CollapsedMargins::default();
            let previous = pass.previous_sibling(child);
            if !self.facts(child).children_are_inline()
                && !previous.is_invalid()
                && let Some(margin) = pass
                    .arena()
                    .with_current_committed_fragment_link(previous, |link| {
                        link.placement.block_end_margin_collapsed_in_flow()
                    })
                    .flatten()
            {
                margins_before_box = margins_before_box.with_margin(margin);
            }
            return ChildAheadPlan::Job(ChildJobAhead::InFlow(InFlowChildJob {
                child,
                margins_before_box,
                input,
                key: key.clone(),
                validity,
            }));
        }
        let Some(shape) =
            self.run_shape_of_child_ahead(child, block_container, &input, containing_block_position_in_root)
        else {
            return ChildAheadPlan::NotEligible;
        };
        if formatting_context::shape_would_reuse_stored_run(pass, &shape) {
            ChildAheadPlan::ReusesStoredLayout
        } else {
            ChildAheadPlan::Job(ChildJobAhead::Run(shape))
        }
    }

    /// A column measures these lines without breaking them. A paragraph of text, static
    /// inline boxes and out-of-flow markers has no forced breaks or floats inside it.
    fn can_measure_ahead_in_column(&self, child: Node, child_space: ChildSpace) -> bool {
        let facts = self.facts(child);
        self.keeps_memo_ahead(child)
            && facts.children_are_inline()
            && !facts.node_has_size_containment()
            // A job outside a column would balance these lines, unlike the measurement inside it.
            && facts.style().text_wrap_style() != text_wrap_style::BALANCE
            && fragmentation::avoids_column_break_inside(facts.style().break_inside())
            && !facts.insets_use_anchor_functions()
            && !crate::painting::style_queries::references_svg_resource(facts.style().mask())
            && self.prepared_inline_content(child, child_space.constraints.inline_basis())
                .is_some_and(|prepared| prepared.can_measure_as_unbroken_text(&self.run.pass))
    }

    /// Lays out `first_child` and the siblings after it that a block container can lay out on other threads, which the
    /// walk over them then takes.
    fn lay_out_children_ahead_from(
        &self,
        first_child: Node,
        block_container: BlockContainer,
        child_space: ChildSpace,
        containing_block_position_in_root: FfiCssPixelPoint,
        place_before: impl FnOnce(&mut ChildrenLaidOutAhead, Node),
    ) -> ChildrenLaidOutAhead {
        let pass = self.run.pass;
        // Avoid probing clean children and collecting the siblings when we cannot fork them.
        if !parallel_layout::may_fork_siblings(&pass, first_child)
            || pass.lays_out_with_position_option()
            || self.children_stamp_of_walk(block_container.node).is_none()
        {
            return ChildrenLaidOutAhead::default();
        }
        // NB: Sizing a child ahead reads floats only to be repeated when the child is laid out in this flow.
        let float_reads = self.float_reads.get();
        // The container's constraints and the position in the flow are the same for every
        // sibling we plan here. A sibling takes its place only after its own job finishes.
        let table_cell_basis = self.table_cell_basis_of_children_of(&block_container);
        // Each in-flow job starts at the top of the run's root. The root can ignore
        // quirky margins that the placement walk here keeps.
        let measuring_column = self.keeps_column_box_layouts() && self.allows_unforced_breaks();
        let in_flow_key = if self.can_start_in_flow_jobs.get() && (self.run.fragmentainer.is_none() || measuring_column)
        {
            self.in_flow_block_key_of(
                block_container.node,
                self.facts(self.run.box_).ignores_quirky_margins_at_its_edges(),
            )
        } else {
            None
        };
        let plan = |child| {
            self.plan_of_child_ahead(
                child,
                block_container,
                child_space,
                containing_block_position_in_root,
                table_cell_basis,
                in_flow_key.as_ref(),
            )
        };
        // OPTIMIZATION: Probe the first eligible clean sibling of each kind. If it can reuse its layout,
        //               the container inputs are unchanged for the other clean siblings of that kind.
        //               Check memoized layouts separately because stored runs can outlive the walk's stamp.
        // NB: Newly built boxes have no committed fragment even when they aren't marked for layout.
        let store = pass.in_flow_block_cache_store();
        let mut kept_by_kind: [Option<bool>; 2] = [None, None];
        let siblings = pass.siblings_from(first_child, Node::INVALID).filter(|&child| {
            if measuring_column {
                return self.can_measure_ahead_in_column(child, child_space);
            }
            let data = pass.node_data(child);
            if node_facts::has_flag(data, NodeFlag::NeedsLayoutUpdate)
                || !node_facts::has_flag(data, NodeFlag::HasCommittedFragmentLink)
            {
                return true;
            }
            let in_parent_flow = store
                .and_then(|store| {
                    store.laid_out_in_parent_flow(child.slot_index(), fc_run_cache::run_root_validity(&pass, child))
                })
                .unwrap_or_else(|| self.keeps_memo_ahead(child));
            let kept = &mut kept_by_kind[usize::from(in_parent_flow)];
            if let Some(kept) = *kept {
                return !kept;
            }
            let reuses = match plan(child) {
                ChildAheadPlan::ReusesStoredLayout => true,
                ChildAheadPlan::Job(_) => false,
                // This child cannot be a job or answer for a later sibling.
                ChildAheadPlan::NotEligible => return false,
            };
            *kept = Some(reuses);
            !reuses
        });
        let mut jobs: Vec<_> = parallel_layout::fork_candidates(&pass, siblings, |child| child)
            .into_iter()
            .filter_map(|child| match plan(child) {
                ChildAheadPlan::Job(job) => Some(job),
                ChildAheadPlan::ReusesStoredLayout | ChildAheadPlan::NotEligible => None,
            })
            .collect();
        self.float_reads.set(float_reads);
        if ChildJobAhead::should_fork_inside_child(&pass, &jobs) {
            return ChildrenLaidOutAhead::default();
        }
        let has_in_flow_jobs = jobs.iter().any(|job| matches!(job, ChildJobAhead::InFlow(_)));
        let siblings = InFlowSiblings {
            run_root: self.run.box_,
            root_cells: self.root_cells,
            block_container,
            containing_block_inline_position_in_root: containing_block_position_in_root.x,
            treat_block_axis_percentage_insets_as_auto_beyond_root: self
                .run
                .treat_block_axis_percentage_insets_as_auto_beyond_root,
        };
        let lay_out = |jobs: Vec<ChildJobAhead>| {
            let Ok(mut tasks) =
                parallel_layout::lay_out_speculatively_in_parallel(&pass, jobs, ChildJobAhead::child, |pass, job| {
                    job.lay_out(pass, &siblings)
                })
            else {
                return ChildrenLaidOutAhead::default();
            };
            // The walk will retry any child it cannot place. Keep those retries in order too.
            // Children with independent formatting contexts can still run in parallel.
            if !has_in_flow_jobs {
                return ChildrenLaidOutAhead::default();
            }
            if !measuring_column {
                self.can_start_in_flow_jobs.set(false);
            }
            tasks.retain(Option::is_some);
            ChildrenLaidOutAhead {
                tasks: tasks.into_iter(),
            }
        };
        // OPTIMIZATION: Leave a large independent formatting context on the pool
        //               while we place earlier siblings, including any that have
        //               to wrap around floats. An independent run only supplies a
        //               cache entry, so the in-flow results stay in sibling order.
        if has_in_flow_jobs
            && self.run.fragmentainer.is_none()
            && jobs.len() > 1
            && let Some(pool) = parallel_layout::pool_for_sibling_during_placement(&pass)
            && let Some(index) = ChildJobAhead::sibling_to_overlap_with_placement(&pass, &jobs)
        {
            let ChildJobAhead::Run(shape) = jobs.remove(index) else {
                unreachable!()
            };
            let stop = shape.node;
            return parallel_layout::while_laying_out_sibling(&pool, pass, first_child, shape, || {
                let mut ahead = lay_out(jobs);
                place_before(&mut ahead, stop);
                ahead
            });
        }
        lay_out(jobs)
    }

    /// Where the border box of `child` starts in the root, placed with its kept layout `clean` at the next position in
    /// this flow, below the pending block-start margins of the ancestors of `adjusted_for`.
    fn border_box_block_start_of_stored_layout_in_root(
        &self,
        adjusted_for: Node,
        child: Node,
        clean: &CleanFlowChild<'_>,
        containing_block_position_in_root: FfiCssPixelPoint,
    ) -> CssPixels {
        let (_, block_start_margin) = Self::block_start_of_clean_child(&mut self.margin_state().clone(), child, clean);
        containing_block_position_in_root.y
            + self.block_offset_adjustment_from_pending_ancestor_block_start_margins(adjusted_for)
            + self.flow_position()
            + block_start_margin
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
        let child_space = self.child_space(
            block_container,
            input.containing_block_constraints,
            available_space_for_children,
        );
        let saved = self
            .block_offset_of_current_block_container
            .replace(Some(CssPixels::default()));
        let could_start_in_flow_jobs = self.can_start_in_flow_jobs.get();
        let saved_unstamped_container = self.last_unstamped_container.take();
        let first_child = self.run.pass.first_child(block_container.node);
        let saved_children_stamp =
            self.children_stamp
                .replace(self.children_stamp_of(&block_container, first_child, child_space));
        let fragmentainer = self
            .run
            .fragmentainer
            .filter(|_| self.break_mode.get() != BreakMode::NoBreaks);
        let mut fragmentation_state = fragmentainer.as_ref().map(|fragmentainer| {
            self.fragmentation_state(fragmentainer, block_container.node, containing_block_position_in_root.y)
        });
        let mut first_child = fragmentation_state
            .as_ref()
            .and_then(|state| state.resume.as_ref()?.resume_child())
            .unwrap_or(first_child);
        let mut lays_out_children_ahead = fragmentainer.is_none()
            || (self.keeps_column_box_layouts()
                && self.allows_unforced_breaks()
                && fragmentainer.is_some_and(|column| column.incoming.is_none()));
        let mut summary = ChildrenSummary::default();
        let mut deferred_floats = Vec::new();
        if let Some(state) = fragmentation_state.as_mut() {
            for child in std::mem::take(&mut state.deferred_floats) {
                let outcome = self.layout_block_level_box(
                    run,
                    child,
                    block_container,
                    child_space.layout_input(),
                    containing_block_position_in_root,
                    None,
                );
                self.fold_in_child(&mut summary, block_container.node, child, outcome.as_ref());
                if outcome.is_some_and(|outcome| !outcome.is_placed) {
                    deferred_floats.push(child);
                }
            }
        }
        // The tree builder leaves an initial line of static position markers unwrapped.
        // Let inline layout place them before walking the block children.
        if run.fragments.is_some()
            && !first_child.is_invalid()
            && self.facts(first_child).is_leading_static_position_marker()
        {
            first_child = inline_formatting_context::InlineFormattingContext::new_with_rust_parent(
                run,
                block_container,
                child_space.layout_input(),
                containing_block_position_in_root,
                self.run.pass,
                self,
            )
            .place_leading_static_position_markers(first_child);
        }
        // Pause where we can first start jobs. On resuming there, skip the
        // fragmentation and clean-child checks we already made for that child.
        let mut already_probed = Node::INVALID;
        let mut walk = |from: Node, stop: Node, ahead: &mut ChildrenLaidOutAhead| {
            for child in self
                .run
                .pass
                .siblings_from(from, Node::INVALID)
                .take_while(|&child| child != stop)
                .filter(|&child| self.facts(child).is_box())
            {
                if child != already_probed {
                    if let (Some(fragmentainer), Some(state)) = (fragmentainer.as_ref(), fragmentation_state.as_mut()) {
                        match self.fragmentation_step_before_child(fragmentainer, state, &block_container, child) {
                            FragmentationStep::Stop => break,
                            FragmentationStep::LayOut => {}
                        }
                    }
                    let mut checks_clean_child = false;
                    if !ahead.has_layout_for(child)
                        && let Some(fold) = self.place_clean_child_of_walk(
                            child,
                            block_container.node,
                            containing_block_position_in_root,
                        )
                    {
                        if !self.verifies_reused_layouts {
                            self.fold_in(&mut summary, block_container.node, child, Some(fold));
                            continue;
                        }
                        // NB: The placement was taken back. Lay the child out and check what that leaves against it.
                        checks_clean_child = true;
                    }
                    // NB: Children reached while a float hangs below the flow or a marker waits for its line would be
                    //     laid out again, so they go one by one until neither holds. A clean child laid out to check
                    //     its placement does not start them, as the walk places it without.
                    if lays_out_children_ahead
                        && !checks_clean_child
                        && self.outside_marker_line.get().is_none()
                        && !self.float_reaches_below(
                            block_container.node,
                            self.flow_position(),
                            containing_block_position_in_root,
                        )
                    {
                        lays_out_children_ahead = false;
                        already_probed = child;
                        return Some(child);
                    }
                }
                let measured = if let Some(column) = fragmentainer.as_ref() {
                    self.place_column_child_laid_out_ahead(
                        column,
                        ahead,
                        child,
                        block_container,
                        containing_block_position_in_root,
                    )
                } else {
                    if let Some(fold) = self.place_child_laid_out_ahead(
                        ahead,
                        child,
                        block_container,
                        containing_block_position_in_root,
                    ) {
                        self.fold_in(&mut summary, block_container.node, child, Some(fold));
                        continue;
                    }
                    None
                };
                let invisible = self.line_clamp_reached() && !self.facts(child).is_absolutely_positioned();
                if invisible {
                    self.laying_out_invisible_line_clamp_content.set(true);
                }
                let outcome = measured.or_else(|| {
                    self.layout_block_level_box(
                        run,
                        child,
                        block_container,
                        child_space.layout_input(),
                        containing_block_position_in_root,
                        None,
                    )
                });
                if invisible {
                    self.laying_out_invisible_line_clamp_content.set(false);
                }
                let fold = outcome
                    .as_ref()
                    .map(|outcome| self.fold_of_laid_out_child(block_container.node, child, outcome));
                if let Some(check) = self.clean_child_to_check(child) {
                    self.check_clean_child(
                        child,
                        block_container.node,
                        check,
                        fold,
                        outcome.as_ref().map(|outcome| outcome.content_offset),
                    );
                }
                self.fold_in(&mut summary, block_container.node, child, fold);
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
            None
        };
        // If a later run can overlap placement, stop the walk just before it.
        // Otherwise the second walk reaches the end of the siblings.
        if let Some(mut first) = walk(first_child, Node::INVALID, &mut ChildrenLaidOutAhead::default()) {
            let mut ahead = self.lay_out_children_ahead_from(
                first,
                block_container,
                child_space,
                containing_block_position_in_root,
                |ahead, stop| {
                    walk(first, stop, ahead);
                    first = stop;
                },
            );
            walk(first, Node::INVALID, &mut ahead);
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
        self.block_offset_of_current_block_container.set(saved);
        self.children_stamp.set(saved_children_stamp);
        self.last_unstamped_container.set(saved_unstamped_container);
        self.can_start_in_flow_jobs.set(could_start_in_flow_jobs);
        summary.fragmentainer_stop_token = fragmentation_state.and_then(|state| state.container_stop_token);
        summary
    }

    pub(super) fn fragmentation_state(
        &self,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        container: Node,
        block_start: CssPixels,
    ) -> FragmentationState {
        let incoming = if container == self.run.box_ {
            fragmentainer.incoming.clone()
        } else {
            self.incoming_container_token.take()
        };
        FragmentationState::new(
            incoming.as_deref(),
            block_start,
            self.fragmentainer_has_content.get(),
            self.discard_block_start_margin_of_next_child.get(),
        )
    }

    fn fragmentation_step_before_child(
        &self,
        fragmentainer: &fragmentation::Fragmentainer<'_>,
        state: &mut FragmentationState,
        block_container: &BlockContainer,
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
        if block_container.node == self.run.box_ && self.is_multicol_container() && self.is_column_spanner(child) {
            return FragmentationStep::Stop;
        }
        if let Some(target) = fragmentainer.early_break_before.filter(|target| target.node == child) {
            if self.break_between_is_avoided(state, child) {
                if let Some(node) = state.last_child_allowing_break_before
                    && fragmentainer.request_early_break_before(node, None)
                {
                    return FragmentationStep::Stop;
                }
                fragmentainer.outcome_mut().violates_break_avoidance = true;
            }
            if state.previous_in_flow_child_avoids_break_after.is_none()
                && state.fragmentainer_had_content_before_container
                && self.request_break_before_container(
                    block_container,
                    state.container_content_box_block_start_in_root,
                    target.space_shortage,
                )
            {
                return FragmentationStep::Stop;
            }
            self.break_before_child(fragmentainer, state, block_container.node, child, false);
            return FragmentationStep::Stop;
        }
        let forced = fragmentainer.honors_forced_breaks
            && (state.previous_in_flow_child_forces_break_after
                || (fragmentation::is_forced_column_break(self.propagated_break_before(child))
                    && self.fragmentainer_has_content.get()));
        if forced {
            self.break_before_child(fragmentainer, state, block_container.node, child, true);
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
                        && fragmentainer.request_early_break_before(child, None)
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
            let is_breakable = self.box_can_break_inside(child, outcome.has_unbreakable_lines)
                && !fragmentation::avoids_column_break_inside(self.style(child).break_inside());
            if !is_breakable {
                fragmentainer.note_unbreakable_block_size(border_box_block_size);
            }
            let block_end = content_block_end + outcome.border_box_bottom();
            if let Some(column_size) = fragmentainer.block_size
                && block_end > column_size
            {
                fragmentainer.note_space_shortage(block_end);
                let fits_alone = self.can_break_before_first_child(border_box_block_size);
                if (state.fragmentainer_had_content_before_child || (!outcome.collapses_through && fits_alone))
                    && (!is_breakable || fragmentainer.exceeds(content_block_end))
                {
                    let earlier_break = state
                        .last_child_allowing_break_before
                        .filter(|_| break_before_is_avoided);
                    let shortage = (earlier_break.is_none() && fits_alone).then_some(block_end - column_size);
                    if fragmentainer.request_early_break_before(earlier_break.unwrap_or(child), shortage) {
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
                || (formatting_context::formatting_context_type_created_by_box(facts).is_some()
                    && !self.can_fragment_flow_root(current))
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

    pub(super) fn allows_unforced_breaks(&self) -> bool {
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
        let node = sized_child.facts.node();
        let used = self.cells_laid_out_here(sized_child);
        if used.has_definite_block_size() {
            used.set_content_block_size((used.content_block_size() - consumed_block_size).max(CssPixels::default()));
            return;
        }
        let content_block_size = self.automatic_block_size_for_block_level_element_disregarding_marker(
            sized_child,
            available_space,
            constraints,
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

    pub(super) fn request_break_before_container(
        &self,
        container: &BlockContainer,
        content_block_start_in_root: CssPixels,
        space_shortage: Option<CssPixels>,
    ) -> bool {
        let Some(fragmentainer) = self.run.fragmentainer.as_ref() else {
            return false;
        };
        if let (Some(shortage), Some(column_size)) = (space_shortage, fragmentainer.block_size)
            && !self.margin_state().has_open_top_margin_group()
        {
            let mut required = column_size - content_block_start_in_root + shortage;
            if self.style(container.node).misc_layout().box_decoration_break
                != crate::css::css_enums::box_decoration_break::CLONE
            {
                required += container.cells.border_box_top(false);
            }
            if !self.can_break_before_first_child(required) {
                return false;
            }
        }
        fragmentainer.request_early_break_before(container.node, space_shortage)
    }

    pub(crate) fn can_break_before_first_child(&self, block_size: CssPixels) -> bool {
        self.fresh_column_block_size
            .get()
            .is_some_and(|size| block_size <= size)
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
            fragmentainer.request_early_break_before(node, None);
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

    fn can_fragment_flow_root(&self, node: Node) -> bool {
        let facts = self.facts(node);
        let style = self.style(node);
        facts.display().is_flow_root_inside()
            && facts.display().is_block_outside()
            && facts.is_block_container()
            && !facts.is_replaced_box()
            && !facts.is_list_item_box()
            && !facts.is_fieldset_box()
            && !facts.is_table_wrapper()
            && !facts.lays_out_in_columns()
            && !facts.node_has_layout_containment()
            && !facts.node_has_size_containment()
            && !facts.is_scroll_container()
            && !facts.has_preferred_aspect_ratio()
            && !facts
                .computed_values_view_if_styled()
                .is_some_and(fragmentation::effects_need_unbroken_box)
            && !is_line_clamp_container(&facts)
            && style.writing_mode() == self.run.pass.frame.writing_mode()
            && sizing_context::is_plain_auto(style.height())
            && sizing_context::is_plain_auto(style.min_height())
            && style.max_height().is_none()
    }

    fn box_can_break_inside(&self, node: Node, has_unbreakable_lines: bool) -> bool {
        let facts = self.facts(node);
        facts.is_block_container()
            && (formatting_context::formatting_context_type_created_by_box(facts).is_none()
                || self.can_fragment_flow_root(node))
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
        let spanner_space = self.child_space(
            self.root_block_container(),
            input.containing_block_constraints,
            input.available_space,
        );
        let is_right_to_left = style.direction() == direction::RTL;
        let column_origin = |index: usize, row_block_offset: CssPixels| FfiCssPixelPoint {
            x: geometry.column_inline_offset(index, content_inline_size, is_right_to_left),
            y: row_block_offset,
        };

        let mut baselines = formatting_context::DerivedBaselines::default();
        // NB: The mirror shift of a baseline comes along with it from the column or spanner that gives it.
        let mut note_baselines = |contributed: formatting_context::DerivedBaselines| {
            if let Some(first) = contributed.first
                && baselines.first.is_none_or(|baseline| first < baseline)
            {
                baselines.first = Some(first);
                baselines.first_mirror_shift = contributed.first_mirror_shift;
            }
            if let Some(last) = contributed.last
                && baselines.last.is_none_or(|baseline| last >= baseline)
            {
                baselines.last = Some(last);
                baselines.last_mirror_shift = contributed.last_mirror_shift;
            }
            if let Some(inline_alignment) = contributed.inline_alignment
                && baselines
                    .inline_alignment
                    .is_none_or(|baseline| inline_alignment >= baseline)
            {
                baselines.inline_alignment = Some(inline_alignment);
                baselines.inline_alignment_mirror_shift = contributed.inline_alignment_mirror_shift;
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
                    formatting_context::DerivedBaselines {
                        inline_alignment: column_baselines.inline_alignment.or(column_baselines.last),
                        inline_alignment_mirror_shift: if column_baselines.inline_alignment.is_some() {
                            column_baselines.inline_alignment_mirror_shift
                        } else {
                            column_baselines.last_mirror_shift
                        },
                        ..column_baselines
                    }
                    .moved_down_by(row_block_offset),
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
                spanner_space.layout_input(),
                FfiCssPixelPoint::default(),
                None,
            );
            let spanner_baselines = spanner_outcome
                .as_ref()
                .map_or_else(DerivedBaselines::default, |outcome| {
                    outcome.baselines_in_containing_block
                });
            note_baselines(spanner_baselines);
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
            if Some(block_size) == maximum_block_size {
                break;
            }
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
        let mut tried_early_breaks: Vec<Node> = early_break_before.iter().map(|target| target.node).collect();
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
                has_content: false,
                break_before_is_avoided: false,
                honors_forced_breaks,
                fresh_column_block_size: if column_layout_use == ColumnLayoutUse::ContainerContent {
                    block_size
                } else {
                    None
                },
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
            if let Some(target) = outcome.needs_early_break_before {
                if tried_early_breaks.contains(&target.node) {
                    allows_early_break_requests = false;
                } else {
                    tried_early_breaks.push(target.node);
                    early_break_before = Some(target);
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
            ..input
        };
        let caption_space = self.child_space(
            wrapper_block_container,
            input.containing_block_constraints,
            available_space_for_children,
        );
        let saved = self
            .block_offset_of_current_block_container
            .replace(Some(CssPixels::default()));
        let mut summary = ChildrenSummary::default();
        for child in table_wrapper_flow_children(self.run.pass, wrapper) {
            let child_input = if self.style(child).display().is_table_inside() {
                table_box_input.clone()
            } else {
                caption_space.layout_input()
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

    fn layout_fieldset_legend(
        &self,
        fieldset: BlockContainer,
        legend: Node,
        child_input: LayoutInput,
    ) -> (BlockLevelBoxOutcome, CssPixels) {
        let saved = self
            .block_offset_of_current_block_container
            .replace(Some(CssPixels::default()));
        let outcome = self
            .layout_block_level_box(
                &self.run,
                legend,
                fieldset,
                child_input,
                FfiCssPixelPoint::default(),
                None,
            )
            .expect("the rendered legend is laid out in its fieldset");
        self.block_offset_of_current_block_container.set(saved);

        // https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements
        // The space allocated for the element's border on the block-start side is expected to be the element's
        // 'border-block-start-width' or the rendered legend's margin box size in the fieldset's block-flow direction,
        // whichever is greater.
        // NB: The border comes from the style, as a measurement leaves the borders of its root unresolved.
        let effective_border = self
            .style(fieldset.node)
            .border_top_width()
            .max(outcome.cells.margin_box_block_size(false));
        (outcome, effective_border)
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
        let child_space = self.child_space(
            fieldset_block_container,
            input.containing_block_constraints,
            available_space,
        );
        let legend = self.facts(fieldset).rendered_legend();
        assert!(!legend.is_invalid());

        let (mut legend_outcome, effective_border) =
            self.layout_fieldset_legend(fieldset_block_container, legend, child_space.layout_input());
        let legend_cells = legend_outcome.cells;
        let extra_top = effective_border - self.style(fieldset).border_top_width();

        // The element is expected to be positioned in the block-flow direction such that its border box is centered over
        // the border on the block-start side of the fieldset element.
        // FIXME: Take writing modes into consideration.
        let legend_border_box_centering_offset = (effective_border - legend_cells.border_box_block_size(false)) / 2;
        let fieldset_border_box_block_start_in_content =
            -(fieldset_block_container.cells.border_top + fieldset_block_container.cells.padding_top);
        let legend_content_block_offset = fieldset_border_box_block_start_in_content
            + legend_border_box_centering_offset
            + legend_cells.border_box_top(false);

        // Lay out non-legend children below the legend accommodation.
        self.margin_state_mut().reset();
        let mut summary = ChildrenSummary::default();
        let fieldset_is_root = fieldset == self.run.box_;
        {
            let saved = self.block_offset_of_current_block_container.replace(Some(extra_top));
            for child in self.children(fieldset) {
                // A root fieldset counts the legend at its final position in tree order.
                if child == legend
                    && fieldset_is_root
                    && self.facts(legend).is_flow_layout_participant()
                    && !self.facts(legend).is_floating()
                    && !legend_outcome.is_invisible_for_line_clamp
                    && !legend_outcome.collapses_through
                {
                    let border_box_block_end = if legend_outcome.deferred_legend.is_some() {
                        legend_content_block_offset
                            + legend_outcome.content_block_size()
                            + legend_outcome.border_box_bottom()
                    } else {
                        legend_outcome.border_box_block_end()
                    };
                    summary.last_in_flow_child = Some(LastInFlowChild {
                        border_box_block_end,
                        margin_bottom: legend_outcome.margin_bottom(),
                        collapsed_margin_after_clearance: legend_outcome.collapsed_margin_after_clearance,
                    });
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
                        child_space.layout_input(),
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

        if let Some(DeferredLegend {
            flow_position: legend_flow_position,
            placed_child: placed_legend,
            fragment_arrival: legend_fragment_arrival,
        }) = legend_outcome
            .deferred_legend
            .take()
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
                        .rare()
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
            let summary = self.layout_fieldset_with_rendered_legend(run, self.root_block_container(), root_input);
            self.last_in_flow_child_of_root.set(summary.last_in_flow_child);
            self.record_derived_baselines_of_root_box(summary.baselines);
            return;
        }
        // NB: A fieldset places no outside marker.
        let outside_marker_laid_out_before_contents = (root_facts.is_list_item_box()
            && self.run.fragmentainer.is_none()
            && !root_facts.is_fieldset_box())
        .then(|| {
            self.layout_outside_marker_before_contents(run, self.root_block_container(), root_facts.list_item_marker())
        });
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
        self.last_in_flow_child_of_root.set(children_summary.last_in_flow_child);
        let is_empty_editing_host = root_facts.is_editing_host()
            && self.run.fragmentainer.is_none()
            && !root_facts.node_has_size_containment()
            && !children_summary.has_in_flow_content_edge()
            && self.margin_state().collapsed_margin_at_block_end_of(&root_facts) == CssPixels::default();
        if !matches!(children_summary.lines, used_values::LineDataState::Empty) {
            *self.root_lines.borrow_mut() = std::mem::take(&mut children_summary.lines);
        }
        if let Some(outside_marker) = &outside_marker_laid_out_before_contents {
            self.finish_contents_of_list_item(self.run.box_, outside_marker, &mut children_summary);
            self.outside_marker_line_box_block_size_of_root
                .set(children_summary.outside_marker_line_box_block_size);
        }
        let mut baselines = children_summary.baselines;
        // NB: The box that holds the editable text of a text input has no text in it before the input has a value. It
        //     has the baselines of the one empty line that text would make, which the input takes its own from.
        if baselines.first.is_none() && (root_facts.produces_line_box_fragment_when_empty() || is_empty_editing_host) {
            let style = self.style(self.run.box_);
            let line_height = style.line_height();
            let baseline = line_builder::LineBuilder::baseline_for_style(style, line_height)
                - formatting_context::distance_from_alphabetic_to_dominant_baseline(style);
            let (baseline, line_height) = outside_marker_laid_out_before_contents
                .as_ref()
                .and_then(|(marker, _)| marker.as_ref()?.line())
                .map_or((baseline, line_height), |marker_line| {
                    self.line_box_created_by_outside_marker(self.run.box_, marker_line)
                });
            // NB: That line is mirrored within itself in vertical-lr, as derive_baselines_from_lines describes.
            let mirror_shift = if style.writing_mode() == writing_mode::VERTICAL_LR {
                line_height - baseline - baseline
            } else {
                CssPixels::default()
            };
            baselines = DerivedBaselines {
                first: Some(baseline),
                last: Some(baseline),
                inline_alignment: Some(baseline),
                first_mirror_shift: mirror_shift,
                last_mirror_shift: mirror_shift,
                inline_alignment_mirror_shift: mirror_shift,
            };
        }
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
            self.trailing_collapsed_margin.set(Some(collapsed_margin));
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
    pub(super) fn layout_interrupting_block_inside_inline_context(
        &self,
        run: &FormattingContextRun<'pass>,
        node: Node,
        containing_block: BlockContainer,
        input: LayoutInput,
        containing_block_position_in_root: FfiCssPixelPoint,
        line_builder: &mut line_builder::LineBuilder<'_, '_>,
        is_after_clamp_point: bool,
        offset_from_relatively_positioned_inline_ancestors: FfiCssPixelPoint,
        mut fragmentation: Option<&mut FragmentationState>,
    ) -> Option<(bool, FragmentationStep)> {
        if let (Some(space), Some(state)) = (run.fragmentainer.as_ref(), fragmentation.as_deref_mut())
            && self.fragmentation_step_before_child(space, state, &containing_block, node) == FragmentationStep::Stop
        {
            return None;
        }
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
        let break_mode_outside = self.break_mode.get();
        if fragmentation.is_none() {
            self.break_mode.set(BreakMode::NoBreaks);
        }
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
        let step = if let (Some(space), Some(state)) = (run.fragmentainer.as_ref(), fragmentation) {
            self.fragmentation_step_after_child(space, state, containing_block.node, node, Some(&outcome))
        } else {
            FragmentationStep::LayOut
        };
        line_builder.append_block_level_box(
            node,
            line_index,
            block_bottom,
            block_end_margin,
            line_box::BlockLevelBoxOnLine {
                content_offset: outcome.content_offset,
                cells: outcome.cells,
                baselines: outcome.baselines_in_containing_block,
            },
        );
        Some((outcome.collapses_through, step))
    }

    /// Resolves the block size of a float that has no run of its own, sized at the inline size its block formatting
    /// context gave it, where that follows without laying out its contents.
    pub(crate) fn resolve_float_root_block_size_in_parent(&self, sized_float: ChildSizedHere<'_>, input: &LayoutInput) {
        let node = sized_float.facts.node();
        let available_space = input.available_space;
        self.resolve_used_block_size_if_not_treated_as_auto(
            sized_float,
            available_space,
            input.containing_block_constraints,
        );
        let block_size_is_definite_from_aspect_ratio = self.metrics_of(sized_float).has_definite_inline_size()
            && sized_float.facts.has_preferred_aspect_ratio()
            && self.sizing().box_is_sized_as_replaced_element(
                sizing_context::SizedBox::new(node, &self.metrics_of(sized_float)),
                available_space,
                input.containing_block_constraints,
            );
        if sized_float.facts.has_auto_content_box_size()
            || block_size_is_definite_from_aspect_ratio
            || sized_float.facts.style().display().is_flex_inside()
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
        if self.sizing().own_style_depends_on_percentage_block_size(node)
            || Self::depends_on_block_size_through_stretch_calc_or_insets(self.style(node))
        {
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
        let node = sized_float.facts.node();
        let available_space = input.available_space;
        assert!(sized_float.facts.is_floating());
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
        let node = sized_float.facts.node();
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
            line_bands: self.line_bands.borrow().clone(),
            shaped_floats: self.shaped_floats.borrow().clone(),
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
        *self.pending_margins_of_bands.borrow_mut() = None;
        *self.bands.borrow_mut() = state.bands;
        *self.line_bands.borrow_mut() = state.line_bands;
        *self.shaped_floats.borrow_mut() = state.shaped_floats;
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
            line_builder
                .ceiling_for_float_to_be_inserted_here(float_box.margin_box_inline_size(false), side == FloatSide::Left)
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
            containing_block_inline_extent_in_root: (containing_block_rect.x, containing_block_rect.right()),
            percentage_basis_inline_size: input.containing_block_constraints.percentage_basis_inline_size,
            has_shape: false,
        };
        let shape = float_shapes::float_shape(
            &style,
            float_box,
            self.run.pass.frame,
            input
                .containing_block_constraints
                .percentage_basis_inline_size
                .unwrap_or(containing_block_rect.width),
        );
        floating_box.has_shape = shape.is_some();
        if let Some(shape) = shape {
            self.float_shapes.borrow_mut().insert(node, std::sync::Arc::new(shape));
        }
        margin_box_rect.x = floating_box.margin_box_left_in_root_coordinate_space();
        floating_box.margin_box_rect_in_root_coordinate_space = margin_box_rect;
        // NB: The bands keep the floats in them where they were, until the next update finds that their margins changed.
        if !self.float_bands_are_current() {
            *self.pending_margins_of_bands.borrow_mut() = None;
        }
        self.floats.borrow_mut().push(floating_box);
        self.add_float_to_bands(self.floating_box_count() - 1, floating_box);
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
        if let Some(store) = self.run.pass.in_flow_block_cache_store() {
            store.forget_children_key(block_container.node.slot_index());
        }
        debug_assert!(
            block_container.cells.has_definite_inline_size,
            "lines are laid out in a block container of definite inline size"
        );
        let inline_space = self.child_space(
            block_container,
            input.containing_block_constraints,
            available_space_for_children,
        );
        let mut context = inline_formatting_context::InlineFormattingContext::new_with_rust_parent(
            run,
            block_container,
            inline_space.layout_input(),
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
        children: Option<&ChildrenSummary>,
    ) -> CssPixels {
        let node = sized_child.facts.node();
        let automatic_content_block_size = self.automatic_block_size_for_block_level_element_disregarding_marker(
            sized_child,
            available_space,
            constraints,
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
        applies_editing_host_floor: bool,
        children: Option<&ChildrenSummary>,
    ) -> CssPixels {
        let node = sized_child.facts.node();
        let facts = *sized_child.facts;
        let style = facts.style();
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
            return facts.explicit_intrinsic_inner_height().unwrap_or_default();
        }
        // With a summary of children this flow laid out, we already know the box shares its formatting context.
        debug_assert!(
            children.is_none() || formatting_context::formatting_context_type_created_by_box(facts).is_none()
        );
        if children.is_none()
            && (facts.creates_block_formatting_context()
                || style.display().is_flex_inside()
                || style.display().is_grid_inside()
                || style.display().is_table_inside())
        {
            let metrics = self.metrics_of(sized_child);
            return formatting_context::independent_root_automatic_block_size(
                &self.sizing(),
                sizing_context::SizedBox::new(node, &metrics),
                metrics.available_inner_space_or_constraints_from(available_space),
                constraints,
            );
        }

        // https://www.w3.org/TR/CSS22/visudet.html#normal-block
        // 10.6.3 Block-level non-replaced elements in normal flow when 'overflow' computes to 'visible'

        // The element's block size is the distance from its block-start content edge to the first applicable edge below.
        // 1. the bottom edge of the last line box, if the box establishes a inline formatting context with one or more lines
        if facts.children_are_inline()
            && let Some(last_line) = children.and_then(|children| children.lines.last_line())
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
            self.last_in_flow_child_of_root.get(),
            honors_size_containment,
            self.run.fragmentainer.is_none(),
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

pub(crate) fn is_vertical_webkit_box(style: ComputedValuesView<'_>) -> bool {
    style.display_before_box_type_transformation().is_webkit_box_inside()
        && style.webkit_box_orient() == webkit_box_orient::VERTICAL
}

pub(crate) fn is_line_clamp_container(facts: &NodeFacts<'_>) -> bool {
    let style = facts.style();
    let computed_continue = style.continue_();
    // https://drafts.csswg.org/css-overflow-4/#continue
    // If the box is a block container, then it must establish an independent formatting context that also becomes
    // a line-clamp container.
    // https://drafts.csswg.org/css-overflow-4/#webkit-line-clamp
    // The -webkit-legacy value behaves identically to collapse, except that it only takes effect if the specified
    // value of the display property is -webkit-box or -webkit-inline-box and the value of the -webkit-box-orient
    // property is vertical.
    (computed_continue == continue_value::COLLAPSE
        || (computed_continue == continue_value::_WEBKIT_LEGACY && is_vertical_webkit_box(*style)))
        && !facts.lays_out_in_columns()
}

pub(crate) fn is_column_spanner(pass: &LayoutPass<'_>, node: Node) -> bool {
    let facts = NodeFacts::new(pass, node);
    facts.is_flow_layout_participant()
        && !facts.is_floating()
        && facts.display().is_block_outside()
        && facts.style().column_span() == column_span::ALL
}

pub(crate) fn box_avoids_floats_because_it_establishes_formatting_context(facts: NodeFacts<'_>) -> bool {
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
#[expect(clippy::too_many_arguments)]
pub(crate) fn automatic_block_size_for_bfc_root(
    root_last_line: Option<inline_content::LineRecord>,
    pass: LayoutPass<'_>,
    root: Node,
    last_in_flow_child: Option<LastInFlowChild>,
    honors_size_containment: bool,
    applies_editing_host_floor: bool,
    lowest_floating_descendant_bottom_margin_edge: Option<CssPixels>,
    trailing_collapsed_margin: Option<CssPixels>,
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
        // AD-HOC: The spec ends the root at "the bottom margin-edge of the bottommost block-level child box". The
        //         root ends at the bottom margin edge of its last in-flow child instead, which is where its flow
        //         ends — and what pages are written to: A negative margin that pulls the last child up, over the
        //         child before it, pulls the end of the root up with it, and the child before it overflows the root.
        // https://drafts.csswg.org/css2/#collapsing-margins
        // NB: The margins of a box that margins collapse through collapse with those of the boxes around it, so the
        //     box reaches no further than the collapsed margin they all end with, which the box before it accounts
        //     for, or the run's start where there's no such box.
        if let Some(child) = last_in_flow_child {
            // Margins cannot collapse out of a BFC root: below the last real in-flow
            // child, the run's trailing collapsed margin (which folds in any trailing
            // collapse-through siblings) replaces that child's own bottom margin.
            let margin_bottom = trailing_collapsed_margin.unwrap_or(child.margin_bottom);
            // NB: The margins that collapse through a box with clearance start before the box, past the clearance.
            bottom = Some(
                child.border_box_block_end - child.collapsed_margin_after_clearance.unwrap_or_default() + margin_bottom,
            );
        } else {
            // Where margins collapse through every in-flow child, their collapsed margin starts at the top content edge.
            bottom = trailing_collapsed_margin.filter(|margin| *margin != CssPixels::default());
        }
    }
    // AD-HOC: An empty editing host is as tall as a line.
    //         Relevant issue: https://github.com/w3c/editing/issues/70
    if bottom.is_none() && facts.is_editing_host() && applies_editing_host_floor && !facts.node_has_size_containment() {
        bottom = Some(facts.style().line_height());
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
    let style = facts.style();
    let display = style.display();
    let automatic_content_block_size = if facts.node_has_size_containment() {
        facts.explicit_intrinsic_inner_height().unwrap_or_default()
    } else if facts.creates_block_formatting_context()
        || display.is_flex_inside()
        || display.is_grid_inside()
        || display.is_table_inside()
    {
        formatting_context::independent_root_automatic_block_size(sizing, sized, available_space, constraints)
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
    // The marker's line height is already part of the first line box, which text-box-trim then trims.
    let trim_sides = inline_formatting_context::TextBoxTrimSides::of_block_container(&pass, node);
    if trim_sides.start || trim_sides.end {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_reads_follow_a_reused_box_into_another_margin_group() {
        use in_flow_block_cache::{FloatsReadByContents, FlowMemo, FlowMemoParts, InFlowBlockKey};

        let key = InFlowBlockKey {
            container_stamp: 1,
            incoming_outside_marker_line: None,
            contents_ignore_quirky_margins: false,
        };
        let validity = fc_run_cache::FcRunCacheValidity {
            slot_generation: u8::MAX,
            fragment_cache_epoch: 7,
        };
        let start = CssPixels::from_raw(-100);
        let memo = FlowMemo::new(FlowMemoParts {
            key: key.clone(),
            validity,
            fragment_identity: 1,
            flags: FlowMemoFlags::of(&[]),
            content_inline_offset: CssPixels::default(),
            baselines_from_content_top: DerivedBaselines::default(),
            margins_left_by_contents: Some(BlockMarginState::of_flow_root(Node::INVALID)),
            floats_read_by_contents: FloatsReadByContents {
                margins_before_box: CollapsedMargins::default(),
                stored_in_open_top_margin_group: true,
                read_before_top_margins_settled: true,
                read_start_from_border_box: Some(start),
                floats_in_reach: SmallVec::new(),
            },
            floats_placed_by_contents: Vec::new(),
            outgoing_outside_marker_line: None,
        });

        let margin = CollapsedMargins::default().with_margin(CssPixels::from_raw(300));
        let moved = memo.placed_again(2, margin, false);
        assert!(moved.stands_for(validity, &key));
        assert!(!moved.stands_for(
            fc_run_cache::FcRunCacheValidity {
                slot_generation: 0,
                ..validity
            },
            &key
        ));
        assert!(moved.holds(FlowMemoFlags::READ_BEFORE_TOP_MARGINS_SETTLED));
        assert!(!moved.holds(FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP));
        assert_eq!(moved.float_read_start_from_border_box(), Some(start));
        assert!(moved.floats_in_reach().is_empty());

        let restored = moved.clone().placed_again(3, CollapsedMargins::default(), true);
        assert!(restored.holds(FlowMemoFlags::STORED_IN_OPEN_TOP_MARGIN_GROUP));
        assert_eq!(restored.margins_before_box(), CollapsedMargins::default());
        assert_eq!(
            restored.float_read_start_from_border_box(),
            Some(start - CssPixels::from_raw(300))
        );
        assert_eq!(moved.margins_before_box(), margin);
    }

    #[test]
    fn splitting_a_float_band_keeps_the_intrusions_on_both_sides_of_the_boundary() {
        let px = CssPixels::from_raw;
        let mut bands = smallvec![FloatBand::above_every_float()];
        let start = FloatBand::ensure_boundary(&mut bands, px(-10));
        let end = FloatBand::ensure_boundary(&mut bands, px(10));
        for band in &mut bands[start..end] {
            band.left_intrusion = Some(px(20));
        }

        // Split a band and insert boundaries out of order, including ones already present.
        for boundary in [0, -20, 15, 0, 10, -5, -10, i32::MIN] {
            let index = FloatBand::ensure_boundary(&mut bands, px(boundary));
            assert_eq!(bands[index].block_start, px(boundary));
        }
        assert_eq!(bands.len(), 7);
        assert!(bands.windows(2).all(|pair| pair[0].block_start < pair[1].block_start));

        for offset in -21..=21 {
            let index = FloatBand::index_at(&bands, px(offset));
            assert!(bands[index].block_start <= px(offset));
            assert!(bands.get(index + 1).is_none_or(|next| next.block_start > px(offset)));
            assert_eq!(
                bands[index].left_intrusion,
                (-10..10).contains(&offset).then_some(px(20))
            );
        }
    }
}
