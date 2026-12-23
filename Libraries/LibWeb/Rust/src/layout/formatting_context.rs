/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

pub(super) const CALC_NUMERIC_KIND_LENGTH: u8 = 4;

/// The anchor() inset resolutions of one positioned box, produced by the
/// abspos engine's resolve pass; sides without anchor functions stay
/// unresolved and read from style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResolvedAnchorInsets {
    pub(crate) top: Option<style_values::ResolvedInsetOverride>,
    pub(crate) right: Option<style_values::ResolvedInsetOverride>,
    pub(crate) bottom: Option<style_values::ResolvedInsetOverride>,
    pub(crate) left: Option<style_values::ResolvedInsetOverride>,
}

impl ResolvedAnchorInsets {
    pub(crate) fn override_for(&self, side: geometry::Side) -> Option<style_values::ResolvedInsetOverride> {
        match side {
            geometry::Side::Top => self.top,
            geometry::Side::Right => self.right,
            geometry::Side::Bottom => self.bottom,
            geometry::Side::Left => self.left,
        }
    }
}

pub(super) fn point_add(left: FfiCssPixelPoint, right: FfiCssPixelPoint) -> FfiCssPixelPoint {
    FfiCssPixelPoint {
        x: left.x + right.x,
        y: left.y + right.y,
    }
}

pub(super) fn point_sub(left: FfiCssPixelPoint, right: FfiCssPixelPoint) -> FfiCssPixelPoint {
    FfiCssPixelPoint {
        x: left.x - right.x,
        y: left.y - right.y,
    }
}

pub(crate) fn translate_static_position_rect(
    mut rect: abspos_inputs::StaticPositionRect,
    offset: FfiCssPixelPoint,
) -> abspos_inputs::StaticPositionRect {
    rect.rect.offset.inline_offset += offset.x;
    rect.rect.offset.block_offset += offset.y;
    rect
}

pub(crate) type Node = NodeSlotId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CyclicPercentageIntrinsicContribution {
    NotCyclic,
    ResolveAsZero,
    TreatAsInitialValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CyclicPercentageSizeProperty {
    PreferredOrMaxSize,
    MinSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelFraction {
    pub(crate) numerator: CssPixels,
    pub(crate) denominator: CssPixels,
}

/// A replaced box's natural size and aspect ratio, any of which it can lack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReplacedIntrinsicSize {
    pub(crate) width: Option<CssPixels>,
    pub(crate) height: Option<CssPixels>,
    pub(crate) aspect_ratio: Option<PixelFraction>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ReplacedMaxContentSizeLimits {
    pub(super) definite_size_in_ratio_determining_axis: Option<CssPixels>,
    pub(super) stretch_fit_inline_size: Option<CssPixels>,
    pub(super) minimum_inline_size: Option<CssPixels>,
    pub(super) minimum_block_size: Option<CssPixels>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SizeDimension {
    Inline,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableWrapperInlineSizeMode {
    /// An auto-width table shrinks to fit the available inline size, but never below its minimum inline size, and the
    /// wrapper is as wide as the table box, even when that's wider than the available inline size: A table that
    /// doesn't fit there reports its real size, so that its captions are laid out as wide as it is, and a table too
    /// wide for the space next to floats is placed below them.
    ShrinkToAvailableInlineSize,
    UseTableUsedInlineSizeIfNotAuto,
    /// The wrapper is as wide as the table box, even when that's wider than the available inline size, as for an
    /// absolutely positioned table.
    UseTableUsedInlineSize,
}

/// What a layout run lays out for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunMode {
    /// For the fragments of what it lays out, into which it collects devtools data where `devtools` asks for that.
    Commit { devtools: bool },
    /// For its result alone, building no fragments.
    Measure,
}

impl RunMode {
    /// The mode of a run with `input` whose parent collects fragments where `parent_collects_fragments`. Only a root a
    /// parent lays out apart from its own formatting context, for its result, is measured.
    pub(crate) fn of(input: &LayoutInput, parent_collects_fragments: bool, devtools: bool) -> Self {
        if parent_collects_fragments || input.participation != ParticipationInParentFormattingContext::Root {
            Self::Commit { devtools }
        } else {
            Self::Measure
        }
    }

    pub(crate) fn builds_fragments(self) -> bool {
        matches!(self, Self::Commit { .. })
    }

    pub(crate) fn collects_devtools_layout_data(self) -> bool {
        matches!(self, Self::Commit { devtools: true })
    }
}

pub(crate) struct RootLaidOutWithoutParentFragments {
    pub(crate) result: ChildLayoutResult,
    pub(crate) root_cells_left_by_run: used_values::RootInputCells,
}

pub(crate) fn run_root_without_parent_fragments(
    pass: LayoutPass<'_>,
    node: Node,
    root_cells: used_values::RootInputCells,
    input: LayoutInput,
) -> RootLaidOutWithoutParentFragments {
    debug_assert_ne!(
        input.participation,
        ParticipationInParentFormattingContext::Item,
        "an item run leaves its root's input cells to its parent, so they would come back unchanged"
    );
    let fc_type = independent_formatting_context_type(node, &pass);
    let request = RunRequest::new(
        &pass,
        node,
        fc_type,
        input,
        root_cells,
        RunCaller::Parent {
            collects_fragments: false,
        },
        false,
    );
    let ChildLayout::Laid(layout) = run_formatting_context(pass, request, RunSideInputs::default()) else {
        unreachable!("a run creates its root's result");
    };
    RootLaidOutWithoutParentFragments {
        result: layout.outcome.clone(),
        root_cells_left_by_run: layout.cells(),
    }
}

pub(crate) fn run_fragmentainer(
    outer: &FormattingContextRun,
    outer_root_cells: used_values::RootInputCells,
    builds_fragments: bool,
    input: LayoutInput,
    fragmentainer: &fragmentation::FragmentainerSpace,
) -> fragmentation::FragmentainerRunResult {
    debug_assert_eq!(input.participation, ParticipationInParentFormattingContext::Root);
    let box_ = outer.box_;
    let request = RunRequest {
        node: box_,
        key: fc_run_cache::LayoutRequest::new(&outer.pass, FormattingContextType::Block, input, outer_root_cells),
        caller: RunCaller::Parent {
            collects_fragments: outer.mode.builds_fragments(),
        },
        mode: if builds_fragments {
            RunMode::Commit {
                devtools: outer.mode.collects_devtools_layout_data(),
            }
        } else {
            RunMode::Measure
        },
    };
    let side = RunSideInputs {
        fragmentainer: Some(fragmentainer),
        ..RunSideInputs::default()
    };
    let (layout, parts) = execute_run(outer.pass, &request, side, None);
    let FragmentainerRunParts {
        outcome,
        contents,
        root_line_data,
    } = parts.expect("the run of a fragmentainer leaves its parts for the run it belongs to");
    fragmentation::FragmentainerRunResult {
        layout,
        outcome,
        contents,
        root_line_data,
    }
}

pub(super) fn run_fragmented_block(
    parent: &FormattingContextRun,
    child: Node,
    cells: used_values::RootInputCells,
    input: LayoutInput,
    definite_basis: bool,
    space: &fragmentation::FragmentainerSpace,
) -> (ChildLayout, fragmentation::FragmentainerOutcome) {
    let plan = child_run_plan(
        parent,
        child,
        Some(FormattingContextType::Block),
        input,
        true,
        definite_basis,
    );
    let request = RunRequest::of_child(parent, child, plan, cells);
    let side = RunSideInputs {
        fragmentainer: Some(space),
        ..Default::default()
    };
    let (result, parts) = execute_run(parent.pass, &request, side, None);
    let layout = child_layout_from_outputs(&parent.pass, &request, LayoutResultHandle::Owned(result));
    layout.report_percentage_block_size_dependency_of(parent, child);
    (
        layout,
        parts.expect("a fragmented block returns its break decisions").outcome,
    )
}

/// What the run of a fragmentainer leaves for the run of the box the fragmentainer belongs to besides its result.
struct FragmentainerRunParts {
    outcome: fragmentation::FragmentainerOutcome,
    contents: Option<fragment_tree::RunContents>,
    root_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
}

impl PixelFraction {
    pub(crate) fn multiply(self, value: CssPixels) -> CssPixels {
        if self.denominator == CssPixels::default() {
            return CssPixels::default();
        }
        let wide = value.raw_value() as i64 * self.numerator.raw_value() as i64;
        CssPixels::from_raw((wide / self.denominator.raw_value() as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }

    pub(crate) fn divide(self, value: CssPixels) -> CssPixels {
        if self.numerator == CssPixels::default() {
            return CssPixels::default();
        }
        let wide = value.raw_value() as i64 * self.denominator.raw_value() as i64;
        CssPixels::from_raw((wide / self.numerator.raw_value() as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }
}

pub(crate) fn cyclic_percentage_intrinsic_contribution(
    is_replaced_box: bool,
    size_contains_percentage: bool,
    available_size: AvailableSize,
    size_property: CyclicPercentageSizeProperty,
) -> CyclicPercentageIntrinsicContribution {
    if !size_contains_percentage {
        return CyclicPercentageIntrinsicContribution::NotCyclic;
    }
    // https://drafts.csswg.org/css-sizing-3/#cyclic-percentage-contribution
    // For the min size properties, as well as for margins and paddings (and gutters), a cyclic percentage is resolved
    // against zero for determining intrinsic size contributions.
    if size_property == CyclicPercentageSizeProperty::MinSize && available_size.is_intrinsic_sizing_constraint() {
        return CyclicPercentageIntrinsicContribution::ResolveAsZero;
    }
    // If the box is non-replaced, then the entire value of any max size property or preferred size property
    // ('width'/'max-width'/'height'/'max-height') specified as an expression containing a percentage (such as '10%' or
    // 'calc(10px + 0%)') that is cyclic is treated for the purpose of calculating the box's intrinsic size contributions
    // only as that property's initial value.
    if available_size == AvailableSize::MinContent {
        if is_replaced_box {
            // If the box is replaced, a cyclic percentage in the value of any max size property or preferred size property
            // ('width'/'max-width'/'height'/'max-height'), is resolved against zero when calculating the min-content
            // contribution in the corresponding axis.
            return CyclicPercentageIntrinsicContribution::ResolveAsZero;
        }
        return CyclicPercentageIntrinsicContribution::TreatAsInitialValue;
    }
    if available_size == AvailableSize::MaxContent {
        // Likewise, if the box is replaced, then the entire value of any max size property or preferred size property
        // specified as an expression containing a percentage that is cyclic is treated for the purpose of calculating
        // the box's max-content contributions only as that property's initial value.
        return CyclicPercentageIntrinsicContribution::TreatAsInitialValue;
    }
    CyclicPercentageIntrinsicContribution::NotCyclic
}

pub(crate) fn subtract_border_box_adjustment(
    value: CssPixels,
    before_border: CssPixels,
    before_padding: CssPixels,
    after_border: CssPixels,
    after_padding: CssPixels,
) -> CssPixels {
    (value - before_border - before_padding - after_border - after_padding).max(CssPixels::default())
}

pub(crate) fn content_block_size_from_aspect_ratio_values(
    content_inline_size: CssPixels,
    ratio: PixelFraction,
    use_border_box: bool,
    inline_before: CssPixels,
    inline_after: CssPixels,
    block_before: CssPixels,
    block_after: CssPixels,
) -> CssPixels {
    // NB: Intrinsic grid sizing can transfer an aspect ratio before block-axis border metrics are copied into the layout
    //     state. Border widths are already definite at computed-value time, while padding remains resolved in the state.
    if ratio.numerator == CssPixels::default() {
        return CssPixels::default();
    }
    if use_border_box {
        return (ratio.divide(content_inline_size + inline_before + inline_after) - block_before - block_after)
            .max(CssPixels::default());
    }
    ratio.divide(content_inline_size)
}

pub(crate) fn content_inline_size_from_aspect_ratio_values(
    content_block_size: CssPixels,
    ratio: PixelFraction,
    use_border_box: bool,
    inline_before: CssPixels,
    inline_after: CssPixels,
    block_before: CssPixels,
    block_after: CssPixels,
) -> CssPixels {
    if ratio.numerator == CssPixels::default() {
        return CssPixels::default();
    }
    if use_border_box {
        return (ratio.multiply(content_block_size + block_before + block_after) - inline_before - inline_after)
            .max(CssPixels::default());
    }
    ratio.multiply(content_block_size)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BaselineSet {
    First,
    Last,
}

/// Lay out a pending absolutely positioned box in the frame of its containing block.
pub(crate) fn lay_out_pending_abspos_child(
    run: &FormattingContextRun,
    entry: abspos_inputs::PendingAbsposChild,
) -> CssPixels {
    let frame = frame_established_by(&run.pass, entry.containing_block());
    let framed_run;
    let run = if frame == run.pass.frame {
        run
    } else {
        framed_run = run.in_frame_of(frame);
        &framed_run
    };
    abspos_engine::AbsposEngine::for_run(run).layout_pending_child(run, entry)
}

/// What placing a child takes from its layout and from its parent: what the child's fragment shows of the box's own
/// layout, in the frame of the run placing it, and what the parent decided about the child besides where it goes.
#[derive(Clone)]
pub(crate) struct PlacedChild {
    pub(crate) geometry: fragment_tree::FragmentGeometry,
    /// What the parent decided about the child before placing it, which placing it adds the placement to.
    pub(crate) facts_decided_by_parent: run_state::FactsDecidedByParent,
    /// The offset the relative positioning of the fragmented inline boxes a block-level child interrupts gives the
    /// child's committed fragment.
    pub(crate) offset_from_relatively_positioned_inline_ancestors: FfiCssPixelPoint,
    /// For an absolutely positioned child, the inputs it was laid out with, which name the containing block it is
    /// placed in.
    pub(crate) abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
    /// How far the parent moves the laid out contents of the child, in the frame of the run placing it: the boxes
    /// and lines the child's run laid out, and what that run hands past the child.
    pub(crate) contents_shift: FfiCssPixelPoint,
}

impl PlacedChild {
    /// A child whose fragment shows `geometry` before its parent decided anything about it.
    pub(crate) fn new(geometry: fragment_tree::FragmentGeometry) -> Self {
        Self {
            geometry,
            facts_decided_by_parent: run_state::FactsDecidedByParent::default(),
            offset_from_relatively_positioned_inline_ancestors: FfiCssPixelPoint::default(),
            abspos_layout_inputs: None,
            contents_shift: FfiCssPixelPoint::default(),
        }
    }

    /// A child laid out as `layout` shows it, with the lines its run laid out in it, before its parent decided anything
    /// about it.
    pub(crate) fn of_layout(layout: &ChildLayout) -> Self {
        Self::new(fragment_tree::FragmentGeometry {
            cells: layout.cells(),
            line_data: match layout {
                ChildLayout::SizedInParentRun { .. } => None,
                ChildLayout::Laid(layout) => layout.line_data().cloned(),
            },
        })
    }

    /// A box that `run` lays out in `cells`, which hold it in the run's frame, with `lines`, before its parent decided
    /// anything about it.
    pub(crate) fn laid_out_here(
        cells: used_values::RootInputCells,
        lines: Option<used_values::LineData>,
        run: &FormattingContextRun,
    ) -> Self {
        let pass = &run.pass;
        Self::new(fragment_tree::FragmentGeometry {
            cells,
            // NB: Only a run that builds fragments shows the lines it laid out in the boxes it places.
            line_data: run
                .fragments
                .is_some()
                .then(|| {
                    lines.map(|lines| {
                        std::sync::Arc::new(inline_content::InlineContent::finish(
                            lines,
                            pass.arena(),
                            cells.content_inline_size,
                            pass.frame.writing_mode(),
                        ))
                    })
                })
                .flatten(),
        })
    }

    /// The child with the insets its parent resolved for it as an in-flow box.
    pub(crate) fn with_in_flow_box_insets(mut self, insets: abspos_engine::InFlowBoxInsets) -> Self {
        if let Some(used_insets) = insets.used_insets {
            self.facts_decided_by_parent.used_insets = used_insets;
        }
        if let Some(default_scroll_shift) = insets.default_scroll_shift {
            self.facts_decided_by_parent.default_scroll_shift = Some(default_scroll_shift);
        }
        self
    }

    /// The child with what its parent decided its fragment shows of the parent's layout.
    pub(crate) fn with_fragment_facts(mut self, fragment_facts: run_state::FragmentFactsDecidedByParent) -> Self {
        self.facts_decided_by_parent.fragment_facts = fragment_facts;
        self
    }

    /// The child, whose laid out contents its parent moves by `shift` in the frame of the run placing it.
    pub(crate) fn with_contents_shift(mut self, shift: FfiCssPixelPoint) -> Self {
        self.contents_shift = shift;
        self
    }

    /// The child, a block-level box of a block container's flow, with the margin that flow leaves past its block end.
    pub(crate) fn with_block_end_margin_collapsed_in_flow(mut self, margin: CssPixels) -> Self {
        self.facts_decided_by_parent
            .fragment_facts
            .show
            .block_end_margin_collapsed_in_flow = Some(margin);
        self
    }

    /// The child with what the formatting context that places it holds of its sizes and its place.
    pub(crate) fn with_size_held(mut self, size_held: fragment_tree::SizeHeld) -> Self {
        self.facts_decided_by_parent.fragment_facts.show.size_held = size_held;
        self
    }

    /// The child, a block-level box, with the offset the relative positioning of the inline boxes it interrupts gives
    /// it.
    pub(crate) fn with_offset_from_relatively_positioned_inline_ancestors(mut self, offset: FfiCssPixelPoint) -> Self {
        self.offset_from_relatively_positioned_inline_ancestors = offset;
        self
    }
}

/// Places `node` at `offset` in its containing block, taking in what the layout of the box handed its placement. An
/// absolutely positioned child is placed in the containing block its layout inputs name, and hands its link those
/// inputs.
pub(crate) fn place_child(
    run: &FormattingContextRun,
    node: Node,
    placed_child: PlacedChild,
    offset: FfiCssPixelPoint,
    containing_line_box_fragment: Option<used_values::LineBoxFragmentCoordinate>,
    fragment_arrival: Option<fragment_tree::RunRootFragment>,
) -> Option<fragment_tree::PlacedFragment> {
    let abspos_layout_inputs = placed_child.abspos_layout_inputs;
    let containing_block = abspos_layout_inputs
        .as_ref()
        .map_or_else(|| run.in_flow_containing_block(node), |inputs| inputs.containing_block);
    let pass = &run.pass;
    let placement = run_state::BoxPlacement {
        content_offset_in_containing_block: offset,
        containing_block,
    };
    let Some(fragments) = run.fragments else {
        debug_assert!(
            fragment_arrival.is_none(),
            "a run that builds no fragments is handed none"
        );
        return None;
    };
    let PlacedChild {
        geometry,
        facts_decided_by_parent,
        offset_from_relatively_positioned_inline_ancestors,
        contents_shift,
        ..
    } = placed_child;
    debug_assert!(
        facts_decided_by_parent.placement.is_none(),
        "a child is handed to placement before it is placed"
    );
    let facts_decided_by_parent = run_state::FactsDecidedByParent {
        placement: Some(placement),
        ..facts_decided_by_parent
    };
    debug_assert!(
        fragment_arrival
            .as_ref()
            .is_none_or(|root| root.fragment.node == node && !fragments.left_child_unplaced(node)),
        "a box is placed with fragments handed to it for another box, or after it was left unplaced"
    );
    let physical_contents_shift = pass.frame.offset_to_physical(contents_shift);
    let node_facts = NodeFacts::new(pass, node);
    // NB: An outermost svg element is laid out as a CSS box, so its clip path is laid out as a CSS box's is.
    let has_svg_resource = node_facts.is_box()
        && (!crate::painting::style_queries::kind_is_svg_element_box(node_facts.data().kind.get())
            || is_outermost_svg_box(pass, node))
        && node_facts
            .computed_values_view_if_styled()
            .is_some_and(|style| crate::painting::style_queries::references_svg_resource(style.mask()));
    let is_anchor_candidate = node_facts.is_box() && node_facts.is_anchor_candidate();
    let committed_offset = point_add(
        offset,
        committed_offset_delta_at_placement(
            &node_facts,
            facts_decided_by_parent.used_insets,
            offset_from_relatively_positioned_inline_ancestors,
        ),
    );
    let line_box_index = containing_line_box_fragment.and_then(|coordinate| {
        node_facts
            .is_non_fragmented_box()
            .then(|| u32::try_from(coordinate.line_box_index).expect("a line box index fits in 32 bits"))
    });
    if physical_contents_shift == FfiCssPixelPoint::default()
        && !has_svg_resource
        && !is_anchor_candidate
        && fragments.can_place_directly(node, fragment_arrival.as_ref())
    {
        let cells_for_abspos = cells_kept_for_contained_abspos(run, node, node_facts.data(), &geometry.cells);
        return Some(fragments.place_directly(
            pass,
            node,
            fragment_arrival,
            abspos_layout_inputs,
            placement,
            geometry,
            facts_decided_by_parent,
            line_box_index,
            committed_offset,
            cells_for_abspos,
        ));
    }
    Some(place_child_slow(
        run,
        fragments,
        node,
        node_facts.data(),
        placement,
        geometry,
        facts_decided_by_parent,
        abspos_layout_inputs,
        committed_offset,
        line_box_index,
        fragment_arrival,
        physical_contents_shift,
        has_svg_resource,
        is_anchor_candidate,
    ))
}

#[allow(clippy::too_many_arguments)]
fn place_child_slow(
    run: &FormattingContextRun,
    fragments: &fragment_tree::RunFragmentBuilder,
    node: Node,
    data: &NodeData,
    placement: run_state::BoxPlacement,
    mut geometry: fragment_tree::FragmentGeometry,
    facts_decided_by_parent: run_state::FactsDecidedByParent,
    abspos_layout_inputs: Option<std::sync::Arc<abspos_inputs::AbsposLayoutInputs>>,
    committed_offset: FfiCssPixelPoint,
    line_box_index: Option<u32>,
    fragment_arrival: Option<fragment_tree::RunRootFragment>,
    physical_contents_shift: FfiCssPixelPoint,
    has_svg_resource: bool,
    is_anchor_candidate: bool,
) -> fragment_tree::PlacedFragment {
    let pass = &run.pass;
    let fragment_arrival = if physical_contents_shift == FfiCssPixelPoint::default() {
        fragment_arrival
    } else {
        // NB: The lines and what the run hands past the child are in the frame the child lays out its contents in.
        let contents_shift_in_own_frame =
            frame_established_by(pass, node).offset_from_physical(physical_contents_shift);
        geometry.line_data = geometry
            .line_data
            .map(|lines| fragment_tree::lines_translated_by(pass, node, lines, contents_shift_in_own_frame));
        fragment_arrival.map(|root| root.translated_by(contents_shift_in_own_frame))
    };
    match fragment_arrival {
        Some(root) => fragments.take_in_child_root_at_placement(node, root, pass),
        None => fragments.open_fragment_of_placed_box(node),
    }
    fragments.note_placed_box(
        &run.pass,
        node,
        placement,
        cells_kept_for_contained_abspos(run, node, data, &geometry.cells),
    );
    let mut abspos_block_end = None;
    loop {
        let batch = fragments.take_drainable_abspos(node, pass);
        if batch.is_empty() {
            break;
        }
        for entry in batch {
            let child = entry.child_box;
            let block_end = lay_out_pending_abspos_child(run, entry);
            // Only a break inside the parent needs the extent of these children.
            if facts_decided_by_parent.fragment_facts.breaks.continues_in_next && pass.parent(child) == node {
                abspos_block_end = Some(abspos_block_end.map_or(block_end, |end: CssPixels| end.max(block_end)));
            }
        }
    }
    if has_svg_resource {
        let metrics = &geometry.cells;
        let collapsed = metrics.uses_collapsing_borders_model();
        svg_formatting_context::lay_out_css_box_resources(
            run,
            node,
            pass.frame.size_to_physical(
                metrics.border_box_inline_size(collapsed),
                metrics.border_box_block_size(collapsed),
            ),
        );
    }
    let own_anchor_candidate_border_box_rect = is_anchor_candidate.then(|| {
        let metrics = &geometry.cells;
        let collapsed = metrics.uses_collapsing_borders_model();
        CssPixelRect {
            x: committed_offset.x - metrics.border_box_left(collapsed),
            y: committed_offset.y - metrics.border_box_top(collapsed),
            width: metrics.border_box_inline_size(collapsed),
            height: metrics.border_box_block_size(collapsed),
        }
    });
    let placed = fragments.build_fragment_for_placed_box(
        pass,
        node,
        (!placement.containing_block.is_invalid()).then_some(placement.containing_block),
        geometry,
        facts_decided_by_parent,
        abspos_layout_inputs,
        line_box_index,
        committed_offset,
        own_anchor_candidate_border_box_rect,
        physical_contents_shift,
    );
    fragment_tree::PlacedFragment {
        abspos_block_end,
        ..placed
    }
}

/// The sizes and box sides `cells_in_run_frame` of `node`, which `run` is placing, where the box may be the containing
/// block of absolutely positioned boxes the run lays out at its placement or later.
pub(super) fn cells_kept_for_contained_abspos(
    run: &FormattingContextRun,
    node: Node,
    data: &NodeData,
    cells_in_run_frame: &used_values::RootInputCells,
) -> Option<fragment_tree::CellsInFrame> {
    let may_contain_abspos = node_facts::has_flag(data, NodeFlag::EstablishesAbsolutePositionContainingBlock)
        || node_facts::has_flag(data, NodeFlag::EstablishesFixedPositionContainingBlock)
        || data.parent.get().is_invalid()
        || run
            .fragments
            .is_some_and(|fragments| fragments.any_pending_abspos_contained_by(node));
    if !may_contain_abspos {
        return None;
    }
    Some(fragment_tree::CellsInFrame {
        cells: *cells_in_run_frame,
        frame: run.pass.frame,
    })
}

pub(super) fn committed_offset_delta_at_placement(
    facts: &NodeFacts<'_>,
    used_insets: run_state::UsedInsets,
    offset_from_relatively_positioned_inline_ancestors: FfiCssPixelPoint,
) -> FfiCssPixelPoint {
    let mut delta = FfiCssPixelPoint::default();
    if !facts.is_non_fragmented_box() {
        return delta;
    }
    if facts.is_relatively_positioned() {
        delta.x += used_insets.left;
        delta.y += used_insets.top;
    }
    delta.x += offset_from_relatively_positioned_inline_ancestors.x;
    delta.y += offset_from_relatively_positioned_inline_ancestors.y;
    delta
}

pub(crate) fn register_contained_abspos_child(
    pass: &LayoutPass<'_>,
    fragments: Option<&fragment_tree::RunFragmentBuilder>,
    coordinate_space_box: Node,
    child: Node,
    static_position_rect: abspos_inputs::StaticPositionRect,
    containing_block_info_override: Option<abspos_inputs::AbsposContainingBlockInfo>,
) {
    let Some(fragments) = fragments else {
        return;
    };
    let mut entry = abspos_inputs::PendingAbsposChild {
        child_box: child,
        coordinate_space_box,
        static_position_rect,
        containing_block_info_override,
        containing_block_search: abspos_inputs::ContainingBlockSearch::starting_at(
            child,
            NodeFacts::new(pass, child).is_fixed_position(),
        ),
    };
    resolve_pending_abspos_containing_block(pass, &mut entry, fragments.root_node());
    fragments.register_pending_abspos(coordinate_space_box, entry);
}

/// The containing block `node` is laid out in, within the run rooted at `run_root`.
pub(crate) fn containing_block_laid_out_in(pass: &LayoutPass<'_>, node: Node, run_root: Node) -> Node {
    let facts = NodeFacts::new(pass, node);
    if !facts.is_absolutely_positioned() {
        return pass.in_flow_containing_block(node);
    }
    let mut search = abspos_inputs::ContainingBlockSearch::starting_at(node, facts.is_fixed_position());
    pass.arena().continue_containing_block_search(&mut search, run_root);
    search.containing_block
}

pub(crate) fn resolve_pending_abspos_containing_block(
    pass: &LayoutPass<'_>,
    entry: &mut abspos_inputs::PendingAbsposChild,
    limit: Node,
) {
    if !entry.containing_block().is_invalid() {
        return;
    }
    pass.arena()
        .continue_containing_block_search(&mut entry.containing_block_search, limit);
}

/// Whether `baseline_set` of a box comes from its content baselines, where it has them, rather than from its block-end
/// margin edge.
fn baseline_set_derives_from_content(facts: &NodeFacts<'_>, style: StyleValues<'_>, baseline_set: BaselineSet) -> bool {
    let display = facts.display();
    let is_flex_or_grid_container = display.is_flex_inside() || display.is_grid_inside();

    // https://drafts.csswg.org/css2/#propdef-vertical-align
    // The baseline of an 'inline-block' is the baseline of its last line box in the normal flow, unless it has either
    // no in-flow line boxes or if its 'overflow' property has a computed value other than 'visible', in which case the
    // baseline is the bottom margin edge.
    // https://drafts.csswg.org/css-align-3/#baseline-rules
    // CSS Align restates this overflow exception as only applying to the last baseline set: "for legacy reasons if its
    // baseline-source is auto (the initial value) a block-level or inline-level block container that is a scroll
    // container always has a last baseline set, whose baselines all correspond to its block-end margin edge". First
    // baseline sets always derive from content; so do flex and grid containers, which are not block containers.
    // AD-HOC: A box with button layout derives its baselines from its content even when its overflow makes it a
    //         scroll container, rather than taking its block-end margin edge, so that a button with overflow: hidden
    //         sits on the line by the text it shows, as pages expect.
    //         https://html.spec.whatwg.org/multipage/rendering.html#button-layout
    let derive_baseline_from_content = baseline_set == BaselineSet::First
        || style.baseline_source() != crate::css::css_enums::baseline_source::AUTO
        || is_flex_or_grid_container
        || facts.uses_button_layout()
        || !facts.is_scroll_container();

    // AD-HOC: We also use the content-derived baseline for <input> elements with block children, even when their
    //         overflow makes them scroll containers. The internal shadow tree baseline should determine the control's
    //         baseline for proper alignment with adjacent text.
    //         https://html.spec.whatwg.org/multipage/rendering.html#form-controls
    derive_baseline_from_content || (facts.is_html_input_element() && !facts.children_are_inline())
}

pub(crate) fn box_baseline_with_content_baselines(
    pass: &LayoutPass<'_>,
    box_: Node,
    metrics: &impl BoxMetricCells,
    baseline_set: BaselineSet,
    content_baselines: DerivedBaselines,
) -> CssPixels {
    box_baseline_and_source(pass, box_, metrics, baseline_set, content_baselines).0
}

/// Where the baseline of a box comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoxBaselineSource {
    /// The box's contents give it.
    Content,
    /// The box has no baseline set, so it's synthesized from its block-end margin edge.
    Synthesized,
    /// The box is a scroll container whose last baseline set is the legacy one at its block-end margin edge, though its
    /// contents give it one.
    LegacyBlockEndEdge,
    /// Its vertical-align or the kind of box it is puts it elsewhere.
    Other,
}

pub(crate) fn box_baseline_and_source(
    pass: &LayoutPass<'_>,
    box_: Node,
    metrics: &impl BoxMetricCells,
    baseline_set: BaselineSet,
    content_baselines: DerivedBaselines,
) -> (CssPixels, BoxBaselineSource) {
    let facts = NodeFacts::new(pass, box_);
    let style = facts.style();
    let collapsed = metrics.uses_collapsing_borders_model();

    // https://drafts.csswg.org/css2/#propdef-vertical-align
    if facts.vertical_align_applies() && style.vertical_align_is_keyword() {
        match style.vertical_align_keyword() {
            vertical_align::TOP => {
                // Top: Align the top of the aligned subtree with the top of the line box.
                return (metrics.border_box_top(collapsed), BoxBaselineSource::Other);
            }
            vertical_align::MIDDLE => {
                // Middle: Align the vertical midpoint of the box with the baseline of the parent box plus half the x-height of the parent.
                let containing_block = pass.in_flow_containing_block(box_);
                assert!(!containing_block.is_invalid());
                let containing_style = StyleValues::for_node(pass, containing_block);
                return (
                    metrics.margin_box_block_size(collapsed) / 2
                        + CssPixels::nearest_value_for_f32(containing_style.font_x_height() / 2.0),
                    BoxBaselineSource::Other,
                );
            }
            vertical_align::_LIBWEB_BASELINE_MIDDLE => {
                // NB: The vertical midpoint of the box is aligned with the baseline of the parent box.
                return (metrics.margin_box_block_size(collapsed) / 2, BoxBaselineSource::Other);
            }
            vertical_align::BOTTOM => {
                // Bottom: Align the bottom of the aligned subtree with the bottom of the line box.
                return (
                    metrics.content_block_size() + metrics.margin_box_top(collapsed),
                    BoxBaselineSource::Other,
                );
            }
            vertical_align::TEXT_TOP => {
                // TextTop: Align the top of the box with the top of the parent's content area (see 10.6.1).
                return (style.font_size(), BoxBaselineSource::Other);
            }
            vertical_align::TEXT_BOTTOM => {
                // TextBottom: Align the bottom of the box with the bottom of the parent's content area (see 10.6.1).
                let containing_block = pass.in_flow_containing_block(box_);
                assert!(!containing_block.is_invalid());
                let containing_style = StyleValues::for_node(pass, containing_block);
                return (
                    metrics.margin_box_block_size(collapsed)
                        - CssPixels::nearest_value_for_f32(containing_style.font_descent()),
                    BoxBaselineSource::Other,
                );
            }
            _ => {}
        }
    }

    // INTEROP: A range input's baseline is its bottom border edge in Chrome, whatever its internal layout.
    if facts.is_range_input_box() {
        return (
            metrics.margin_box_top(collapsed) + metrics.content_block_size() + metrics.border_box_bottom(collapsed),
            BoxBaselineSource::Other,
        );
    }

    // AD-HOC: A checkbox or radio button with its native appearance takes its bottom border edge as its baseline,
    //         rather than the bottom margin edge of a replaced box, so the control sits on the line next to its label
    //         text instead of above it. With "appearance: none" it's an ordinary box, and its baseline is synthesized
    //         as usual.
    if facts.is_non_devolvable_widget() {
        return (
            metrics.margin_box_top(collapsed) + metrics.content_block_size() + metrics.border_box_bottom(collapsed),
            BoxBaselineSource::Other,
        );
    }

    let derive_baseline_from_content = baseline_set_derives_from_content(&facts, style, baseline_set);

    let content_baseline = match baseline_set {
        BaselineSet::First => content_baselines.first,
        BaselineSet::Last => content_baselines.last,
    };
    if let Some(content_baseline) = content_baseline
        && derive_baseline_from_content
    {
        let baseline = metrics.margin_box_top(collapsed) + content_baseline;
        // https://drafts.csswg.org/css-align-3/#baseline-export
        // "if the position of a scroll container's first/last baseline is outside its border edge, that baseline's
        // position is clamped to the border edge."
        if facts.is_scroll_container() {
            let border_box_top = metrics.margin_top();
            let border_box_bottom = border_box_top + metrics.border_box_block_size(collapsed);
            return (
                baseline.max(border_box_top).min(border_box_bottom),
                BoxBaselineSource::Content,
            );
        }
        return (baseline, BoxBaselineSource::Content);
    }

    // AD-HOC: Inline buttons without a content baseline synthesize one from their content-box bottom edge in
    //         Chromium and Firefox, rather than the margin-box edge used by ordinary inline-blocks.
    if facts.uses_button_layout() && facts.display().is_inline_outside() && content_baseline.is_none() {
        return (
            metrics.margin_box_top(collapsed) + metrics.content_block_size(),
            BoxBaselineSource::Other,
        );
    }

    // If the box has no baseline set, the bottom margin edge of the box is metrics.
    let source = if content_baseline.is_some() {
        BoxBaselineSource::LegacyBlockEndEdge
    } else {
        BoxBaselineSource::Synthesized
    };
    (metrics.margin_box_block_size(collapsed), source)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaselinePurpose {
    Container,
    InlineAlignment,
}

pub(crate) fn inline_box_baseline(
    pass: &LayoutPass<'_>,
    box_: Node,
    metrics: &impl BoxMetricCells,
    content_baselines: DerivedBaselines,
) -> (CssPixels, BoxBaselineSource) {
    box_baseline_for_purpose(
        pass,
        box_,
        metrics,
        BaselineSet::Last,
        content_baselines,
        BaselinePurpose::InlineAlignment,
    )
}

fn box_baseline_for_purpose(
    pass: &LayoutPass<'_>,
    box_: Node,
    metrics: &impl BoxMetricCells,
    baseline_set: BaselineSet,
    content_baselines: DerivedBaselines,
    purpose: BaselinePurpose,
) -> (CssPixels, BoxBaselineSource) {
    let (baseline_set, content_baselines) =
        baseline_set_for_purpose(pass, box_, baseline_set, content_baselines, purpose);
    box_baseline_and_source(pass, box_, metrics, baseline_set, content_baselines)
}

/// The baseline set that a box aligns by for `purpose`, and its content baselines, where that set's last baseline is
/// the one its contents give it for inline alignment.
fn baseline_set_for_purpose(
    pass: &LayoutPass<'_>,
    box_: Node,
    mut baseline_set: BaselineSet,
    mut content_baselines: DerivedBaselines,
    purpose: BaselinePurpose,
) -> (BaselineSet, DerivedBaselines) {
    if purpose == BaselinePurpose::InlineAlignment {
        let facts = NodeFacts::new(pass, box_);
        let display = facts.display();
        // https://drafts.csswg.org/css-inline-3/#baseline-source
        // auto: Specifies last-baseline alignment for inline-block, first-baseline alignment for everything else.
        // INTEROP: Flex and grid containers contribute their first baseline through inline-block ancestors too.
        // NB: A button's anonymous content wrapper preserves the last baseline of multiline button content.
        let flex_or_grid_baseline =
            (display.is_flex_inside() || display.is_grid_inside()) && !facts.is_anonymous_button_content_wrapper();
        // https://www.w3.org/TR/CSS22/tables.html#height-layout
        // The baseline of an 'inline-table' is the baseline of the first row of the table.
        let inline_table_baseline = display.is_inline_outside() && facts.is_table_wrapper();
        use crate::css::css_enums::baseline_source;
        match StyleValues::for_node(pass, box_).baseline_source() {
            // https://drafts.csswg.org/css-inline-3/#baseline-source
            // Specifies first-baseline alignment.
            baseline_source::FIRST => baseline_set = BaselineSet::First,
            // Specifies last-baseline alignment.
            baseline_source::LAST => baseline_set = BaselineSet::Last,
            _ if flex_or_grid_baseline || inline_table_baseline => baseline_set = BaselineSet::First,
            _ if facts.is_block_container()
                && (display.is_flow_inside() || display.is_flow_root_inside())
                && !facts.uses_button_layout() =>
            {
                // A block container with no contributing line has no inline-alignment baseline, even when its
                // contents provide table baselines for other alignment contexts.
                // https://www.w3.org/TR/CSS22/visudet.html#leading
                content_baselines.last = content_baselines.inline_alignment;
                content_baselines.last_mirror_shift = content_baselines.inline_alignment_mirror_shift;
            }
            _ => {
                if content_baselines.inline_alignment.is_some() {
                    content_baselines.last = content_baselines.inline_alignment;
                    content_baselines.last_mirror_shift = content_baselines.inline_alignment_mirror_shift;
                }
            }
        }
    }
    (baseline_set, content_baselines)
}

/// First and last baseline sets derived for one box, relative to its content
/// box. Laying out a box's contents returns them. A formatting context records
/// its own root box's baselines on the instance. The side that ran the context
/// or laid the box out hands them back with the box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DerivedBaselines {
    pub(crate) first: Option<CssPixels>,
    pub(crate) last: Option<CssPixels>,
    // NB: Inline alignment can export a descendant flex/grid first baseline through block containers while
    //     ordinary container derivation must retain the distinct last baseline set.
    pub(crate) inline_alignment: Option<CssPixels>,
    /// How far the first and last baselines move where the lines that give them are mirrored within themselves, as
    /// vertical-lr lines are where they are placed, since their line-over side is their block-end side. A parent that
    /// lays the box out in its own flow takes the baselines as they are, and one in an orthogonal flow, which reads
    /// them across that flow, moves them by this.
    pub(crate) first_mirror_shift: CssPixels,
    pub(crate) last_mirror_shift: CssPixels,
    /// The mirror shift of the inline-alignment baseline, which may come from another line than the last baseline.
    pub(crate) inline_alignment_mirror_shift: CssPixels,
}

/// The baselines of a block container whose lines are `lines`, where `lines_are_flipped` says whether its line-over side
/// is its block-end side, as in vertical-lr, and `distance_to_dominant_baseline` how far the dominant baseline of the
/// lines lies from the alphabetic baseline they record, toward their line-over side.
pub(crate) fn derive_baselines_from_lines(
    lines: &[line_box::LineBoxData],
    lines_are_flipped: bool,
    distance_to_dominant_baseline: CssPixels,
) -> DerivedBaselines {
    // https://drafts.csswg.org/css-align-3/#baseline-export
    // The first/last baseline set of a block container is taken from the first/last in-flow line box in the block
    // container or the first/last in-flow block-level child in the block container that contributes a set of first/last
    // baselines, whichever comes first/last.
    let baselines = lines.iter().filter(|line| !line.is_empty()).map(|line| {
        if let Some(block) = &line.block_level_box {
            return block.baselines;
        }
        // https://drafts.csswg.org/css-inline-3/#baseline-types
        // NB: A line box exports the baselines of its root inline box, which aligns by its dominant baseline.
        let baseline = line.physical_vertical_end() - line.block_length + line.baseline - distance_to_dominant_baseline;
        // https://drafts.csswg.org/css-writing-modes-4/#line-orientation
        // NB: The line-over side of a vertical-lr line is its block-end side, where its glyphs face, so its content is
        //     mirrored within the line as it is placed, and so is its baseline.
        let mirror_shift = if lines_are_flipped {
            line.mirrored_block_offset(baseline, CssPixels::default()) - baseline
        } else {
            CssPixels::default()
        };
        DerivedBaselines {
            first: Some(baseline),
            last: Some(baseline),
            inline_alignment: Some(baseline),
            first_mirror_shift: mirror_shift,
            last_mirror_shift: mirror_shift,
            inline_alignment_mirror_shift: mirror_shift,
        }
    });
    let first = baselines.clone().find(|line| line.first.is_some());
    let last = baselines.clone().rev().find(|line| line.last.is_some());
    let inline_alignment = baselines.rev().find(|line| line.inline_alignment.is_some());
    DerivedBaselines {
        first: first.and_then(|line| line.first),
        last: last.and_then(|line| line.last),
        inline_alignment: inline_alignment.and_then(|line| line.inline_alignment),
        first_mirror_shift: first.map_or_else(CssPixels::default, |line| line.first_mirror_shift),
        last_mirror_shift: last.map_or_else(CssPixels::default, |line| line.last_mirror_shift),
        inline_alignment_mirror_shift: inline_alignment
            .map_or_else(CssPixels::default, |line| line.inline_alignment_mirror_shift),
    }
}

impl DerivedBaselines {
    /// These baselines, relative to the content box of a box with `metrics`, clamped to its border edge. The mirror
    /// shifts are clamped along with them, so the baselines stay within that edge where the box's lines are mirrored.
    pub(crate) fn clamped_to_border_edge(self, metrics: &impl BoxMetricCells) -> Self {
        let collapsed = metrics.uses_collapsing_borders_model();
        let border_box_top = metrics.margin_top() - metrics.margin_box_top(collapsed);
        let border_box_bottom = border_box_top + metrics.border_box_block_size(collapsed);
        let clamp = |baseline: CssPixels| baseline.max(border_box_top).min(border_box_bottom);
        let clamped_shift = |baseline: Option<CssPixels>, shift: CssPixels| {
            baseline.map_or(shift, |baseline| clamp(baseline + shift) - clamp(baseline))
        };
        Self {
            first: self.first.map(clamp),
            last: self.last.map(clamp),
            inline_alignment: self.inline_alignment.map(clamp),
            first_mirror_shift: clamped_shift(self.first, self.first_mirror_shift),
            last_mirror_shift: clamped_shift(self.last, self.last_mirror_shift),
            inline_alignment_mirror_shift: clamped_shift(self.inline_alignment, self.inline_alignment_mirror_shift),
        }
    }

    /// Folds in the baselines a child laid out after the children folded in so far gives its container. A block
    /// container with block-level children takes its first baseline from the first in-flow child that has one, and its
    /// last baselines from the last.
    pub(crate) fn fold_in_later_child(&mut self, child: DerivedBaselines) {
        if self.first.is_none() && child.first.is_some() {
            self.first = child.first;
            self.first_mirror_shift = child.first_mirror_shift;
        }
        if child.last.is_some() {
            self.last = child.last;
            self.last_mirror_shift = child.last_mirror_shift;
        }
        if child.inline_alignment.is_some() {
            self.inline_alignment = child.inline_alignment;
            self.inline_alignment_mirror_shift = child.inline_alignment_mirror_shift;
        }
    }

    /// These baselines, `offset` further along the block axis.
    pub(crate) fn moved_down_by(self, offset: CssPixels) -> Self {
        Self {
            first: self.first.map(|baseline| offset + baseline),
            last: self.last.map(|baseline| offset + baseline),
            inline_alignment: self.inline_alignment.map(|baseline| offset + baseline),
            ..self
        }
    }
}

/// Whether `container`, a block container with block-level children, derives its baselines from those of `child`.
pub(crate) fn child_gives_container_baselines(pass: &LayoutPass<'_>, container: Node, child: Node) -> bool {
    let facts = NodeFacts::new(pass, container);
    let child_facts = NodeFacts::new(pass, child);
    // NB: Flex and grid containers derive their baselines from their items instead.
    child_facts.is_flow_layout_participant()
        && !child_facts.is_floating()
        && !(facts.is_fieldset_box() && facts.rendered_legend() == child)
        && table_formatting_context::child_participates_in_table_run(facts.display(), &child_facts)
        // A table wrapper box has the baselines of its table box, not of a caption above it: "The baseline of an
        // 'inline-table' is the baseline of the first row of the table."
        // https://www.w3.org/TR/CSS22/tables.html#height-layout
        && !(facts.is_table_wrapper() && !child_facts.display().is_table_inside())
}

/// The baselines `child` gives its container, relative to the container's content box.
pub(crate) fn baselines_laid_out_child_gives_container(
    pass: &LayoutPass<'_>,
    child: LaidOutChild<'_, impl BoxMetricCells>,
) -> DerivedBaselines {
    let baseline = |baseline_set, purpose| {
        let position = baseline_of_laid_out_child_for_purpose(
            pass,
            child,
            baseline_set,
            ChildBaselineSource::Own,
            purpose,
            SynthesizedBaseline::default(),
        );
        let mirror_shift = mirror_shift_of_child_baseline_for_purpose(
            pass,
            child.node,
            child.metrics,
            child.content_baselines,
            baseline_set,
            ChildBaselineSource::Own,
            purpose,
        );
        (position, mirror_shift)
    };
    let auto_block_baseline = |facts: &NodeFacts<'_>| {
        let display = facts.display();
        facts.is_block_container()
            && (display.is_flow_inside() || display.is_flow_root_inside())
            && !facts.uses_button_layout()
            && facts.style().baseline_source() == crate::css::css_enums::baseline_source::AUTO
    };
    let mut baselines = DerivedBaselines::default();
    let first = baseline(BaselineSet::First, BaselinePurpose::Container);
    (baselines.first, baselines.first_mirror_shift) = first;
    let facts = NodeFacts::new(pass, child.node);
    let content = child.content_baselines;
    if content.last.is_none() {
        if facts.is_scroll_container() && !facts.is_in_user_agent_shadow_tree() && auto_block_baseline(&facts) {
            // https://drafts.csswg.org/css-align-3/#baseline-export
            // However, for legacy reasons if its baseline-source is auto (the initial value) a block-level or
            // inline-level block container that is a block-axis scroll container always has a last baseline set, whose
            // baselines all correspond to its block-end margin edge.
            // AD-HOC: The tracks inside <progress> and <meter> clip their fills. Using a track's margin edge would
            // align the control by the track instead of the control's own bottom edge.
            let collapsed = child.metrics.uses_collapsing_borders_model();
            let edge = child.content_offset.y
                + child.metrics.content_block_size()
                + child.metrics.margin_box_bottom(collapsed);
            baselines.last = Some(edge);
            baselines.inline_alignment = Some(edge);
        }
        return baselines;
    }

    // The first and last sets use the same calculation unless a scroll
    // container takes the last one from its block-end margin edge.
    let same_set = content.first == content.last
        && content.first_mirror_shift == content.last_mirror_shift
        && !facts.is_scroll_container();
    (baselines.last, baselines.last_mirror_shift) = if same_set {
        first
    } else {
        baseline(BaselineSet::Last, BaselinePurpose::Container)
    };
    if facts.is_table_wrapper() {
        return baselines;
    }
    if content.inline_alignment.is_none() && !facts.is_scroll_container() && auto_block_baseline(&facts) {
        return baselines;
    }
    // Inline alignment chooses the first set, the last set or the inline
    // baseline of the contents. Often a single line supplied all three.
    (baselines.inline_alignment, baselines.inline_alignment_mirror_shift) = if same_set
        && content.inline_alignment == content.first
        && content.inline_alignment_mirror_shift == content.first_mirror_shift
    {
        first
    } else {
        baseline(BaselineSet::Last, BaselinePurpose::InlineAlignment)
    };
    baselines
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChildBaselineSource {
    Own,
    OwnOrSynthesized,
    Synthesized,
}

/// A child its parent laid out: its sizes and box sides, the baselines of its contents, and the offset of its content
/// box in its containing block, or the origin while it is not placed.
pub(crate) struct LaidOutChild<'metrics, Metrics: BoxMetricCells> {
    pub(crate) node: Node,
    pub(crate) metrics: &'metrics Metrics,
    pub(crate) content_baselines: DerivedBaselines,
    pub(crate) content_offset: FfiCssPixelPoint,
}

impl<Metrics: BoxMetricCells> Clone for LaidOutChild<'_, Metrics> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Metrics: BoxMetricCells> Copy for LaidOutChild<'_, Metrics> {}

/// Which baseline a flex or grid item synthesizes from its border box, where it has none of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SynthesizedBaseline {
    /// Whether the line-under side is the block-start side, as for vertical-lr lines.
    pub(crate) line_under_is_block_start: bool,
    /// Whether the alignment context's dominant baseline is the central one rather than the alphabetic one.
    pub(crate) central: bool,
}

impl SynthesizedBaseline {
    /// The synthesized baseline of a box with `metrics`, from the block-start edge of its margin box.
    // https://drafts.csswg.org/css-align-3/#synthesize-baseline
    // To synthesize baselines from a rectangle (or two parallel lines), synthesize the alphabetic baseline from the
    // line-under line, and the central baseline by averaging the positions of the two edges or lines.
    // [...] grid and flex items synthesize from their border edges
    pub(crate) fn distance_from_margin_box_start(self, metrics: &impl BoxMetricCells) -> CssPixels {
        let border_box_block_size = metrics.border_box_block_size(metrics.uses_collapsing_borders_model());
        let from_border_box_start = match (self.central, self.line_under_is_block_start) {
            (true, true) => border_box_block_size / 2,
            (true, false) => border_box_block_size - border_box_block_size / 2,
            (false, true) => CssPixels::default(),
            (false, false) => border_box_block_size,
        };
        metrics.margin_top() + from_border_box_start
    }
}

/// The baseline of `child`, relative to its container's margin edge. A synthesized baseline comes from the child's
/// border box, as `synthesized` says.
pub(crate) fn baseline_of_laid_out_child_for_purpose(
    pass: &LayoutPass<'_>,
    child: LaidOutChild<'_, impl BoxMetricCells>,
    baseline_set: BaselineSet,
    source: ChildBaselineSource,
    purpose: BaselinePurpose,
    synthesized: SynthesizedBaseline,
) -> Option<CssPixels> {
    let LaidOutChild {
        node,
        metrics: child_metrics,
        content_baselines,
        content_offset,
    } = child;
    let has_baseline = match baseline_set {
        BaselineSet::First => content_baselines.first.is_some(),
        BaselineSet::Last => content_baselines.last.is_some(),
    };
    let collapsed = child_metrics.uses_collapsing_borders_model();
    if !has_baseline || source == ChildBaselineSource::Synthesized {
        if source == ChildBaselineSource::Own {
            return None;
        }
        return Some(
            content_offset.y - child_metrics.margin_box_top(collapsed)
                + synthesized.distance_from_margin_box_start(child_metrics),
        );
    }
    let child_offset_from_margin_edge = content_offset.y - child_metrics.margin_box_top(collapsed);
    Some(
        child_offset_from_margin_edge
            + box_baseline_for_purpose(pass, node, child_metrics, baseline_set, content_baselines, purpose).0,
    )
}

/// The mirror shift of the baseline of `baseline_set` that a laid-out child gives its container for `purpose`, which may
/// take the child's baseline from another set.
pub(crate) fn mirror_shift_of_child_baseline_for_purpose(
    pass: &LayoutPass<'_>,
    child: Node,
    metrics: &impl BoxMetricCells,
    content_baselines: DerivedBaselines,
    baseline_set: BaselineSet,
    source: ChildBaselineSource,
    purpose: BaselinePurpose,
) -> CssPixels {
    let (baseline_set, content_baselines) =
        baseline_set_for_purpose(pass, child, baseline_set, content_baselines, purpose);
    mirror_shift_of_child_baseline(pass, child, metrics, content_baselines, baseline_set, source)
}

/// The mirror shift of the baseline that a laid-out child gives its container, as baseline_of_laid_out_child_for_purpose
/// takes it from `content_baselines`, where it is the child's own rather than synthesized.
pub(crate) fn mirror_shift_of_child_baseline(
    pass: &LayoutPass<'_>,
    child: Node,
    metrics: &impl BoxMetricCells,
    content_baselines: DerivedBaselines,
    baseline_set: BaselineSet,
    source: ChildBaselineSource,
) -> CssPixels {
    let shift = |content_baselines: DerivedBaselines| match baseline_set {
        BaselineSet::First if content_baselines.first.is_some() => content_baselines.first_mirror_shift,
        BaselineSet::Last if content_baselines.last.is_some() => content_baselines.last_mirror_shift,
        _ => CssPixels::default(),
    };
    // Equal positions stay equal when clamped to the border edge.
    let mirror_shift = shift(content_baselines);
    if mirror_shift == CssPixels::default() || source == ChildBaselineSource::Synthesized {
        return CssPixels::default();
    }
    let facts = NodeFacts::new(pass, child);
    // NB: A baseline taken from the block-end margin edge comes from no line.
    if !baseline_set_derives_from_content(&facts, facts.style(), baseline_set) {
        return CssPixels::default();
    }
    // NB: box_baseline_with_content_baselines clamps the baselines of a scroll container.
    if facts.is_scroll_container() {
        return shift(content_baselines.clamped_to_border_edge(metrics));
    }
    mirror_shift
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormattingContextType {
    Block,
    Flex,
    Grid,
    Table,
    Svg,
    Math,
    ReplacedWithChildren,
    InternalReplaced,
    FrameSet,
}

impl FormattingContextType {
    pub(crate) fn registers_abspos_children_against_its_final_block_size(self) -> bool {
        matches!(self, Self::Flex | Self::Grid)
    }

    fn lays_out_inside_its_root_as_definite_in_both_axes(self) -> bool {
        matches!(self, Self::Svg | Self::ReplacedWithChildren | Self::FrameSet)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BorderData {
    pub color: u32,
    pub line_style: u8,
    pub width: CssPixels,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChildLayoutResult {
    pub automatic_content_block_size: CssPixels,
    pub baselines: DerivedBaselines,
    pub depends_on_percentage_block_size: bool,
    /// Whether a descendant of the root resolves percentages against the block size of the root, or of a box that
    /// passes it through to its children.
    pub contents_depend_on_percentage_block_size: bool,
    /// Boxed, as few runs find out any of it: the run cache keeps a result for every box it stores a run of. Holds
    /// something only where it differs from ChildLayoutRareResult::NONE, so equal results compare equal: change it
    /// through update_rare(). Visible to the formatting contexts only so they can build results with a struct update.
    pub(super) rare: Option<Box<ChildLayoutRareResult>>,
}

const _: () = assert!(size_of::<ChildLayoutResult>() == 56);

/// What only some runs find out of their root: tables, line clamps, aspect ratios, absolutely positioned boxes and
/// orthogonal flows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChildLayoutRareResult {
    pub automatic_line_clamp_max_lines: Option<u32>,
    /// For a table wrapper, the inline size its table box gives it.
    pub table_wrapper_content_inline_size: Option<CssPixels>,
    pub table_box_in_wrapper_border_box_block_size: Option<CssPixels>,
    /// For the wrapper of a table that establishes an orthogonal flow, the extent of its table box along the inline
    /// axis of the parent, which is the table's own block axis.
    pub orthogonal_table_box_in_wrapper_border_box_inline_size: Option<CssPixels>,
    /// For a box with a preferred aspect ratio, the block size of its laid out content.
    pub content_block_size_for_aspect_ratio_minimum: Option<CssPixels>,
    /// For a flex or grid container with a preferred aspect ratio, the block size of the margin boxes of its in-flow
    /// children once they are placed, unless one of them is not an item.
    pub in_flow_children_margin_box_block_extent: Option<CssPixels>,
    /// For an absolutely positioned box, the used insets its run gave it.
    pub out_of_flow_root_used_insets: Option<run_state::UsedInsets>,
    /// For a box that establishes an orthogonal flow, its baselines along the horizontal axis of its parent's frame,
    /// from the left edge of its content box.
    pub orthogonal_flow_baselines: Option<DerivedBaselines>,
}

impl ChildLayoutRareResult {
    pub(crate) const NONE: Self = Self {
        automatic_line_clamp_max_lines: None,
        table_wrapper_content_inline_size: None,
        table_box_in_wrapper_border_box_block_size: None,
        orthogonal_table_box_in_wrapper_border_box_inline_size: None,
        content_block_size_for_aspect_ratio_minimum: None,
        in_flow_children_margin_box_block_extent: None,
        out_of_flow_root_used_insets: None,
        orthogonal_flow_baselines: None,
    };
}

impl ChildLayoutResult {
    /// What only some runs find out of their root.
    pub(crate) fn rare(&self) -> &ChildLayoutRareResult {
        self.rare.as_deref().unwrap_or(&ChildLayoutRareResult::NONE)
    }

    /// Changes what only some runs find out of their root, allocating only where `update` leaves something.
    pub(crate) fn update_rare(&mut self, update: impl FnOnce(&mut ChildLayoutRareResult)) {
        match &mut self.rare {
            Some(rare) => {
                update(rare);
                if **rare == ChildLayoutRareResult::NONE {
                    self.rare = None;
                }
            }
            None => {
                let mut rare = ChildLayoutRareResult::NONE;
                update(&mut rare);
                if rare != ChildLayoutRareResult::NONE {
                    self.rare = Some(Box::new(rare));
                }
            }
        }
    }

    /// The result with what only some runs find out of their root changed by `update`.
    pub(crate) fn with_rare(mut self, update: impl FnOnce(&mut ChildLayoutRareResult)) -> Self {
        self.update_rare(update);
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OwnBlockSizeObservation {
    #[default]
    Observed,
    Unobserved,
    /// The contents never observed the root's own block size, but the absolutely positioned boxes the root contains
    /// were laid out against the content block size the run left the root with.
    ObservedOnlyByAbsposContainedByRoot,
}

/// What a layout run hands back: what the root's parent takes in of the root, and which inputs the run observed.
pub(crate) struct LayoutResult {
    /// The root's cells as its parent keeps them once the run is done, in the parent's frame: where the parent owns
    /// them, those it handed the run with the content block size the root adopted, and else those the run left.
    pub(crate) cells: used_values::RootInputCells,
    pub(crate) outcome: ChildLayoutResult,
    /// The fragment of the root, which holds the lines the run laid out in it, where the run builds fragments and is
    /// not a fragmentainer's.
    pub(crate) fragment: Option<fragment_tree::RunRootFragment>,
    /// Boxed, as most runs find out nothing for the host.
    pub(crate) residue: Option<Box<run_state::RunResidue>>,
    /// Which of its inputs the run observed, which the run cache reuses its result by.
    pub(crate) observed: fc_run_cache::RunObservations,
}

const _: () = {
    const fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<LayoutResult>();
};

impl LayoutResult {
    /// The lines the run laid out in its root, which its fragment holds.
    pub(crate) fn line_data(&self) -> Option<&std::sync::Arc<inline_content::InlineContent>> {
        self.fragment.as_ref()?.fragment.line_data.as_ref()
    }
}

/// The result of a run its parent takes in: the run's own, which the run cache stored or not, or that of a stored run
/// the probe took in place of running.
pub(crate) enum LayoutResultHandle {
    Owned(LayoutResult),
    /// The run's own result, which the run cache stored.
    Stored(std::sync::Arc<fc_run_cache::FcRunCacheEntry>),
    /// The result of a stored run that the probe took in place of running, with the root's cells at the probe.
    Reused {
        entry: std::sync::Arc<fc_run_cache::FcRunCacheEntry>,
        cells: used_values::RootInputCells,
    },
}

impl LayoutResultHandle {
    /// The root's cells as its parent keeps them.
    pub(super) fn cells(&self) -> used_values::RootInputCells {
        match self {
            Self::Owned(result) => result.cells,
            Self::Stored(entry) => entry.result.cells,
            Self::Reused { cells, .. } => *cells,
        }
    }

    /// What the run found out besides its result, which the run that takes in its result receives.
    fn take_residue(&mut self) -> Option<Box<run_state::RunResidue>> {
        match self {
            Self::Owned(result) => result.residue.take(),
            Self::Stored(entry) | Self::Reused { entry, .. } => entry.result.residue.clone(),
        }
    }
}

impl std::ops::Deref for LayoutResultHandle {
    type Target = LayoutResult;

    fn deref(&self) -> &LayoutResult {
        match self {
            Self::Owned(result) => result,
            Self::Stored(entry) | Self::Reused { entry, .. } => &entry.result,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SizingAxis {
    Inline,
    Block,
}

impl SizingAxis {
    pub(crate) fn select<T>(self, inline_value: T, block_value: T) -> T {
        match self {
            Self::Inline => inline_value,
            Self::Block => block_value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SizingProperty {
    Width,
    Height,
    MinWidth,
    MinHeight,
    MaxWidth,
    MaxHeight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlexLayoutClampState {
    Unclamped,
    ClampedToMin,
    ClampedToMax,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlexLayoutGrowthState {
    Growing,
    Shrinking,
}

#[derive(Debug, PartialEq)]
pub(crate) struct FlexLayoutItem {
    /// The style node naming the item's DOM node; the devtools reader resolves it to a node id.
    pub(crate) style_node: Option<crate::css::style::tree::StyleNodeID>,
    pub(crate) rect: CssPixelRect,
    pub(crate) main_base_size: CssPixels,
    pub(crate) main_delta_size: CssPixels,
    pub(crate) main_min_size: CssPixels,
    pub(crate) main_max_size: CssPixels,
    pub(crate) cross_min_size: CssPixels,
    pub(crate) cross_max_size: CssPixels,
    pub(crate) clamp_state: FlexLayoutClampState,
    pub(crate) flex_basis: String,
    pub(crate) main_size_property: String,
    pub(crate) main_min_size_property: String,
    pub(crate) main_max_size_property: String,
    pub(crate) flex_grow: f64,
    pub(crate) flex_shrink: f64,
}

#[derive(PartialEq)]
pub(crate) struct FlexLayoutLine {
    pub(crate) growth_state: FlexLayoutGrowthState,
    pub(crate) cross_start: CssPixels,
    pub(crate) cross_size: CssPixels,
    pub(crate) items: Vec<FlexLayoutItem>,
}

#[derive(PartialEq)]
pub(crate) struct FlexLayoutData {
    pub(crate) align_content: u8,
    pub(crate) align_items: u8,
    pub(crate) flex_direction: u8,
    pub(crate) flex_wrap: u8,
    pub(crate) justify_content: u8,
    pub(crate) main_axis_direction: u8,
    pub(crate) cross_axis_direction: u8,
    pub(crate) lines: Vec<FlexLayoutLine>,
}

/// The calls the layout stage makes into the document, registered once per arena. Each callback
/// receives the registered `context`, the owning document, as its first argument. The fields are
/// private: the callbacks are reached only through the methods below, which take the main thread
/// token.
///
/// NB: The callbacks are typed as safe functions because the table only comes from the host through an export
///     whose safety contract keeps them callable, and the private fields let nothing else call them.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiLayoutHostCallbacks {
    context: *mut c_void,
    /// The commit messages a finished commit leaves for the document, in the order it produced
    /// them.
    deliver_commit_messages:
        extern "C" fn(*mut c_void, &crate::render_state::BegunRead, *const commit::FfiCommitMessage, usize),
    /// The scroll containers a finished layout tree build gave a style, each with whether it is a
    /// scroll snap container.
    take_built_scroll_containers:
        extern "C" fn(*mut c_void, &crate::render_state::BegunRead, *const FfiBuiltScrollContainer, usize),
}

/// A scroll container a layout tree build gave a style, with whether it was a scroll snap
/// container as the build finished.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiBuiltScrollContainer {
    pub slot: NodeSlotId,
    pub is_scroll_snap_container: bool,
}

impl FfiLayoutHostCallbacks {
    /// The layout host the document the entry was called for registered.
    pub(crate) fn of(main_thread: &crate::stage::MainThread) -> Self {
        main_thread
            .host_tables()
            .and_then(|host_tables| host_tables.layout_host.get())
            .expect("layout node arena has no layout host")
    }

    /// Delivers `messages` to the document, in `read`.
    pub(crate) fn deliver_commit_messages(
        &self,
        _: &crate::stage::MainThread,
        read: &crate::render_state::BegunRead,
        messages: &[commit::FfiCommitMessage],
    ) {
        if messages.is_empty() {
            return;
        }
        // The document registered the host with the arena and outlives this call.
        (self.deliver_commit_messages)(self.context, read, messages.as_ptr(), messages.len());
    }

    /// Hands the document the scroll containers a build gave a style, in `read`.
    pub(crate) fn take_built_scroll_containers(
        &self,
        main_thread: &crate::stage::MainThread,
        read: &crate::render_state::BegunRead,
        built: &[FfiBuiltScrollContainer],
    ) {
        if built.is_empty() {
            return;
        }
        if let Some(host_tables) = main_thread.host_tables() {
            for scroll_container in built.iter().filter(|built| built.is_scroll_snap_container) {
                host_tables.register_scroll_snap_container(scroll_container.slot);
            }
        }
        // The document registered the host with the arena and outlives this call.
        (self.take_built_scroll_containers)(self.context, read, built.as_ptr(), built.len());
    }
}

/// # Safety
///
/// `host` must be a live document host, on its document's thread. The callbacks must remain valid until they are
/// cleared or the host is destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn document_host_set_layout_host_callbacks(
    host: &crate::render_state::DocumentHost,
    callbacks: FfiLayoutHostCallbacks,
) {
    host.host_tables().layout_host.set(Some(callbacks));
}

#[derive(Clone)]
pub(crate) struct FormattingContextRun<'pass> {
    pub(super) last_in_flow_containing_block: std::cell::Cell<Option<(Node, Node)>>,
    pub(crate) state: &'pass RunState,
    pub(crate) box_: Node,
    pub(crate) pass: LayoutPass<'pass>,
    pub(crate) mode: RunMode,
    pub(crate) treat_block_axis_percentage_insets_as_auto_beyond_root: bool,
    /// The builder of the run's fragments, which `state` keeps exactly where `mode` builds them.
    pub(crate) fragments: Option<&'pass fragment_tree::RunFragmentBuilder>,
    pub(crate) fragmentainer: Option<fragmentation::Fragmentainer<'pass>>,
}

impl<'pass> FormattingContextRun<'pass> {
    /// The run rooted at `box_` that `state` keeps, which lays out for `mode` with the pass view `pass`.
    pub(crate) fn new(
        state: &'pass RunState,
        box_: Node,
        pass: LayoutPass<'pass>,
        mode: RunMode,
        treat_block_axis_percentage_insets_as_auto_beyond_root: bool,
        fragmentainer: Option<&'pass fragmentation::FragmentainerSpace>,
    ) -> Self {
        debug_assert_eq!(
            mode.builds_fragments(),
            state.fragments().is_some(),
            "the run of {box_:?} builds fragments where its mode does not, or the other way around"
        );
        Self {
            last_in_flow_containing_block: Default::default(),
            state,
            box_,
            pass,
            mode,
            treat_block_axis_percentage_insets_as_auto_beyond_root,
            fragments: state.fragments(),
            fragmentainer: fragmentainer
                .map(|space| fragmentation::Fragmentainer::new(space, state.fragmentainer_outcome())),
        }
    }

    /// Siblings share the ancestor walk. The tree and the styles that establish containing
    /// blocks stay fixed during a run. Its root alone gets its containing block from the caller.
    pub(crate) fn in_flow_containing_block(&self, node: Node) -> Node {
        if node == self.state.root() {
            return self.pass.in_flow_containing_block(node);
        }
        let parent = self.pass.parent(node);
        if let Some((previous_parent, containing_block)) = self.last_in_flow_containing_block.get()
            && previous_parent == parent
        {
            return containing_block;
        }
        let containing_block = self.pass.in_flow_containing_block(node);
        self.last_in_flow_containing_block.set(Some((parent, containing_block)));
        containing_block
    }

    pub(crate) fn collects_devtools_layout_data(&self) -> bool {
        self.mode.collects_devtools_layout_data()
    }

    /// This run, laying out in `frame`.
    pub(crate) fn in_frame_of(&self, frame: geometry::Frame) -> Self {
        self.with_pass(self.pass.in_frame_of(frame.writing_mode()))
    }

    /// This run, laying out with the pass view `pass`.
    pub(crate) fn with_pass<'view>(&self, pass: LayoutPass<'view>) -> FormattingContextRun<'view>
    where
        'pass: 'view,
    {
        FormattingContextRun {
            last_in_flow_containing_block: Default::default(),
            state: self.state,
            box_: self.box_,
            pass,
            mode: self.mode,
            treat_block_axis_percentage_insets_as_auto_beyond_root: self
                .treat_block_axis_percentage_insets_as_auto_beyond_root,
            fragments: self.fragments,
            fragmentainer: self.fragmentainer,
        }
    }

    #[inline]
    pub(crate) fn sizing(&self) -> sizing_context::SizingContext<'pass, 'static> {
        sizing_context::SizingContext::new(self.state, self.pass)
    }

    /// Whether the block-axis percentage insets of the boxes whose containing block is the run's root, laid out in
    /// `root`, resolve against a definite block size.
    pub(crate) fn percentage_block_insets_of_root_children_have_definite_basis(
        &self,
        root: &impl BoxMetricCells,
    ) -> bool {
        percentage_block_insets_have_definite_basis_in(
            &self.pass,
            self.box_,
            || root.has_definite_block_size(),
            !self.treat_block_axis_percentage_insets_as_auto_beyond_root,
        )
    }

    /// Hands what the layout of `node`, a box inside the run's root, produced besides its geometry to the box's
    /// fragment, where this run builds fragments.
    pub(crate) fn update_svg_payload_of(&self, node: Node, update: impl FnOnce(&mut fragment_tree::SvgPayload)) {
        if let Some(fragments) = self.fragments {
            fragments.update_fragment_payload_of(node, |pending| update(pending.svg_mut()));
        }
    }
}

pub(crate) fn formatting_context_type_created_by_node_data(
    data: &NodeData,
    style: Option<ComputedValuesView<'_>>,
    parent_is_flex_or_grid_container: bool,
    parent_writing_mode: impl FnOnce() -> Option<u8>,
    uses_math_layout: impl FnOnce() -> bool,
) -> Option<FormattingContextType> {
    if data.kind.get() == crate::layout::node_data::NodeKind::SVGSVGBox {
        return Some(FormattingContextType::Svg);
    }
    if data.kind.get() == crate::layout::node_data::NodeKind::FrameSetBox {
        return Some(FormattingContextType::FrameSet);
    }
    let is_replaced_box = node_facts::kind_is_replaced_box(data.kind.get());
    let can_have_children = node_facts::node_can_have_children(data);
    if is_replaced_box && can_have_children {
        return Some(FormattingContextType::ReplacedWithChildren);
    }
    if is_replaced_box {
        return Some(FormattingContextType::InternalReplaced);
    }
    if !can_have_children {
        return None;
    }
    if node_facts::has_flag(data, NodeFlag::IsReplacedElement)
        && style.is_some_and(|style| {
            let display = style.display_before_box_type_transformation();
            display.is_table_inside() || display.is_internal_table() || display.is_table_caption()
        })
    {
        return Some(if node_facts::kind_is_block_container(data.kind.get()) {
            FormattingContextType::Block
        } else {
            FormattingContextType::InternalReplaced
        });
    }
    let display = style.map(|style| style.display());
    // NB: A flex or grid fieldset lays out its legend and anonymous content box in a block formatting context.
    //     Flex or grid layout applies only to the anonymous content box.
    if data.kind.get() == crate::layout::node_data::NodeKind::FieldSetBox
        && display.is_some_and(|display| display.is_flex_inside() || display.is_grid_inside())
    {
        return Some(FormattingContextType::Block);
    }
    if display.is_some_and(|display| display.is_flex_inside()) {
        return Some(FormattingContextType::Flex);
    }
    if display.is_some_and(|display| display.is_table_inside()) {
        return Some(FormattingContextType::Table);
    }
    if display.is_some_and(|display| display.is_grid_inside()) {
        return Some(FormattingContextType::Grid);
    }
    // https://w3c.github.io/mathml-core/#new-display-math-value
    // MathML elements with a computed display value equal to block math or inline math control box generation and
    // layout according to their tag name.
    // https://w3c.github.io/mathml-core/#entry-in-table-or-matrix-mtd
    // The <mtd> element generates an anonymous <mrow> box.
    if display.is_some_and(|display| display.is_math_inside() || display.is_table_cell()) {
        return Some(if uses_math_layout() {
            FormattingContextType::Math
        } else {
            FormattingContextType::Block
        });
    }
    node_facts::node_creates_block_formatting_context(
        data,
        style,
        parent_is_flex_or_grid_container,
        parent_writing_mode,
    )
    .then_some(FormattingContextType::Block)
}

pub(crate) fn formatting_context_type_created_by_box(facts: NodeFacts<'_>) -> Option<FormattingContextType> {
    formatting_context_type_created_by_node_data(
        facts.data(),
        facts.computed_values_view_if_styled(),
        facts.parent_is_flex_or_grid_container(),
        || facts.parent_writing_mode(),
        || facts.uses_math_layout(),
    )
}

/// What a formatting context algorithm lays out the contents of its root from.
pub(crate) struct AlgorithmInput<'input> {
    /// The input of the root's contents, in the frame the root establishes.
    pub(crate) body_input: LayoutInput,
    /// The input of the run, in the frame of the root's parent.
    pub(crate) root_input: &'input LayoutInput,
    /// The root's cells as the run sized them before its contents, in the frame the root establishes.
    pub(crate) root_cells: used_values::RootInputCells,
    /// For a flex root that resolves its own automatic block size, the space it resolves it in.
    pub(crate) flex_self_block_size_resolution_space: Option<AvailableSpace>,
    /// For a table box, the inline layout the run of its wrapper found for it.
    pub(crate) table_inline_layout: Option<table_formatting_context::TableInlineLayout>,
}

/// What a formatting context algorithm hands the run of its root once it laid out the root's contents.
pub(crate) struct AlgorithmOutput {
    pub(crate) result: ChildLayoutResult,
    /// The root's cells as the algorithm left them, in the frame the root establishes.
    pub(crate) root_cells: used_values::RootInputCells,
    pub(crate) root_lines: used_values::LineDataState,
    /// For a block container, the block size of the contents it laid out, which it aligns in its content box.
    pub(crate) laid_out_content_block_size: Option<CssPixels>,
    /// What the layout of the root hands the root's fragment besides its geometry, where the run builds fragments.
    pub(crate) root_payload: fragment_tree::PendingPayload,
}

impl AlgorithmOutput {
    /// What an algorithm that laid out no lines hands back of a root it left in `root_cells` with `result`.
    pub(crate) fn of_root(result: ChildLayoutResult, root_cells: used_values::RootInputCells) -> Self {
        Self {
            result,
            root_cells,
            root_lines: used_values::LineDataState::Empty,
            laid_out_content_block_size: None,
            root_payload: fragment_tree::PendingPayload::default(),
        }
    }

    /// The output with `root_payload` handed to the root's fragment.
    pub(crate) fn with_root_payload(self, root_payload: fragment_tree::PendingPayload) -> Self {
        Self { root_payload, ..self }
    }
}

/// Whether the run of a root goes on to lay out the absolutely positioned boxes the root contains once the root is
/// dimensioned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterDimensioning {
    LaysOutAbsposContainedByRoot,
    LaysOutNothingMore,
}

/// The layout a formatting context gives the contents of the root of its run.
pub(crate) trait FormattingContextAlgorithm<'pass> {
    /// Lays out the contents of the root of `run`, which lays them out in the frame the root establishes.
    fn lay_out(&mut self, run: &FormattingContextRun<'pass>, input: AlgorithmInput<'_>) -> AlgorithmOutput;

    /// Takes in the root's final cells `root_cells_in_own_frame`, once the run dimensioned the root.
    fn after_root_is_dimensioned(
        &self,
        _run: &FormattingContextRun<'pass>,
        _root_cells_in_own_frame: used_values::RootInputCells,
    ) -> AfterDimensioning {
        AfterDimensioning::LaysOutAbsposContainedByRoot
    }
}

/// A replaced box's internal formatting context, which lays out nothing inside its root.
#[derive(Default)]
pub(crate) struct InternalReplacedFormattingContext;

impl<'pass> FormattingContextAlgorithm<'pass> for InternalReplacedFormattingContext {
    fn lay_out(&mut self, _run: &FormattingContextRun<'pass>, input: AlgorithmInput<'_>) -> AlgorithmOutput {
        AlgorithmOutput::of_root(ChildLayoutResult::default(), input.root_cells)
    }

    fn after_root_is_dimensioned(
        &self,
        _run: &FormattingContextRun<'pass>,
        _root_cells_in_own_frame: used_values::RootInputCells,
    ) -> AfterDimensioning {
        AfterDimensioning::LaysOutNothingMore
    }
}

/// Where the run of a root keeps the formatting context it creates for the root, one of these.
#[derive(Default)]
struct FormattingContextAlgorithms<'pass> {
    block: Option<block_formatting_context::BlockFormattingContext<'pass>>,
    flex: Option<flex_formatting_context::FlexFormattingContext<'pass>>,
    grid: Option<grid_formatting_context::GridFormattingContext<'pass>>,
    table: Option<table_formatting_context::TableFormattingContext<'pass>>,
    svg: Option<svg_formatting_context::SvgFormattingContext<'pass>>,
    math: Option<math_formatting_context::MathFormattingContext<'pass>>,
    replaced_with_children: replaced_with_children_formatting_context::ReplacedWithChildrenFormattingContext,
    internal_replaced: InternalReplacedFormattingContext,
    frameset: frameset_formatting_context::FrameSetFormattingContext,
}

impl<'pass> FormattingContextAlgorithms<'pass> {
    fn create(
        &mut self,
        run: &FormattingContextRun<'pass>,
        root_cells_in_own_frame: used_values::RootInputCells,
        subgrid_parent: Option<&'pass grid_formatting_context::SubgridParent<'pass>>,
        fc_type: FormattingContextType,
        previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
        inline_layout_of_child_table_box: Option<std::sync::Arc<table_formatting_context::TableInlineLayout>>,
    ) -> &mut dyn FormattingContextAlgorithm<'pass> {
        match fc_type {
            FormattingContextType::Block => {
                let block = self.block.insert(block_formatting_context::BlockFormattingContext::new(
                    run,
                    root_cells_in_own_frame,
                    previous_line_data,
                    inline_layout_of_child_table_box,
                ));
                block.fieldset_subgrid_parent = subgrid_parent;
                block
            }
            FormattingContextType::Flex => self.flex.insert(flex_formatting_context::FlexFormattingContext::new(
                run,
                root_cells_in_own_frame,
            )),
            FormattingContextType::Grid => self.grid.insert(grid_formatting_context::GridFormattingContext::new(
                run,
                root_cells_in_own_frame,
                subgrid_parent,
            )),
            FormattingContextType::Table => self.table.insert(table_formatting_context::TableFormattingContext::new(
                run,
                root_cells_in_own_frame,
                table_formatting_context::AutoTableInlineSize::FillsAvailableInlineSize,
            )),
            FormattingContextType::Svg => self.svg.insert(svg_formatting_context::SvgFormattingContext::new(run)),
            FormattingContextType::Math => self.math.insert(math_formatting_context::MathFormattingContext::new(
                run,
                root_cells_in_own_frame,
            )),
            FormattingContextType::ReplacedWithChildren => &mut self.replaced_with_children,
            FormattingContextType::InternalReplaced => &mut self.internal_replaced,
            FormattingContextType::FrameSet => &mut self.frameset,
        }
    }
}

pub(crate) fn register_table_abspos_descendants(run: &FormattingContextRun, parent: Node) {
    for child in run.pass.children(parent) {
        let facts = NodeFacts::new(&run.pass, child);
        if facts.is_box() {
            if facts.is_absolutely_positioned() {
                register_contained_abspos_child(
                    &run.pass,
                    run.fragments,
                    run.box_,
                    child,
                    abspos_inputs::StaticPositionRect {
                        rect: Default::default(),
                        inline_alignment: AxisEdge::Start,
                        block_alignment: AxisEdge::Start,
                        alignment_derives_from_own_computed_values: false,
                        inline_safe_fallback: None,
                        block_safe_fallback: None,
                    },
                    None,
                );
            }
            if formatting_context_type_created_by_box(facts).is_none() {
                register_table_abspos_descendants(run, child);
            }
        } else {
            register_table_abspos_descendants(run, child);
        }
    }
}

pub(crate) fn independent_root_automatic_block_size(
    sizing: &sizing_context::SizingContext<'_, '_>,
    sized: sizing_context::SizedBox<'_>,
    available_inner_space: AvailableSpace,
    constraints: ContainingBlockConstraints,
) -> CssPixels {
    let node = sized.node;
    let pass = sizing.pass();
    if NodeFacts::new(pass, node).creates_block_formatting_context() {
        return CssPixels::default();
    }
    let style = StyleValues::for_node(pass, node);
    // https://w3c.github.io/mathml-core/#layout-algorithms
    // After calculating the line-ascent and line-descent of a math content box, its block size is set to their sum.
    if style.display().is_math_inside() {
        return CssPixels::default();
    }
    if style.display().is_flex_inside() || style.display().is_grid_inside() || style.display().is_table_inside() {
        // The automatic block size of a flex, grid, or table container is its
        // max-content size.
        // https://drafts.csswg.org/css-flexbox-1/#algo-main-container
        // https://www.w3.org/TR/css-grid-2/#intrinsic-sizes
        return sizing.calculate_max_content_block_size(
            sized,
            available_inner_space.inline_size.to_px_or_zero(),
            constraints,
        );
    }
    debug_assert!(false, "independent formatting context root of unexpected kind");
    CssPixels::default()
}

pub(crate) fn flex_self_block_size_resolution_space(
    sizing: &sizing_context::SizingContext,
    sized: sizing_context::SizedBox<'_>,
    resolution_space: AvailableSpace,
    constraints: ContainingBlockConstraints,
) -> Option<AvailableSpace> {
    let node = sized.node;
    let style = sizing.style(node);
    if !style.display().is_flex_inside() {
        return None;
    }
    // NB: A multi-line column container resolves its block size, floored by its min-height, before it collects its
    //     items into lines, so they wrap at that size. Other containers with a min-height keep the eager resolution,
    //     whose block size their lines stretch into.
    let is_multi_line_column = matches!(
        style.effective_flex_direction(),
        flex_direction::COLUMN | flex_direction::COLUMN_REVERSE
    ) && style.flex_wrap() != flex_wrap::NOWRAP
        && style.display().inside != display_inside::_WEBKIT_BOX;
    if !is_multi_line_column && !crate::layout::sizing_context::is_plain_auto(style.min_height()) {
        return None;
    }
    if sizing.facts(node).document_in_quirks_mode() {
        return None;
    }
    if !sizing.should_treat_block_size_as_auto(sized, resolution_space, constraints)
        || sizing.box_is_sized_as_replaced_element(sized, resolution_space, constraints)
    {
        return None;
    }
    Some(resolution_space)
}

// Flex containers with an automatic block size are treated as max-content, so resolve it early.
fn eagerly_resolve_atomic_flex_root_auto_block_size(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    inline_definite_space: AvailableSpace,
) {
    let node = run.box_;
    let sizing = run.sizing();
    if !StyleValues::for_node(&run.pass, node).display().is_flex_inside()
        || sizing.box_is_sized_as_replaced_element(
            sized_root.sized_box(),
            input.available_space,
            input.containing_block_constraints,
        )
    {
        return;
    }
    sizing.resolve_used_block_size_if_treated_as_auto(
        sized_root,
        inline_definite_space,
        input.containing_block_constraints,
        None,
        || {
            independent_root_automatic_block_size(
                &sizing,
                sized_root.sized_box(),
                sized_root
                    .cells
                    .available_inner_space_or_constraints_from(inline_definite_space),
                input.containing_block_constraints,
            )
        },
    );
}

struct RootSizingOutcome {
    body_input: LayoutInput,
    flex_self_block_size_resolution_space: Option<AvailableSpace>,
    atomic_root_sizing_repeats_for_available_inline_sizes_at_or_above: Option<CssPixels>,
}

fn apply_root_sizing_directives(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    fc_type: FormattingContextType,
    out_of_flow_sizing: &abspos_engine::OutOfFlowSizing,
) -> RootSizingOutcome {
    let mut atomic_root_sizing_repeats_for_available_inline_sizes_at_or_above = None;
    let mut flex_self_resolution_space = None;
    let body_input = match &input.participation {
        ParticipationInParentFormattingContext::BlockLevel => {
            flex_self_resolution_space = size_block_level_root_ahead_of_its_contents(run, sized_root, input);
            dimension_block_level_root(run, sized_root, input, fc_type)
        }
        ParticipationInParentFormattingContext::Float {
            flex_container_resolves_its_own_automatic_block_size,
        } => {
            flex_self_resolution_space =
                (*flex_container_resolves_its_own_automatic_block_size).then_some(input.available_space);
            resolve_float_root_block_size_ahead_of_its_contents(run, sized_root, input);
            body_input_with_inner_available_space(sized_root.cells, input)
        }
        ParticipationInParentFormattingContext::AtomicInline => {
            let run_cache_may_reuse_this_run_at_other_available_inline_sizes =
                fc_type == FormattingContextType::Block && run.fragments.is_some();
            atomic_root_sizing_repeats_for_available_inline_sizes_at_or_above = run.sizing().dimension_atomic_root(
                sized_root,
                input.available_space,
                input.containing_block_constraints,
                run_cache_may_reuse_this_run_at_other_available_inline_sizes,
            );
            let body_input = body_input_with_inner_available_space(sized_root.cells, input);
            let inline_definite_space = AvailableSpace {
                inline_size: AvailableSize::definite(sized_root.cells.content_inline_size()),
                block_size: AvailableSize::Indefinite,
            };
            flex_self_resolution_space = flex_self_block_size_resolution_space(
                &run.sizing(),
                sized_root.sized_box(),
                inline_definite_space,
                input.containing_block_constraints,
            );
            if flex_self_resolution_space.is_none() {
                eagerly_resolve_atomic_flex_root_auto_block_size(run, sized_root, input, inline_definite_space);
            }
            body_input
        }
        ParticipationInParentFormattingContext::AbsolutelyPositioned(abspos_inputs) => {
            flex_self_resolution_space = abspos_engine::AbsposEngine::for_run(run).dimension_out_of_flow_root(
                abspos_engine::OutOfFlowBox::new(
                    sized_root,
                    out_of_flow_sizing,
                    run.state.anchor_resolved_values_of(run.box_),
                ),
                abspos_inputs,
                true,
            );
            body_input_with_inner_available_space(sized_root.cells, input)
        }
        ParticipationInParentFormattingContext::Item => {
            if cfg!(debug_assertions) && run.fragments.is_some() {
                debug_assert!(
                    sized_root.cells.has_definite_inline_size(),
                    "container-internal run root must arrive with a container-assigned inline size"
                );
            }
            input.clone()
        }
        ParticipationInParentFormattingContext::Root => input.clone(),
    };
    RootSizingOutcome {
        body_input,
        flex_self_block_size_resolution_space: flex_self_resolution_space,
        atomic_root_sizing_repeats_for_available_inline_sizes_at_or_above,
    }
}

fn dimension_block_level_root(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    fc_type: FormattingContextType,
) -> LayoutInput {
    let node = run.box_;
    let available_space = input.available_space;
    let constraints = input.containing_block_constraints;
    let sizing = run.sizing();
    let style = StyleValues::for_node(&run.pass, node);
    let mut body_input = body_input_with_inner_available_space(sized_root.cells, input);
    if let Some(block_size) = input.sizing.forced_content_block_size.get() {
        let used = sized_root.cells;
        used.set_content_block_size(block_size);
        used.update_cells(|cells| cells.has_definite_block_size = true);
        body_input.available_space.block_size = AvailableSize::definite(block_size);
        return body_input;
    }
    let mut measured_content_block_size = None;
    if sizing.should_treat_block_size_as_auto(sized_root.sized_box(), available_space, constraints)
        && !crate::layout::sizing_context::is_plain_auto(style.min_height())
        && lays_out_content_against_min_block_size(NodeFacts::new(&run.pass, node), fc_type)
    {
        let content_block_size = sizing.measure_automatic_content_block_size(
            sized_root.sized_box(),
            body_input.available_space,
            constraints,
        );
        measured_content_block_size = Some(content_block_size);
        let min_block_size =
            sizing.calculate_inner_block_size(sized_root.sized_box(), available_space, style.min_height(), constraints);
        if content_block_size < min_block_size {
            body_input.available_space.block_size = AvailableSize::definite(min_block_size);
        }
    }
    sizing.make_form_control_content_box_definite(
        sized_root,
        available_space,
        constraints,
        measured_content_block_size,
    );
    body_input
}

/// Resolves the block size of the root of a block-level run, which arrives with the inline size its block formatting
/// context resolved for it, where that follows without laying out its contents. Answers the space a flex root resolves
/// its own automatic block size in, if it does.
fn size_block_level_root_ahead_of_its_contents(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
) -> Option<AvailableSpace> {
    // A root whose block size its parent forces (the anonymous content box of a fieldset, e.g.) takes that size, which
    // dimension_block_level_root() installs, rather than one resolved from its own auto block size.
    if input.sizing.forced_content_block_size.get().is_some() {
        return None;
    }
    let node = run.box_;
    let root = sized_root.cells;
    let constraints = input.containing_block_constraints;
    let sizing = run.sizing();
    let facts = NodeFacts::new(&run.pass, node);
    let flex_self_resolution_space =
        flex_self_block_size_resolution_space(&sizing, sized_root.sized_box(), input.available_space, constraints);
    let resolution_space = sizing.available_space_for_block_size_resolution(node, input.available_space, constraints);
    sizing.resolve_used_block_size_if_not_treated_as_auto(sized_root, resolution_space, constraints);
    let block_size_is_definite_from_aspect_ratio = root.has_definite_inline_size()
        && facts.has_preferred_aspect_ratio()
        && sizing.box_is_sized_as_replaced_element(sized_root.sized_box(), resolution_space, constraints);
    let style = StyleValues::for_node(&run.pass, node);
    if facts.has_auto_content_box_size()
        || block_size_is_definite_from_aspect_ratio
        || (style.display().is_flex_inside() && flex_self_resolution_space.is_none())
    {
        // INTEROP: Like Chrome and Firefox, a column flex container lays its items out in the block size its content
        //          gives it, and only grows to fill the html element as a quirks-mode body once they are laid out. So,
        //          its items don't flex, justify or take auto margins against the grown size.
        let body_quirk = if style.display().is_flex_inside()
            && matches!(
                style.effective_flex_direction(),
                flex_direction::COLUMN | flex_direction::COLUMN_REVERSE
            ) {
            sizing_context::BodyFillsHtmlElementQuirk::Defer
        } else {
            sizing_context::BodyFillsHtmlElementQuirk::Apply
        };
        sizing.resolve_used_block_size_if_treated_as_auto_with_body_quirk(
            sized_root,
            resolution_space,
            constraints,
            None,
            || {
                block_formatting_context::automatic_block_size_of_independent_root_ahead_of_its_contents(
                    &sizing,
                    sized_root.sized_box(),
                    root.available_inner_space_or_constraints_from(resolution_space),
                    constraints,
                )
            },
            body_quirk,
        );
    }
    flex_self_resolution_space
}

fn float_flex_container_resolves_its_own_automatic_block_size(input: &LayoutInput) -> bool {
    matches!(
        input.participation,
        ParticipationInParentFormattingContext::Float {
            flex_container_resolves_its_own_automatic_block_size: true,
        }
    )
}

/// Resolves the block size of the root of a float's run where that follows without laying out its contents, in the
/// inline size its block formatting context gave it.
fn resolve_float_root_block_size_ahead_of_its_contents(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
) {
    let node = run.box_;
    let root = sized_root.cells;
    let available_space = input.available_space;
    let constraints = input.containing_block_constraints;
    let sizing = run.sizing();
    let facts = NodeFacts::new(&run.pass, node);
    sizing.resolve_used_block_size_if_not_treated_as_auto(sized_root, available_space, constraints);
    let block_size_is_definite_from_aspect_ratio = root.has_definite_inline_size()
        && facts.has_preferred_aspect_ratio()
        && sizing.box_is_sized_as_replaced_element(sized_root.sized_box(), available_space, constraints);
    if facts.has_auto_content_box_size()
        || block_size_is_definite_from_aspect_ratio
        || (facts.style().display().is_flex_inside()
            && !float_flex_container_resolves_its_own_automatic_block_size(input))
    {
        sizing.resolve_used_block_size_if_treated_as_auto(sized_root, available_space, constraints, None, || {
            block_formatting_context::automatic_block_size_of_independent_root_ahead_of_its_contents(
                &sizing,
                sized_root.sized_box(),
                root.available_inner_space_or_constraints_from(available_space),
                constraints,
            )
        });
    }
}

/// Whether a block-level root with an automatic block size lays out its content against its min-height where its
/// content is shorter, which then has to be measured first. A block container's content never reads that size: Its
/// min-height only clamps its block size once its content is laid out, so measuring first would just lay out the
/// whole subtree an extra time — on every layout. Form controls center their content within the clamped size, though.
fn lays_out_content_against_min_block_size(facts: NodeFacts<'_>, fc_type: FormattingContextType) -> bool {
    fc_type != FormattingContextType::Block
        || facts.uses_button_layout()
        || facts.lays_out_text_input_content_as_ordinary_box()
        || facts.is_select_box()
}

/// The content block size of a laid out box, for growing a block size transferred through its aspect ratio. Chrome
/// derives it from the layout at the transferred size, so percentages inside resolve against that size.
pub(crate) fn content_block_size_for_aspect_ratio_minimum(
    pass: &LayoutPass<'_>,
    node: Node,
    result: &ChildLayoutResult,
) -> Option<CssPixels> {
    let automatic_content_block_size = result.automatic_content_block_size;
    let facts = NodeFacts::new(pass, node);
    if facts.node_has_size_containment() {
        // NB: The automatic content block size of a size containment box already ignores its content.
        return Some(automatic_content_block_size);
    }
    if facts.uses_button_layout() {
        // NB: The anonymous wrapper fills the button, so its content box has to be measured.
        return None;
    }
    match formatting_context_type_created_by_box(facts) {
        Some(FormattingContextType::Block) => Some(automatic_content_block_size),
        // NB: These report their own block size, so take the extent of their laid out children instead.
        Some(FormattingContextType::Flex | FormattingContextType::Grid) => {
            result.rare().in_flow_children_margin_box_block_extent
        }
        _ => None,
    }
}

fn finalize_block_level_root(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    body_result: &ChildLayoutResult,
) {
    let node = run.box_;
    if let Some(inline_size) = body_result.rare().table_wrapper_content_inline_size {
        sized_root.cells.set_content_inline_size(inline_size);
    }
    let style = StyleValues::for_node(&run.pass, node);
    if !style.display().is_table_inside() && input.sizing.forced_content_block_size.is_none() {
        let sizing = run.sizing();
        let resolution_space = sizing.available_space_for_block_size_resolution(
            node,
            input.available_space,
            input.containing_block_constraints,
        );
        sizing.resolve_used_block_size_if_treated_as_auto(
            sized_root,
            resolution_space,
            input.containing_block_constraints,
            Some(body_result.automatic_content_block_size),
            || unreachable!("a completed block-level run always supplies its automatic content block size"),
        );
    }
}

fn finalize_float_root(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    body_result: &ChildLayoutResult,
) {
    if let Some(inline_size) = body_result.rare().table_wrapper_content_inline_size {
        sized_root.cells.set_content_inline_size(inline_size);
    }
    run.sizing().resolve_used_block_size_if_treated_as_auto(
        sized_root,
        input.available_space,
        input.containing_block_constraints,
        Some(body_result.automatic_content_block_size),
        || unreachable!("a completed float run always supplies its automatic content block size"),
    );
}

/// Sizes `child` in `cells` without a run of its own. Returns the used insets of an absolutely positioned child.
fn size_skipped_independent_root(
    run: &FormattingContextRun,
    parent_block: Option<&block_formatting_context::BlockFormattingContext>,
    child: Node,
    cells: &Cell<used_values::RootInputCells>,
    input: &LayoutInput,
    empty_block: Option<abspos_engine::InsideLayoutBlockSizes>,
) -> Option<run_state::UsedInsets> {
    match &input.participation {
        ParticipationInParentFormattingContext::Float { .. } => {
            let parent = parent_block.expect("a float requires an enclosing block formatting context");
            let facts = parent.facts(child);
            let sized_float = block_formatting_context::ChildSizedHere::laid_out_in(&facts, cells);
            parent.resolve_float_root_block_size_in_parent(sized_float, input);
            parent.resolve_used_block_size_if_treated_as_auto(
                sized_float,
                input.available_space,
                input.containing_block_constraints,
                None,
                None,
            );
            None
        }
        ParticipationInParentFormattingContext::AbsolutelyPositioned(abspos_inputs) => {
            let engine = abspos_engine::AbsposEngine::for_run(run);
            let anchor_resolved_values = (!abspos_inputs.resolved_anchor_sizes.is_empty())
                .then(|| style_values::AnchorResolvedValues::new(&abspos_inputs.resolved_anchor_sizes, run.pass.frame));
            let sizing = abspos_engine::OutOfFlowSizing::default();
            let sized_child = abspos_engine::OutOfFlowBox::new(
                sizing_context::SizedCells::new(child, cells, run.pass.frame),
                &sizing,
                anchor_resolved_values.as_ref(),
            );
            engine.dimension_out_of_flow_root(sized_child, abspos_inputs, empty_block.is_some());
            engine.finalize_out_of_flow_root_after_inside_layout(sized_child, abspos_inputs, empty_block);
            Some(sizing.used_insets.get())
        }
        ParticipationInParentFormattingContext::BlockLevel => {
            unreachable!("a block formatting context lays out only boxes, and every block-level box can have children")
        }
        ParticipationInParentFormattingContext::AtomicInline
        | ParticipationInParentFormattingContext::Item
        | ParticipationInParentFormattingContext::Root => None,
    }
}

fn body_input_with_inner_available_space(root: &impl BoxMetricCells, input: &LayoutInput) -> LayoutInput {
    let inner_available_space = root.available_inner_space_or_constraints_from(input.available_space);
    let mut body_input = input.clone();
    body_input.available_space = inner_available_space;
    body_input
}

/// The root and cache key of a layout run, who requested it and which outputs to collect.
#[derive(Clone, Debug)]
pub(crate) struct RunRequest {
    pub(crate) node: Node,
    pub(crate) key: fc_run_cache::LayoutRequest,
    pub(crate) caller: RunCaller,
    pub(crate) mode: RunMode,
}

/// Who takes in the outputs of a run.
#[derive(Clone, Copy, Debug)]
pub(crate) enum RunCaller {
    /// The parent of the root, which places the root, and takes in its fragments where it collects fragments itself.
    Parent { collects_fragments: bool },
    /// A result query can run outside the pass that described the child, so it carries the
    /// containing block found in that pass.
    ResultQuery { root_containing_block: Node },
}

impl RunCaller {
    pub(crate) fn collects_fragments(self) -> bool {
        matches!(
            self,
            Self::Parent {
                collects_fragments: true
            }
        )
    }
}

/// What a run is handed beside its request, which the run cache cannot describe.
#[derive(Clone, Default)]
pub(crate) struct RunSideInputs<'a> {
    pub(crate) subgrid_parent: Option<&'a grid_formatting_context::SubgridParent<'a>>,
    /// For a table wrapper or its table box, the inline layout of the table box its parent found while sizing it.
    pub(crate) table_inline_layout: Option<std::sync::Arc<table_formatting_context::TableInlineLayout>>,
    pub(crate) fragmentainer: Option<&'a fragmentation::FragmentainerSpace>,
}

impl RunRequest {
    /// The request of a run of `node`, which `pass` lays out in the frame of the root's parent.
    pub(crate) fn new(
        pass: &LayoutPass<'_>,
        node: Node,
        fc_type: FormattingContextType,
        input: LayoutInput,
        root_cells: used_values::RootInputCells,
        caller: RunCaller,
        devtools: bool,
    ) -> Self {
        Self {
            node,
            mode: RunMode::of(&input, caller.collects_fragments(), devtools),
            key: fc_run_cache::LayoutRequest::new(pass, fc_type, input, root_cells),
            caller,
        }
    }

    /// The request of the run `run` hands `child` as `plan` lays it out, in the input cells `root_cells`.
    pub(crate) fn of_child(
        run: &FormattingContextRun,
        child: Node,
        plan: ChildRunPlan,
        root_cells: used_values::RootInputCells,
    ) -> Self {
        Self::new(
            &run.pass,
            child,
            plan.fc_type,
            plan.input,
            root_cells,
            RunCaller::Parent {
                collects_fragments: run.mode.builds_fragments(),
            },
            run.collects_devtools_layout_data(),
        )
    }

    /// The request of a query for the result of the run `shape` describes.
    pub(crate) fn of_shape(shape: ChildRunShape) -> Self {
        let ChildRunShape {
            node,
            key,
            root_containing_block,
        } = shape;
        Self {
            node,
            mode: RunMode::of(&key.input, false, false),
            key,
            caller: RunCaller::ResultQuery { root_containing_block },
        }
    }

    /// The request with the root's input cells `root_cells` and the input `input` in place of its own.
    fn at_root_inputs(&self, root_cells: used_values::RootInputCells, input: LayoutInput) -> Self {
        Self {
            key: fc_run_cache::LayoutRequest {
                root_cells,
                input,
                ..self.key.clone()
            },
            ..self.clone()
        }
    }

    fn probe(
        &self,
        pass: &LayoutPass<'_>,
        side: &RunSideInputs<'_>,
    ) -> Result<fc_run_cache::FcRunCacheAttempt, fc_run_cache::FcRunCacheHit> {
        fc_run_cache::FcRunCacheAttempt::probe(
            self.node,
            side.subgrid_parent.is_some(),
            self.mode,
            matches!(self.caller, RunCaller::ResultQuery { .. }),
            pass,
            &self.key,
        )
    }

    fn trace_action_of_reuse(&self, pass: &LayoutPass<'_>, entry: &fc_run_cache::FcRunCacheEntry) -> &'static str {
        if matches!(self.caller, RunCaller::ResultQuery { .. }) || !self.mode.builds_fragments() {
            "READ RESULT"
        } else if entry.holds_committed_fragments(pass.arena(), self.node) {
            "REUSE SUBTREE"
        } else {
            "REPLAY FRAGMENTS"
        }
    }
}

/// Runs the formatting context of the root of `request` for the root's parent.
pub(super) fn run_formatting_context(
    pass: LayoutPass<'_>,
    request: RunRequest,
    side: RunSideInputs<'_>,
) -> ChildLayout {
    let outputs = layout(pass, &request, side);
    child_layout_from_outputs(&pass, &request, outputs)
}

/// Lays out the run `request` asks for: hands out the stored outputs of a run the run cache finds for it, or else runs
/// the formatting context of its root, verifies the run where a verification asks for that, and stores its outputs
/// where the probe asked for that.
pub(super) fn layout(pass: LayoutPass<'_>, request: &RunRequest, side: RunSideInputs<'_>) -> LayoutResultHandle {
    let attempt = request.probe(&pass, &side);
    layout_after_probe(pass, request, side, attempt)
}

fn layout_after_probe(
    pass: LayoutPass<'_>,
    request: &RunRequest,
    side: RunSideInputs<'_>,
    attempt: Result<fc_run_cache::FcRunCacheAttempt, fc_run_cache::FcRunCacheHit>,
) -> LayoutResultHandle {
    debug_assert!(
        side.fragmentainer.is_none(),
        "a fragmentainer's run is executed by the run it belongs to"
    );
    let box_ = request.node;
    let key = &request.key;
    let cache_attempt = match attempt {
        Ok(attempt) => attempt,
        Err(hit) => {
            let _trace = pass
                .layout_trace()
                .run(box_, key.fc_type, || request.trace_action_of_reuse(&pass, &hit.entry));
            return LayoutResultHandle::Reused {
                cells: fc_run_cache::cells_at_probe(&hit.entry.result, key),
                entry: hit.entry,
            };
        }
    };
    let _trace = pass
        .layout_trace()
        .run(box_, key.fc_type, || cache_attempt.trace_action());
    let previous_line_data = cache_attempt.previous_line_data();
    let subgrid_parent = side.subgrid_parent;
    let discarded_outputs = run_repeatability::lay_out_discarded_run(&pass, |pass| {
        execute_formatting_context_run(pass, request, side.clone(), None)
    });
    let outputs = execute_formatting_context_run(pass, request, side, previous_line_data);
    if let Some(discarded_outputs) = &discarded_outputs {
        run_repeatability::verify_repeated_run(box_, discarded_outputs, &outputs);
    }
    if cache_attempt.stores_outputs() {
        run_repeatability::verify_run_ignores_its_unobserved_own_block_size_and_block_margins(
            &pass,
            box_,
            key.root_cells,
            &key.input,
            &outputs,
            |pass, other_root_cells, other_input| {
                execute_formatting_context_run(
                    pass,
                    &request.at_root_inputs(other_root_cells, other_input),
                    RunSideInputs {
                        subgrid_parent,
                        ..RunSideInputs::default()
                    },
                    None,
                )
            },
        );
    }
    cache_attempt.conclude(&pass, box_, key, outputs)
}

pub(crate) fn explicit_intrinsic_inner_inline_size(facts: &NodeFacts<'_>) -> CssPixels {
    facts.explicit_intrinsic_inner_width().unwrap_or_default()
}

fn execute_formatting_context_run(
    pass: LayoutPass<'_>,
    request: &RunRequest,
    side: RunSideInputs<'_>,
    previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
) -> LayoutResult {
    let (result, fragmentainer_parts) = execute_run(pass, request, side, previous_line_data);
    debug_assert!(fragmentainer_parts.is_none());
    result
}

fn execute_run(
    pass: LayoutPass<'_>,
    request: &RunRequest,
    side: RunSideInputs<'_>,
    previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
) -> (LayoutResult, Option<FragmentainerRunParts>) {
    let box_ = request.node;
    let fc_run_cache::LayoutRequest {
        fc_type,
        ref input,
        root_cells,
        ..
    } = request.key;
    assert!(!box_.is_invalid());
    // OPTIMIZATION: A cache hit needs no containing block search. For a table this saves a walk
    //               through the row and row group for every cell we reuse.
    let root_containing_block = match request.caller {
        RunCaller::Parent { .. } => pass.containing_block_for_child_run(box_, &input.participation),
        RunCaller::ResultQuery { root_containing_block } => root_containing_block,
    };
    let parent_owns_root_input_cells = parent_owns_root_input_cells(&pass, box_, input);
    let checks_root_input_cells_its_parent_owns =
        parent_owns_root_input_cells && (cfg!(debug_assertions) || run_repeatability::verification_is_enabled());
    // NB: The anchor-size() resolutions apply only in the parent's frame, where the root's own box is sized.
    let root_anchor_resolved_values = match &input.participation {
        ParticipationInParentFormattingContext::AbsolutelyPositioned(inputs)
            if !inputs.resolved_anchor_sizes.is_empty() =>
        {
            Some(Box::new(style_values::AnchorResolvedValues::new(
                &inputs.resolved_anchor_sizes,
                pass.frame,
            )))
        }
        _ => None,
    };
    let fragments = request.mode.builds_fragments().then(|| {
        fragment_tree::RunFragmentBuilder::new(
            &pass,
            box_,
            (!root_containing_block.is_invalid()).then_some(root_containing_block),
        )
    });
    let (outputs, root_cells_left_by_run, fragmentainer_parts) = RunState::with_root_building_fragments(
        pass,
        box_,
        root_containing_block,
        root_anchor_resolved_values,
        fragments,
        |state, pass| {
            lay_out_run_root_and_contents(
                state,
                pass,
                request,
                side,
                previous_line_data,
                parent_owns_root_input_cells,
            )
        },
    );
    if checks_root_input_cells_its_parent_owns {
        let mut root_input_cells_the_run_must_leave = root_cells;
        if fc_type.lays_out_inside_its_root_as_definite_in_both_axes() {
            root_input_cells_the_run_must_leave.has_definite_inline_size = true;
            root_input_cells_the_run_must_leave.has_definite_block_size = true;
        }
        if content_block_size_adopted_after_run(input, outputs.outcome.automatic_content_block_size).is_some() {
            root_input_cells_the_run_must_leave.content_block_size = root_cells_left_by_run.content_block_size;
        }
        assert_eq!(
            root_cells_left_by_run, root_input_cells_the_run_must_leave,
            "the run of {box_:?} changed root cells its parent owns"
        );
    }
    (outputs, fragmentainer_parts)
}

/// The sizes and box sides of `cells`, with every flag cleared.
fn sizes_and_box_sides(cells: used_values::RootInputCells) -> used_values::RootInputCells {
    used_values::RootInputCells {
        has_definite_inline_size: false,
        has_definite_block_size: false,
        has_definite_block_size_only_for_button_content_alignment: false,
        uses_collapsing_borders_model: false,
        is_collapsed_borders_table_box: false,
        ..cells
    }
}

/// The size of the contents of a box with size containment in its block axis, which it takes as if it had no content.
/// https://drafts.csswg.org/css-contain-2/#containment-size
pub(crate) fn size_containment_content_block_size(facts: &NodeFacts<'_>) -> Option<CssPixels> {
    if !facts.node_has_size_containment() {
        return None;
    }
    let style = facts.style();
    // Giving an element size containment makes its principal box a size containment box and has the following effects:
    // 1. The intrinsic sizes of the size containment box are determined as if the element had no content, following the
    //    same logic as when sizing as if empty.
    // https://drafts.csswg.org/css-sizing-4/#intrinsic-size-override
    // If an element has an explicit intrinsic inner size in an axis, then after laying out the element as normal for
    // size containment, the size of the contents in that axis are instead treated as being the explicit intrinsic inner
    // size instead of what was calculated in layout, and layout is performed again if necessary.
    if let Some(explicit_block_size) = facts.explicit_intrinsic_inner_height() {
        return Some(explicit_block_size);
    }
    Some(if facts.is_select_box() {
        // NB: A select with no options still shows its empty label, which is one line high.
        style.line_height()
    } else if formatting_context_type_created_by_box(*facts) == Some(FormattingContextType::Grid)
        && facts.default_preferred_width().is_none()
        && facts.default_preferred_height().is_none()
    {
        // NB: A grid without content still has its explicit tracks, which it sizes itself.
        return None;
    } else {
        CssPixels::default()
    })
}

fn lay_out_run_root_and_contents<'pass>(
    state: &'pass RunState,
    pass: LayoutPass<'pass>,
    request: &RunRequest,
    side: RunSideInputs<'pass>,
    previous_line_data: Option<std::sync::Arc<inline_content::InlineContent>>,
    parent_owns_root_input_cells: bool,
) -> (LayoutResult, used_values::RootInputCells, Option<FragmentainerRunParts>) {
    let box_ = request.node;
    let fc_run_cache::LayoutRequest {
        fc_type,
        ref input,
        root_cells,
        ..
    } = request.key;
    let RunSideInputs {
        subgrid_parent,
        table_inline_layout,
        fragmentainer,
    } = side;
    let run_is_handed_table_inline_layout_outside_its_key = table_inline_layout.is_some();
    let run = FormattingContextRun::new(
        state,
        box_,
        pass,
        request.mode,
        input.sizing.treat_block_axis_percentage_insets_as_auto_beyond_root,
        fragmentainer,
    );
    let run = &run;
    // NB: The root's own box is sized and placed in the frame of its parent's formatting context, while
    //     its contents are laid out in the frame of the writing mode the root establishes.
    let parent_frame = pass.frame;
    let own_frame = frame_established_by(&pass, box_);
    let changes_frame = own_frame != parent_frame;
    let body_run_in_own_frame;
    let body_run = if changes_frame {
        body_run_in_own_frame = run.in_frame_of(own_frame);
        &body_run_in_own_frame
    } else {
        run
    };
    // NB: A table wrapper's run hands the inline layout of its table box to the run of that box.
    let (inline_layout_of_root_table_box, inline_layout_of_child_table_box) = match table_inline_layout {
        Some(table_inline_layout) if table_inline_layout.table_box() == box_ => (Some(table_inline_layout), None),
        table_inline_layout => (None, table_inline_layout),
    };
    let root = Cell::new(root_cells);
    let sized_root = sizing_context::SizedCells::new(box_, &root, parent_frame);
    let out_of_flow_sizing = abspos_engine::OutOfFlowSizing::default();
    let RootSizingOutcome {
        body_input,
        mut flex_self_block_size_resolution_space,
        atomic_root_sizing_repeats_for_available_inline_sizes_at_or_above,
    } = apply_root_sizing_directives(run, sized_root, input, fc_type, &out_of_flow_sizing);
    debug_assert!(
        !body_input.available_space.inline_size.is_intrinsic_sizing_constraint(),
        "no run lays out its contents under an intrinsic inline size"
    );

    let own_root = Cell::new(root.get().in_frame(parent_frame, own_frame));
    let (body_input, block_size_is_indefinite_for_contents) = if changes_frame {
        body_input_in_own_frame(
            run,
            body_run,
            sizing_context::SizedCells::new(box_, &own_root, own_frame),
            input,
            body_input,
            parent_frame,
            own_frame,
        )
    } else {
        (body_input, false)
    };
    if parent_frame.is_orthogonal_to(own_frame) {
        // NB: The space is one of the parent's frame, whose axes the root's contents do not share.
        flex_self_block_size_resolution_space = None;
    }

    let mut algorithms = FormattingContextAlgorithms::default();
    let mut algorithm = None;
    let AlgorithmOutput {
        mut result,
        root_cells: own_root_after_body,
        mut root_lines,
        laid_out_content_block_size,
        root_payload,
    } = if empty_root_needs_no_formatting_context_algorithm(&pass, box_, fc_type, input, request.mode) {
        // An empty root context has no body output. Root sizing and finalization still
        // run through the shared paths around this branch.
        AlgorithmOutput::of_root(
            result_of_empty_root(&pass, box_, fc_type, own_root.get()),
            own_root.get(),
        )
    } else {
        let algorithm = algorithm.insert(algorithms.create(
            body_run,
            own_root.get(),
            subgrid_parent,
            fc_type,
            previous_line_data,
            inline_layout_of_child_table_box,
        ));
        algorithm.lay_out(
            body_run,
            AlgorithmInput {
                body_input,
                root_input: input,
                root_cells: own_root.get(),
                flex_self_block_size_resolution_space,
                table_inline_layout: inline_layout_of_root_table_box.map(std::sync::Arc::unwrap_or_clone),
            },
        )
    };
    // https://drafts.csswg.org/css-contain-2/#containment-layout
    // "For the purpose of the vertical-align property, or any other property whose effects need to relate the position
    //  of the layout-contained element's baseline to something other than its descendants, the containment box is
    //  treated as having no baseline."
    // NB: A fragmentainer run lays out one fragment of the box, whose baselines the run of the whole box still uses for
    //     things inside it, such as an outside list marker.
    if fragmentainer.is_none() && NodeFacts::new(&pass, box_).node_has_layout_containment() {
        result.baselines = DerivedBaselines::default();
    }
    let baselines_in_own_frame = result.baselines;
    // https://drafts.csswg.org/css-sizing-4/#intrinsic-size-override
    // If an element has an explicit intrinsic inner size in an axis, then after laying out the element as normal for
    // size containment, the size of the contents in that axis are instead treated as being the explicit intrinsic inner
    // size instead of what was calculated in layout, and layout is performed again if necessary.
    //
    // Every formatting context reports its content sizes through ChildLayoutResult, so overriding here covers them all
    // rather than one context's root-height path.
    let containment_facts = NodeFacts::new(&body_run.pass, run.box_);
    let lays_out_own_content = run.fragmentainer.is_none();
    if lays_out_own_content && let Some(block_size) = size_containment_content_block_size(&containment_facts) {
        result.automatic_content_block_size = block_size;
    }

    // NB: Intrinsic size overrides use the box's own writing mode, before its sizes are projected into the
    //     parent's frame.
    if changes_frame {
        // NB: The lines are finished at the inline size the contents were laid out at, before the root's own box is
        //     sized in its parent's frame.
        root_lines.finish(
            pass.arena(),
            own_root_after_body.content_inline_size,
            own_frame.writing_mode(),
        );
        result = result_in_parent_frame(result, own_root_after_body, parent_frame, own_frame);
    }
    let mut own_root_after_body = own_root_after_body;
    if block_size_is_indefinite_for_contents {
        own_root_after_body.has_definite_block_size = true;
    }
    root.set(own_root_after_body.in_frame(own_frame, parent_frame));

    // NB: The content block size of a box that establishes an orthogonal flow is its inline size in its own frame,
    //     which is the size transferred through its ratio rather than its content's, so the content is measured.
    if containment_facts.has_preferred_aspect_ratio() && !parent_frame.is_orthogonal_to(own_frame) {
        let minimum = content_block_size_for_aspect_ratio_minimum(&run.pass, run.box_, &result);
        result.update_rare(|rare| rare.content_block_size_for_aspect_ratio_minimum = minimum);
    }

    match &input.participation {
        ParticipationInParentFormattingContext::BlockLevel => {
            finalize_block_level_root(run, sized_root, input, &result);
        }
        ParticipationInParentFormattingContext::Float { .. } => {
            finalize_float_root(run, sized_root, input, &result);
        }
        ParticipationInParentFormattingContext::AtomicInline => {
            finalize_atomic_root_block_size(run, sized_root, input, result.automatic_content_block_size);
        }
        ParticipationInParentFormattingContext::AbsolutelyPositioned(abspos_inputs) => {
            abspos_engine::AbsposEngine::for_run(run).finalize_out_of_flow_root_after_inside_layout(
                abspos_engine::OutOfFlowBox::new(
                    sized_root,
                    &out_of_flow_sizing,
                    run.state.anchor_resolved_values_of(run.box_),
                ),
                abspos_inputs,
                Some(abspos_engine::InsideLayoutBlockSizes {
                    automatic_content_block_size: result.automatic_content_block_size,
                    content_block_size_for_aspect_ratio_minimum: result
                        .rare()
                        .content_block_size_for_aspect_ratio_minimum,
                }),
            );
            let used_insets = out_of_flow_sizing.used_insets.get();
            result.update_rare(|rare| rare.out_of_flow_root_used_insets = Some(used_insets));
        }
        ParticipationInParentFormattingContext::Item => {
            if let Some(block_size) = content_block_size_adopted_after_run(input, result.automatic_content_block_size) {
                sized_root.cells.set_content_block_size(block_size);
            }
        }
        ParticipationInParentFormattingContext::Root => {}
    }
    if matches!(
        input.participation,
        ParticipationInParentFormattingContext::BlockLevel
            | ParticipationInParentFormattingContext::Float { .. }
            | ParticipationInParentFormattingContext::AtomicInline
    ) {
        let sizing = run.sizing();
        sizing.apply_automatic_minimum_block_size_from_aspect_ratio(
            sized_root,
            sizing.available_space_for_block_size_resolution(
                run.box_,
                input.available_space,
                input.containing_block_constraints,
            ),
            input.containing_block_constraints,
            result.rare().content_block_size_for_aspect_ratio_minimum,
        );
    }
    let is_column =
        run.fragmentainer.is_some() && matches!(input.participation, ParticipationInParentFormattingContext::Root);
    if let Some(space) = run.fragmentainer
        && !is_column
        && space.outcome_mut().outgoing.is_some()
    {
        let mut cells = root.get();
        if let Some(size) = space.block_size {
            cells.set_content_block_size(size.max(CssPixels::default()));
        }
        cells.margin_bottom = CssPixels::default();
        cells.border_bottom = CssPixels::default();
        cells.padding_bottom = CssPixels::default();
        root.set(cells);
    }
    let root_cells_left_by_run = root.get();
    let root_in_own_frame_left_by_run = root_cells_left_by_run.in_frame(parent_frame, own_frame);
    let table_cell_contents_offset = FfiCssPixelPoint {
        x: CssPixels::default(),
        y: input.sizing.table_cell_contents_block_offset,
    };
    let content_alignment_offset = point_add(
        FfiCssPixelPoint {
            x: CssPixels::default(),
            y: match laid_out_content_block_size {
                Some(content_block_size)
                    if block_formatting_context::aligns_content_in_block_axis(&containment_facts) =>
                {
                    block_formatting_context::content_alignment_offset(
                        *containment_facts.style(),
                        root_in_own_frame_left_by_run.content_block_size - content_block_size,
                    )
                }
                _ => CssPixels::default(),
            },
        },
        own_frame.offset_from_physical(parent_frame.offset_to_physical(table_cell_contents_offset)),
    );
    if content_alignment_offset != FfiCssPixelPoint::default() {
        if let Some(fragments) = run.fragments {
            fragments.translate_root_contents(&pass, content_alignment_offset);
        }
        let shift = |baseline: Option<CssPixels>| baseline.map(|baseline| baseline + content_alignment_offset.y);
        let shifted_baselines = DerivedBaselines {
            first: shift(baselines_in_own_frame.first),
            last: shift(baselines_in_own_frame.last),
            inline_alignment: shift(baselines_in_own_frame.inline_alignment),
            ..baselines_in_own_frame
        };
        if parent_frame.is_orthogonal_to(own_frame) {
            let baselines = orthogonal_flow_baselines(
                shifted_baselines,
                root_in_own_frame_left_by_run.content_block_size,
                parent_frame,
                own_frame,
            );
            result.update_rare(|rare| rare.orthogonal_flow_baselines = baselines);
        } else {
            result.baselines = shifted_baselines;
        }
    }
    let root_line_data = root_lines
        .finish(
            pass.arena(),
            root_in_own_frame_left_by_run.content_inline_size,
            own_frame.writing_mode(),
        )
        .map(|content| {
            if content_alignment_offset == FfiCssPixelPoint::default() {
                content
            } else {
                inline_content::InlineContent::concatenate_translated(&[(content, content_alignment_offset)])
            }
        });
    result.depends_on_percentage_block_size = run.sizing().resolve_percentage_block_size_dependency(run.box_);
    result.contents_depend_on_percentage_block_size = run
        .state
        .percentage_block_size_dependency_of(run.box_)
        .has_descendant_that_depends_on_percentage_block_size;
    // NB: A run that builds no fragments could never lay out the absolutely positioned boxes it registers. Those whose
    //     containing block is the root are laid out against its final sizes and box sides, in the frame its contents
    //     are laid out in, so that the root's fragment holds them. The columns of a fragmentainer run leave them to the
    //     run of the box they belong to.
    let lays_out_abspos_contained_by_root = run.fragments.is_some()
        && algorithm.as_ref().is_none_or(|algorithm| {
            algorithm.after_root_is_dimensioned(body_run, root_in_own_frame_left_by_run)
                == AfterDimensioning::LaysOutAbsposContainedByRoot
        });
    let laid_out_abspos_contained_by_root = lays_out_abspos_contained_by_root
        && !is_column
        && lay_out_abspos_contained_by_run_root(body_run, root_in_own_frame_left_by_run, own_frame);
    // NB: The root's descendants are laid out in the frame the root establishes. A fragmentainer has no fragment of its
    //     own, so the run hands what it laid out there to the run of the box the fragmentainer belongs to. Any other
    //     run builds its root's fragment around what it laid out inside it.
    let contents = run
        .fragments
        .map(|fragments| fragments.take_run_contents(&body_run.pass));
    let mut fragmentainer_parts = run.fragmentainer.map(|_| FragmentainerRunParts {
        outcome: state.fragmentainer_outcome().take(),
        contents: None,
        root_line_data: None,
    });
    let root = if let Some(parts) = &mut fragmentainer_parts
        && is_column
    {
        parts.contents = contents;
        parts.root_line_data = root_line_data;
        None
    } else {
        contents.map(|contents| {
            contents.into_run_root_fragment(
                &pass,
                fragment_tree::FragmentGeometry {
                    cells: root_cells_left_by_run,
                    line_data: root_line_data,
                },
                root_payload,
            )
        })
    };
    let observed = fc_run_cache::observations_of(
        run,
        request,
        &result,
        fc_run_cache::RunObservationFacts {
            definite_available_inline_sizes_at_or_above:
                atomic_root_sizing_repeats_for_available_inline_sizes_at_or_above,
            handed_table_inline_layout: run_is_handed_table_inline_layout_outside_its_key,
            laid_out_abspos_contained_by_root,
            parent_owns_root_input_cells,
        },
    );
    let cells = if parent_owns_root_input_cells {
        used_values::RootInputCells {
            content_block_size: content_block_size_run_leaves_root_whose_cells_its_parent_owns(
                input,
                root_cells,
                result.automatic_content_block_size,
            ),
            ..root_cells
        }
    } else {
        root_cells_left_by_run
    };
    let outputs = LayoutResult {
        cells,
        outcome: result,
        fragment: root,
        residue: state.take_residue(),
        observed,
    };
    (outputs, root_cells_left_by_run, fragmentainer_parts)
}

pub(super) fn empty_root_needs_no_formatting_context_algorithm(
    pass: &LayoutPass<'_>,
    box_: Node,
    fc_type: FormattingContextType,
    input: &LayoutInput,
    mode: RunMode,
) -> bool {
    if input.participation == ParticipationInParentFormattingContext::Root
        || mode.collects_devtools_layout_data()
        || !pass.first_child(box_).is_invalid()
        || frame_established_by(pass, box_) != pass.frame
    {
        return false;
    }
    match fc_type {
        // NB: A box that has the baselines of an empty line while it has no content takes them from the algorithm.
        FormattingContextType::Block => {
            let facts = NodeFacts::new(pass, box_);
            !facts.display().is_math_inside()
                && !facts.produces_line_box_fragment_when_empty()
                && !facts.is_editing_host()
        }
        FormattingContextType::Flex => {
            !float_flex_container_resolves_its_own_automatic_block_size(input)
                && input.sizing.content_block_size_measurement.is_none()
        }
        _ => false,
    }
}

fn result_of_empty_root(
    pass: &LayoutPass<'_>,
    box_: Node,
    fc_type: FormattingContextType,
    root_cells: used_values::RootInputCells,
) -> ChildLayoutResult {
    match fc_type {
        FormattingContextType::Flex => {
            let extent = NodeFacts::new(pass, box_)
                .has_preferred_aspect_ratio()
                .then_some(CssPixels::default());
            ChildLayoutResult {
                automatic_content_block_size: root_cells.content_block_size,
                ..ChildLayoutResult::default()
            }
            .with_rare(|rare| rare.in_flow_children_margin_box_block_extent = extent)
        }
        _ => ChildLayoutResult::default(),
    }
}

/// Lays out the absolutely positioned boxes whose containing block is the root of `body_run`, against the root's
/// final sizes and box sides `root_in_own_frame`. Returns whether there were any.
fn lay_out_abspos_contained_by_run_root(
    body_run: &FormattingContextRun,
    root_in_own_frame: used_values::RootInputCells,
    own_frame: geometry::Frame,
) -> bool {
    let Some(fragments) = body_run.fragments else {
        return false;
    };
    let batch = fragments.take_abspos_contained_by_root(&body_run.pass);
    if batch.is_empty() {
        return false;
    }
    fragments.keep_root_cells_for_contained_abspos(fragment_tree::CellsInFrame {
        cells: root_in_own_frame,
        frame: own_frame,
    });
    // NB: Laying out an absolutely positioned box can hand the root more, such as a fixed-position descendant of one
    //     whose containing block is the root. The boxes are laid out one at a time in tree order with those, so that
    //     each finds the boxes before it placed, which its anchor functions may refer to. A box in the top layer comes
    //     after all of them.
    // NB: What a box hands the root lies inside it, so it comes right after the box in tree order, before every box still
    //     to lay out.
    let mut ready = std::collections::VecDeque::from(batch);
    while let Some(entry) = ready.pop_front() {
        let handed_by = entry.child_box;
        lay_out_pending_abspos_child(body_run, entry);
        let mut handed = fragments.take_abspos_contained_by_root(&body_run.pass);
        debug_assert!(handed.iter().all(|handed| {
            body_run.pass.is_before(handed_by, handed.child_box)
                && ready
                    .front()
                    .is_none_or(|queued| body_run.pass.is_before(handed.child_box, queued.child_box))
        }));
        while let Some(handed) = handed.pop() {
            ready.push_front(handed);
        }
    }
    true
}

/// The frame in which `node` lays out its contents: that of its writing mode.
pub(crate) fn frame_established_by(pass: &LayoutPass<'_>, node: Node) -> geometry::Frame {
    pass.computed_values_view_if_styled(node)
        .map_or(pass.frame, |style| geometry::Frame::of(style.writing_mode()))
}

/// The input for laying out the contents of a run root whose writing mode establishes a frame other than its parent's,
/// in that frame.
fn body_input_in_own_frame(
    run: &FormattingContextRun,
    body_run: &FormattingContextRun,
    sized_root_in_own_frame: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    body_input: LayoutInput,
    parent_frame: geometry::Frame,
    own_frame: geometry::Frame,
) -> (LayoutInput, bool) {
    let node = run.box_;
    let used = sized_root_in_own_frame.cells;
    if !parent_frame.is_orthogonal_to(own_frame) {
        // NB: Sizes keep their axes between frames that are not orthogonal, so the contents are laid out with the
        //     input the root's sizing gave them, apart from the parent's block formatting context they leave.
        return (body_input, false);
    }
    let mut constraints = input.containing_block_constraints;
    let mut available_space = input.available_space;
    // NB: A flex container hands the wrapper of an orthogonal table its sizes in the table's own axes already.
    let sizing = RootSizingDirectives {
        treat_block_axis_percentage_insets_as_auto_beyond_root: input
            .sizing
            .treat_block_axis_percentage_insets_as_auto_beyond_root,
        forced_min_border_box_block_size: input.sizing.forced_min_border_box_block_size,
        forced_table_box_border_box_inline_size: input.sizing.forced_table_box_border_box_inline_size,
        table_ignores_specified_block_size: input.sizing.table_ignores_specified_block_size,
        ..RootSizingDirectives::default()
    };
    std::mem::swap(
        &mut constraints.percentage_basis_inline_size,
        &mut constraints.percentage_basis_block_size,
    );
    constraints.quirks_mode_percentage_basis_block_size = None;
    std::mem::swap(&mut available_space.inline_size, &mut available_space.block_size);
    // https://drafts.csswg.org/css-writing-modes-4/#orthogonal-flows
    // In the sizing phase [...] the dimensions of the box and the containing block are mapped to the inline
    // size and block size and calculations are performed accordingly using the writing mode of the box
    // establishing the orthogonal flow.
    if !used.has_definite_inline_size() {
        // NB: A flex or grid container sizes its items in both axes before laying out their contents, even where it
        //     leaves a size indefinite for the percentages of their contents.
        let inline_size = if input.participation == ParticipationInParentFormattingContext::Item
            && NodeFacts::new(&run.pass, node).parent_is_flex_or_grid_container()
        {
            used.content_inline_size()
        } else {
            // NB: The root's own inline size comes from its parent's block size here, which its run observes like a
            //     percentage block size.
            run.state.note_box_depends_on_percentage_block_size(node);
            body_run.sizing().orthogonal_flow_inline_size(
                sized_root_in_own_frame.sized_box(),
                available_space,
                constraints,
            )
        };
        used.set_content_inline_size(inline_size);
    }
    // https://drafts.csswg.org/css-writing-modes-4/#orthogonal-auto
    // NB: An automatic block size of a box that establishes an orthogonal flow is the size of its contents, which its
    //     parent measured to size it in its own inline axis. That is no definite size for the percentages of its
    //     contents, unless a flex or grid container stretched it, or its insets did. The root keeps the size its
    //     parent gave it, so the caller restores it after the contents are laid out.
    let block_size_is_indefinite_for_contents = used.has_definite_block_size()
        && !matches!(
            input.participation,
            ParticipationInParentFormattingContext::AbsolutelyPositioned(_)
        )
        && !(input.participation == ParticipationInParentFormattingContext::Item
            && NodeFacts::new(&run.pass, node).parent_is_flex_or_grid_container())
        && body_run.sizing().should_treat_block_size_as_auto(
            sized_root_in_own_frame.sized_box(),
            available_space,
            constraints,
        );
    if block_size_is_indefinite_for_contents {
        used.update_cells(|cells| cells.has_definite_block_size = false);
    }
    let mut body_input = LayoutInput::new(
        used.available_inner_space_or_constraints_from(available_space),
        constraints,
        ParticipationInParentFormattingContext::Root,
    );
    body_input.sizing = sizing;
    (body_input, block_size_is_indefinite_for_contents)
}

/// Maps what the layout of a run root's contents in its own frame found into its parent's frame.
fn result_in_parent_frame(
    mut result: ChildLayoutResult,
    root_in_own_frame: used_values::RootInputCells,
    parent_frame: geometry::Frame,
    own_frame: geometry::Frame,
) -> ChildLayoutResult {
    if parent_frame.is_orthogonal_to(own_frame) {
        // https://drafts.csswg.org/css-writing-modes-4/#orthogonal-shrink-to-fit
        // Note that this section requires that when a child box auto-sized in its block axis establishes an
        // orthogonal flow, the used block size of the child is calculated to fit its content; and this resulting
        // content-based size is used as input to the inline-axis min-content size and max-content size of the
        // parent.
        let content_inline_size = root_in_own_frame.content_inline_size;
        let baselines = orthogonal_flow_baselines(
            result.baselines,
            root_in_own_frame.content_block_size,
            parent_frame,
            own_frame,
        );
        let automatic_content_block_size = result.automatic_content_block_size;
        result.update_rare(|rare| {
            rare.orthogonal_flow_baselines = baselines;
            // NB: The wrapper's content inline size in its own frame is the border box inline size of its table box.
            let table_box_border_box_inline_size = rare.table_wrapper_content_inline_size;
            // NB: The inline size of a table wrapper in its parent's frame is the block size of its content in its
            //     own frame.
            if rare.table_wrapper_content_inline_size.is_some() {
                rare.table_wrapper_content_inline_size = Some(automatic_content_block_size);
            }
            rare.content_block_size_for_aspect_ratio_minimum = None;
            // NB: The block size of a table box in its parent's frame is its inline size in the frame of its wrapper.
            if rare.table_box_in_wrapper_border_box_block_size.is_some() {
                rare.orthogonal_table_box_in_wrapper_border_box_inline_size =
                    rare.table_box_in_wrapper_border_box_block_size;
                rare.table_box_in_wrapper_border_box_block_size = table_box_border_box_inline_size;
            }
        });
        result.automatic_content_block_size = content_inline_size;
        result.baselines = DerivedBaselines::default();
    }
    result
}

pub(crate) fn orthogonal_flow_baselines(
    baselines: DerivedBaselines,
    content_block_size: CssPixels,
    parent_frame: geometry::Frame,
    own_frame: geometry::Frame,
) -> Option<DerivedBaselines> {
    // NB: The root's baselines lie across its own block axis, which is the horizontal axis of its parent's frame.
    let block_start_is_left = matches!(
        own_frame.side_in(geometry::Side::Top, parent_frame),
        geometry::Side::Left
    );
    let along_parent_horizontal_axis = |baseline: Option<CssPixels>, mirror_shift: CssPixels| {
        baseline.map(|baseline| {
            let baseline = baseline + mirror_shift;
            if block_start_is_left {
                baseline
            } else {
                content_block_size - baseline
            }
        })
    };
    let orthogonal_flow_baselines = DerivedBaselines {
        inline_alignment: None,
        first: along_parent_horizontal_axis(baselines.first, baselines.first_mirror_shift),
        last: along_parent_horizontal_axis(baselines.last, baselines.last_mirror_shift),
        ..Default::default()
    };
    (orthogonal_flow_baselines != DerivedBaselines::default()).then_some(orthogonal_flow_baselines)
}

/// How far the dominant baseline of the lines of a block container with `style` lies from the alphabetic baseline they
/// record, toward their line-over side.
/// https://drafts.csswg.org/css-inline-3/#valdef-dominant-baseline-auto
/// If in horizontal typographic mode, the dominant baseline is alphabetic. If in vertical typographic mode and
/// text-orientation is mixed or upright, the dominant baseline is central.
pub(crate) fn distance_from_alphabetic_to_dominant_baseline(style: StyleValues<'_>) -> CssPixels {
    if !dominant_baseline_is_central(style) {
        return CssPixels::default();
    }
    distance_from_alphabetic_to_central_baseline(style)
}

/// How far the central baseline of the first available font of `style` lies from its alphabetic baseline, toward the
/// line-over side.
/// https://drafts.csswg.org/css-inline-3/#central
/// central: Use the central baseline (halfway between the ascent and descent).
pub(crate) fn distance_from_alphabetic_to_central_baseline(style: StyleValues<'_>) -> CssPixels {
    // NB: A line puts the ascent of its text toward the top of its frame, and counts the font's metrics in whole
    //     pixels.
    let ascent = line_builder::font_metric_in_whole_pixels(style.font_ascent());
    let descent = line_builder::font_metric_in_whole_pixels(style.font_descent());
    (ascent - descent) / 2
}

/// Whether the lines of a box with `style` have the central baseline as their dominant one, rather than the alphabetic.
pub(crate) fn dominant_baseline_is_central(style: StyleValues<'_>) -> bool {
    matches!(
        style.writing_mode(),
        writing_mode::VERTICAL_RL | writing_mode::VERTICAL_LR
    ) && style.text_orientation() != text_orientation::SIDEWAYS
}

fn finalize_atomic_root_block_size(
    run: &FormattingContextRun,
    sized_root: sizing_context::SizedCells<'_>,
    input: &LayoutInput,
    automatic_content_block_size_of_completed_body_run: CssPixels,
) {
    let node = run.box_;
    let available_space = input.available_space;
    let constraints = input.containing_block_constraints;
    let sizing = run.sizing();
    if sizing.box_is_sized_as_replaced_element(sized_root.sized_box(), available_space, constraints) {
        return;
    }
    if sizing.should_treat_block_size_as_auto(sized_root.sized_box(), available_space, constraints) {
        let parent_lays_out_root_as_math_content =
            formatting_context_type_created_by_box(NodeFacts::new(&run.pass, run.pass.parent(node)))
                == Some(FormattingContextType::Math);
        let automatic_block_size = if parent_lays_out_root_as_math_content {
            automatic_content_block_size_of_completed_body_run
        } else {
            block_formatting_context::floor_list_item_automatic_block_size_by_marker_line_height(
                run.pass,
                node,
                automatic_content_block_size_of_completed_body_run,
            )
        };
        sizing.resolve_used_block_size_if_treated_as_auto(
            sized_root,
            available_space,
            constraints,
            Some(automatic_block_size),
            || unreachable!("a completed atomic run always supplies its automatic content block size"),
        );
    } else {
        sizing.resolve_used_block_size_if_not_treated_as_auto(sized_root, available_space, constraints);
    }
}

pub(crate) fn propagate_percentage_block_size_dependency_to_containing_block(
    state: &RunState,
    pass: &LayoutPass<'_>,
    child: Node,
    child_depends_on_percentage_block_size: bool,
) {
    let run_root_reports_its_dependency_through_its_run_result = child == state.root();
    if run_root_reports_its_dependency_through_its_run_result {
        return;
    }
    let facts = NodeFacts::new(pass, child);
    let resolves_against_containing_blocks_final_size = facts.is_absolutely_positioned();
    if resolves_against_containing_blocks_final_size {
        return;
    }
    let relative_block_insets_resolve_against_containing_block = facts.is_relatively_positioned() && {
        let style = facts.style();
        style.inset_top().contains_percentage() || style.inset_bottom().contains_percentage()
    };
    if !child_depends_on_percentage_block_size && !relative_block_insets_resolve_against_containing_block {
        return;
    }
    // NB: The nearest box at or above the containing block whose dependency this run resolves hears of it, which is
    //     the run root where the containing block lies above it.
    let mut box_resolving_the_dependency = pass.in_flow_containing_block(child);
    while !box_resolving_the_dependency.is_invalid()
        && !state.resolves_percentage_block_size_dependency_of(box_resolving_the_dependency)
    {
        box_resolving_the_dependency = pass.parent(box_resolving_the_dependency);
    }
    if box_resolving_the_dependency.is_invalid() {
        box_resolving_the_dependency = state.root();
    }
    state.note_descendant_depends_on_percentage_block_size(box_resolving_the_dependency);
}

/// What the run of a parent knows of a child it sized itself, besides the child's cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SkippedChild {
    pub(crate) depends_on_percentage_block_size: bool,
    /// For an absolutely positioned child, the used values of its inset properties.
    pub(crate) out_of_flow_root_used_insets: Option<run_state::UsedInsets>,
}

/// The layout of a child its parent takes in: the cells the parent's own run sized it in, or the result of the child's
/// own run, whose root fragment the child's placement takes.
#[must_use]
pub(crate) enum ChildLayout {
    SizedInParentRun {
        cells: used_values::RootInputCells,
        skipped: SkippedChild,
    },
    Laid(LayoutResultHandle),
}

impl ChildLayout {
    /// The result of the child's run, where a run of its own laid it out.
    pub(crate) fn result(&self) -> Option<&ChildLayoutResult> {
        match self {
            Self::SizedInParentRun { .. } => None,
            Self::Laid(layout) => Some(&layout.outcome),
        }
    }

    /// The child's cells as its parent keeps them, in the parent's frame.
    pub(crate) fn cells(&self) -> used_values::RootInputCells {
        match self {
            Self::SizedInParentRun { cells, .. } => *cells,
            Self::Laid(layout) => layout.cells(),
        }
    }

    /// The baselines of the child's contents, which the parent's run lays out none of where it sizes the child itself.
    pub(crate) fn baselines(&self) -> DerivedBaselines {
        self.result()
            .map_or_else(DerivedBaselines::default, |result| result.baselines)
    }

    /// For a child that establishes an orthogonal flow, its baselines along the horizontal axis of the parent's frame.
    pub(crate) fn orthogonal_flow_baselines(&self) -> Option<DerivedBaselines> {
        self.result()?.rare().orthogonal_flow_baselines
    }

    /// For an absolutely positioned child, the used values of its inset properties.
    pub(crate) fn out_of_flow_root_used_insets(&self) -> Option<run_state::UsedInsets> {
        match self {
            Self::SizedInParentRun { skipped, .. } => skipped.out_of_flow_root_used_insets,
            Self::Laid(layout) => layout.outcome.rare().out_of_flow_root_used_insets,
        }
    }

    /// Whether the contents of the child resolve percentages against its block size (see
    /// ChildLayoutResult::contents_depend_on_percentage_block_size).
    pub(crate) fn contents_depend_on_percentage_block_size(&self) -> bool {
        match self {
            Self::SizedInParentRun { .. } => false,
            Self::Laid(layout) => layout.outcome.contents_depend_on_percentage_block_size,
        }
    }

    /// Whether the child depends on the block size its percentages resolve against, which the box containing it hears
    /// of.
    pub(crate) fn child_depends_on_percentage_block_size(&self) -> bool {
        match self {
            Self::SizedInParentRun { skipped, .. } => skipped.depends_on_percentage_block_size,
            Self::Laid(layout) => layout.outcome.depends_on_percentage_block_size,
        }
    }

    /// Notes for the box containing `child`, laid out as this, whether `child` depends on the block size its
    /// percentages resolve against.
    pub(crate) fn report_percentage_block_size_dependency_of(&self, run: &FormattingContextRun, child: Node) {
        propagate_percentage_block_size_dependency_to_containing_block(
            run.state,
            &run.pass,
            child,
            self.child_depends_on_percentage_block_size(),
        );
    }

    /// Whether the child's run laid out absolutely positioned boxes against the final sizes and box sides of the child.
    pub(crate) fn laid_out_abspos_contained_by_root(&self) -> bool {
        matches!(self, Self::Laid(layout) if layout.observed.laid_out_abspos_contained_by_root)
    }

    /// What placing the child takes of its layout.
    pub(crate) fn placed_child(&self) -> PlacedChild {
        PlacedChild::of_layout(self)
    }

    /// The root fragment of the child's run that the child's placement in `run` takes, where `run` builds fragments. A
    /// stored run's fragment can show the box as it was committed since through another fragment, which it then is.
    pub(crate) fn into_fragment_arrival(self, run: &FormattingContextRun) -> Option<fragment_tree::RunRootFragment> {
        let takes_fragment = run.fragments.is_some();
        let (root, reuses_stored_run) = match self {
            Self::SizedInParentRun { .. } => return None,
            Self::Laid(LayoutResultHandle::Owned(result)) => (result.fragment.filter(|_| takes_fragment), false),
            Self::Laid(LayoutResultHandle::Stored(entry)) => (
                entry.result.fragment.as_ref().filter(|_| takes_fragment).cloned(),
                false,
            ),
            Self::Laid(LayoutResultHandle::Reused { entry, .. }) => {
                (entry.result.fragment.as_ref().filter(|_| takes_fragment).cloned(), true)
            }
        };
        root.map(|root| {
            let fragment = reuses_stored_run
                .then(|| fragment_tree::previously_committed_fragment_matching(&run.pass, &root.fragment))
                .flatten()
                .unwrap_or(root.fragment);
            fragment_tree::RunRootFragment {
                fragment,
                payloads_past_run: root.payloads_past_run,
            }
        })
    }
}

/// Lays out `child` with the input cells its parent sized it to: hands them to the child's run, with the inline layout
/// `table_inline_layout` the parent found for a table wrapper or table box, or sizes the child in them here where it
/// needs no run of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_inside_child_with_input_cells(
    run: &FormattingContextRun,
    parent_block: Option<&block_formatting_context::BlockFormattingContext>,
    parent_grid: Option<&grid_formatting_context::GridFormattingContext>,
    child: Node,
    input: LayoutInput,
    child_input_cells: used_values::RootInputCells,
    table_inline_layout: Option<std::sync::Arc<table_formatting_context::TableInlineLayout>>,
    force_independent_context_run: bool,
    percentage_block_insets_of_containing_block_have_definite_basis: bool,
) -> ChildLayout {
    let facts = NodeFacts::new(&run.pass, child);
    let created_fc_type = formatting_context_type_created_by_box(facts);
    let child_run_builds_fragments = RunMode::of(&input, run.mode.builds_fragments(), false).builds_fragments();
    let sized_in_parent_run = |cells, out_of_flow_root_used_insets| ChildLayout::SizedInParentRun {
        cells,
        skipped: SkippedChild {
            depends_on_percentage_block_size: run.sizing().skipped_child_depends_on_percentage_block_size(child),
            out_of_flow_root_used_insets,
        },
    };
    if is_empty_atomic_block_sized_in_parent_run(
        run,
        child,
        facts,
        created_fc_type,
        &input,
        force_independent_context_run,
    ) {
        // OPTIMIZATION: An empty atomic block has no formatting-context body output. Size it in the
        // parent run, which will also construct its fragment when placing the box.
        let cells_of_this_layout = Cell::new(child_input_cells);
        run.sizing().dimension_empty_atomic_root(
            sizing_context::SizedCells::new(child, &cells_of_this_layout, run.pass.frame),
            input.available_space,
            input.containing_block_constraints,
            child_run_builds_fragments,
        );
        return sized_in_parent_run(cells_of_this_layout.get(), None);
    }
    if !force_independent_context_run && is_empty_item_sized_in_parent_run(run, facts, created_fc_type, &input) {
        // OPTIMIZATION: The parent supplied both final sizes and can build the fragment during placement.
        return sized_in_parent_run(child_input_cells, None);
    }
    let childless = is_childless_box_sized_in_parent_run(facts, created_fc_type);
    let empty_block = if !childless
        && !force_independent_context_run
        && let ParticipationInParentFormattingContext::AbsolutelyPositioned(inputs) = &input.participation
        && created_fc_type == Some(FormattingContextType::Block)
        && inputs.resolved_anchor_sizes.is_empty()
        && inputs.position_option.is_none()
        && empty_root_needs_no_formatting_context_algorithm(
            &run.pass,
            child,
            FormattingContextType::Block,
            &input,
            run.mode,
        ) {
        // This block would start its own run and return empty contents. Do both
        // sizing passes here, supplying the same automatic size and ratio minimum.
        let mut result = result_of_empty_root(&run.pass, child, FormattingContextType::Block, child_input_cells);
        if let Some(size) = size_containment_content_block_size(&facts) {
            result.automatic_content_block_size = size;
        }
        Some(abspos_engine::InsideLayoutBlockSizes {
            automatic_content_block_size: result.automatic_content_block_size,
            content_block_size_for_aspect_ratio_minimum: facts
                .has_preferred_aspect_ratio()
                .then(|| content_block_size_for_aspect_ratio_minimum(&run.pass, child, &result))
                .flatten(),
        })
    } else {
        None
    };
    if childless || empty_block.is_some() {
        let cells_of_this_layout = Cell::new(child_input_cells);
        let out_of_flow_root_used_insets =
            size_skipped_independent_root(run, parent_block, child, &cells_of_this_layout, &input, empty_block);
        return sized_in_parent_run(cells_of_this_layout.get(), out_of_flow_root_used_insets);
    }

    let plan = child_run_plan(
        run,
        child,
        created_fc_type,
        input,
        force_independent_context_run,
        percentage_block_insets_of_containing_block_have_definite_basis,
    );
    let subgrid_parent = parent_grid
        .filter(|_| {
            plan.fc_type == FormattingContextType::Grid || facts.is_fieldset_box() && facts.display().is_grid_inside()
        })
        .and_then(|grid| grid.subgrid_parent_of(child))
        .or_else(|| parent_block?.subgrid_parent_for_fieldset_content(child));
    let side = RunSideInputs {
        subgrid_parent: subgrid_parent.as_ref(),
        table_inline_layout,
        fragmentainer: None,
    };
    run_formatting_context(
        run.pass,
        RunRequest::of_child(run, child, plan, child_input_cells),
        side,
    )
}

fn is_empty_atomic_block_sized_in_parent_run(
    run: &FormattingContextRun,
    child: Node,
    facts: NodeFacts<'_>,
    created_fc_type: Option<FormattingContextType>,
    input: &LayoutInput,
    force_independent_context_run: bool,
) -> bool {
    !force_independent_context_run
        && !facts.node_has_size_containment()
        && matches!(
            input.participation,
            ParticipationInParentFormattingContext::AtomicInline
        )
        && created_fc_type == Some(FormattingContextType::Block)
        && run.pass.first_child(child).is_invalid()
        && !facts.is_editing_host()
}

fn is_empty_item_sized_in_parent_run(
    run: &FormattingContextRun,
    facts: NodeFacts<'_>,
    created_fc_type: Option<FormattingContextType>,
    input: &LayoutInput,
) -> bool {
    input.participation == ParticipationInParentFormattingContext::Item
        && input.sizing.content_block_size_after_run == geometry::ContentBlockSizeAfterRun::HandedOver
        && created_fc_type == Some(FormattingContextType::Block)
        && facts.parent_is_flex_or_grid_container()
        && !facts.node_has_size_containment()
        && empty_root_needs_no_formatting_context_algorithm(
            &run.pass,
            facts.node(),
            FormattingContextType::Block,
            input,
            run.mode,
        )
}

fn is_childless_box_sized_in_parent_run(facts: NodeFacts<'_>, created_fc_type: Option<FormattingContextType>) -> bool {
    let creates_replaced_context = matches!(
        created_fc_type,
        Some(FormattingContextType::InternalReplaced | FormattingContextType::ReplacedWithChildren)
    );
    !facts.can_have_children() && !creates_replaced_context
}

pub(crate) struct ChildRunJob {
    request: RunRequest,
    attempt: Result<fc_run_cache::FcRunCacheAttempt, fc_run_cache::FcRunCacheHit>,
}

impl ChildRunJob {
    pub(crate) fn child(&self) -> Node {
        self.request.node
    }

    pub(crate) fn reuses_stored_run(&self) -> bool {
        self.attempt.is_err()
    }
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<ChildRunJob>();
    assert_send::<ChildLayout>();
    assert_send::<ChildRunShape>();
    assert_send::<table_formatting_context::TableInlineLayout>();
};

pub(crate) enum PlannedChildRun {
    Job(ChildRunJob),
    Unplanned(used_values::RootInputCells, LayoutInput),
}

pub(crate) fn plan_child_run(
    run: &FormattingContextRun,
    child: Node,
    input: LayoutInput,
    child_input_cells: used_values::RootInputCells,
    percentage_block_insets_of_containing_block_have_definite_basis: bool,
) -> PlannedChildRun {
    let facts = NodeFacts::new(&run.pass, child);
    let created_fc_type = formatting_context_type_created_by_box(facts);
    if is_empty_atomic_block_sized_in_parent_run(run, child, facts, created_fc_type, &input, false)
        || is_empty_item_sized_in_parent_run(run, facts, created_fc_type, &input)
        || is_childless_box_sized_in_parent_run(facts, created_fc_type)
    {
        return PlannedChildRun::Unplanned(child_input_cells, input);
    }
    let plan = child_run_plan(
        run,
        child,
        created_fc_type,
        input,
        false,
        percentage_block_insets_of_containing_block_have_definite_basis,
    );
    let request = RunRequest::of_child(run, child, plan, child_input_cells);
    let attempt = request.probe(&run.pass, &RunSideInputs::default());
    PlannedChildRun::Job(ChildRunJob { request, attempt })
}

fn lay_out_child_run_job_noting_its_host_findings(pass: LayoutPass<'_>, job: ChildRunJob) -> LaidOutChildRun {
    let host_findings = run_state::HostFindingsSink::default();
    let layout = lay_out_child_run_job(pass.noting_host_findings_in(&host_findings), job);
    LaidOutChildRun {
        layout,
        host_findings: host_findings.take(),
    }
}

pub(crate) struct LaidOutChildRun {
    pub(crate) layout: ChildLayout,
    pub(crate) host_findings: run_state::HostFindings,
}

#[derive(Default)]
pub(crate) struct ChildRunsLaidOutAhead(Vec<Option<LaidOutChildRun>>);

impl ChildRunsLaidOutAhead {
    pub(crate) fn lay_out_from_first_miss(
        run: &FormattingContextRun,
        first_miss: (usize, ChildRunJob),
        later: impl IntoIterator<Item = (usize, Node, used_values::RootInputCells, LayoutInput)>,
        percentage_block_insets_have_definite_basis: bool,
    ) -> Self {
        let mut laid_out = Self(Vec::new());
        let mut jobs = vec![first_miss];
        for (index, child, cells, input) in later {
            match plan_child_run(run, child, input, cells, percentage_block_insets_have_definite_basis) {
                PlannedChildRun::Job(job) if job.reuses_stored_run() => {
                    laid_out.keep(index, lay_out_child_run_job_noting_its_host_findings(run.pass, job));
                }
                PlannedChildRun::Job(job) => jobs.push((index, job)),
                PlannedChildRun::Unplanned(..) => {}
            }
        }
        match parallel_layout::lay_out_in_parallel(
            &run.pass,
            jobs,
            |(_, job)| job.child(),
            |pass, (index, job)| (index, lay_out_child_run_job_noting_its_host_findings(pass, job)),
        ) {
            Ok(tasks) => {
                for (index, child) in tasks {
                    laid_out.keep(index, child);
                }
            }
            Err(jobs) => {
                for (index, job) in jobs {
                    laid_out.keep(index, lay_out_child_run_job_noting_its_host_findings(run.pass, job));
                }
            }
        }
        laid_out
    }

    fn keep(&mut self, index: usize, laid_out: LaidOutChildRun) {
        if self.0.len() <= index {
            self.0.resize_with(index + 1, || None);
        }
        self.0[index] = Some(laid_out);
    }

    pub(crate) fn take(&mut self, run: &FormattingContextRun, index: usize) -> Option<ChildLayout> {
        let LaidOutChildRun { layout, host_findings } = self.0.get_mut(index)?.take()?;
        if !host_findings.is_empty() {
            run.pass.note_host_findings(|into| into.receive(host_findings));
        }
        Some(layout)
    }
}

pub(crate) fn lay_out_child_run_job(pass: LayoutPass<'_>, job: ChildRunJob) -> ChildLayout {
    let ChildRunJob { request, attempt } = job;
    let outputs = layout_after_probe(pass, &request, RunSideInputs::default(), attempt);
    child_layout_from_outputs(&pass, &request, outputs)
}

pub(crate) fn shape_would_reuse_stored_run(pass: &LayoutPass<'_>, shape: &ChildRunShape) -> bool {
    fc_run_cache::FcRunCacheAttempt::would_reuse_stored_run(
        shape.node,
        RunMode::of(&shape.key.input, false, false),
        true,
        pass,
        &shape.key,
    )
}

/// Hands what the layout of a child handed its placement to the run's fragment builder, where the child is laid out
/// but not placed.
pub(crate) fn leave_child_unplaced(
    run: &FormattingContextRun,
    unplaced_child: PlacedChild,
    fragment_arrival: Option<fragment_tree::RunRootFragment>,
) {
    if let Some(arrival) = fragment_arrival {
        run.fragments
            .expect("only a run that builds fragments is handed a child's fragments")
            .leave_child_unplaced(arrival, unplaced_child);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChildRunShape {
    pub(crate) node: Node,
    pub(crate) key: fc_run_cache::LayoutRequest,
    pub(crate) root_containing_block: Node,
}

impl ChildRunShape {
    pub(crate) fn lays_out_at(&self, inline_size: CssPixels, constraints: ContainingBlockConstraints) -> bool {
        self.key.root_cells.content_inline_size == inline_size
            && self.key.input.containing_block_constraints == constraints
    }
}

pub(crate) trait ChildRunShapes {
    fn child_run_shape_at(
        &self,
        node: Node,
        inline_size: CssPixels,
        constraints: ContainingBlockConstraints,
    ) -> Option<ChildRunShape>;

    /// The content inline sizes of `node` as this container measures them, where they depend on the container and so
    /// can't be measured with `node` on its own.
    fn child_content_inline_sizes(
        &self,
        _node: Node,
        _constraints: ContainingBlockConstraints,
    ) -> Option<sizing_context::ContentSizes> {
        None
    }
}

pub(crate) fn item_is_block_container_whose_committing_run_can_adopt_its_measurement(
    sizing: &sizing_context::SizingContext<'_, '_>,
    item: Node,
) -> bool {
    let facts = sizing.facts(item);
    !facts.document_in_quirks_mode()
        && !facts.is_table_wrapper()
        && !facts.is_replaced_box()
        && !facts.has_preferred_aspect_ratio()
        && sizing.style(item).writing_mode() == writing_mode::HORIZONTAL_TB
        && !sizing.establishes_orthogonal_flow(item)
        && formatting_context_type_created_by_box(facts) == Some(FormattingContextType::Block)
        && !sizing.own_style_depends_on_percentage_block_size(item)
        && !block_formatting_context::root_lays_out_content_against_its_own_block_size(sizing, item)
}

impl ChildRunShape {
    pub(crate) fn of_measurement_root(
        pass: &LayoutPass<'_>,
        node: Node,
        root_cells: used_values::RootInputCells,
        input: LayoutInput,
    ) -> Self {
        debug_assert_eq!(input.participation, ParticipationInParentFormattingContext::Root);
        ChildRunPlan {
            fc_type: independent_formatting_context_type(node, pass),
            input,
        }
        .into_shape(pass, node, root_cells)
    }
}

pub(crate) struct ChildRunPlan {
    pub(crate) fc_type: FormattingContextType,
    pub(crate) input: LayoutInput,
}

impl ChildRunPlan {
    pub(crate) fn into_shape(
        self,
        pass: &LayoutPass<'_>,
        node: Node,
        cells: used_values::RootInputCells,
    ) -> ChildRunShape {
        ChildRunShape {
            node,
            root_containing_block: pass.containing_block_for_child_run(node, &self.input.participation),
            key: fc_run_cache::LayoutRequest::new(pass, self.fc_type, self.input, cells),
        }
    }
}

/// How `child` is laid out by a run of its own, where the block-axis percentage insets of the boxes in the child's
/// containing block resolve against a definite block size if
/// `percentage_block_insets_of_containing_block_have_definite_basis`.
pub(crate) fn child_run_plan(
    run: &FormattingContextRun,
    child: Node,
    created_fc_type: Option<FormattingContextType>,
    mut input: LayoutInput,
    force_independent_context_run: bool,
    percentage_block_insets_of_containing_block_have_definite_basis: bool,
) -> ChildRunPlan {
    let child_facts = NodeFacts::new(&run.pass, child);
    let fc_type = created_fc_type.unwrap_or_else(|| {
        assert!(
            force_independent_context_run,
            "{child:?} is handed to a run of its own without a formatting context of its own"
        );
        assert!(
            child_facts.is_block_container(),
            "a box that creates no formatting context must be a block container to be laid out in one"
        );
        FormattingContextType::Block
    });
    // NB: Percentages see through an anonymous root to the block size of its containing block.
    input.sizing.treat_block_axis_percentage_insets_as_auto_beyond_root = child_facts.is_anonymous()
        && !child_facts.is_table_cell()
        && !percentage_block_insets_of_containing_block_have_definite_basis;
    ChildRunPlan { fc_type, input }
}

pub(crate) fn lay_out_measurement_root_for_its_result(
    pass: LayoutPass<'_>,
    node: Node,
    root_cells: used_values::RootInputCells,
    input: LayoutInput,
) -> ChildLayoutResult {
    lay_out_shape_for_its_result(pass, ChildRunShape::of_measurement_root(&pass, node, root_cells, input))
}

pub(crate) fn lay_out_shape_for_its_result(pass: LayoutPass<'_>, shape: ChildRunShape) -> ChildLayoutResult {
    let mut layout = layout(pass, &RunRequest::of_shape(shape), RunSideInputs::default());
    pass.receive_residue(layout.take_residue());
    layout.outcome.clone()
}

// NB: An item that establishes an orthogonal flow sizes itself along its container's block axis, so its run owns its
//     root input cells.
pub(super) fn parent_owns_root_input_cells(pass: &LayoutPass<'_>, box_: Node, input: &LayoutInput) -> bool {
    input.participation == ParticipationInParentFormattingContext::Item
        && !frame_established_by(pass, box_).is_orthogonal_to(pass.frame)
}

/// The content block size an item takes once its contents are laid out, which its run gives its root at its end.
pub(super) fn content_block_size_adopted_after_run(
    input: &LayoutInput,
    automatic_content_block_size: CssPixels,
) -> Option<CssPixels> {
    if input.participation != ParticipationInParentFormattingContext::Item {
        return None;
    }
    match input.sizing.content_block_size_after_run {
        geometry::ContentBlockSizeAfterRun::HandedOver => None,
        geometry::ContentBlockSizeAfterRun::Automatic => Some(automatic_content_block_size),
        geometry::ContentBlockSizeAfterRun::Given(block_size) => Some(block_size),
    }
}

/// The content block size a run with `input` leaves its root with, where the parent owns the root's input cells
/// `root_cells` and the run's automatic content block size is `automatic_content_block_size`.
pub(super) fn content_block_size_run_leaves_root_whose_cells_its_parent_owns(
    input: &LayoutInput,
    root_cells: used_values::RootInputCells,
    automatic_content_block_size: CssPixels,
) -> CssPixels {
    content_block_size_adopted_after_run(input, automatic_content_block_size)
        .map_or(root_cells.content_block_size, |block_size| {
            clamp_to_max_dimension_value(block_size.max(CssPixels::default()))
        })
}

/// The layout of the child of the run `request` asked for, whose parent hears at once of what the run found out.
fn child_layout_from_outputs(
    pass: &LayoutPass<'_>,
    request: &RunRequest,
    mut layout: LayoutResultHandle,
) -> ChildLayout {
    debug_assert!(
        layout
            .fragment
            .as_ref()
            .is_none_or(|root| root.fragment.node == request.node),
        "a child run returned a root for a different box"
    );
    pass.receive_residue(layout.take_residue());
    ChildLayout::Laid(layout)
}

pub(super) fn independent_formatting_context_type(box_: Node, pass: &LayoutPass<'_>) -> FormattingContextType {
    let facts = NodeFacts::new(pass, box_);
    if let Some(fc_type) = formatting_context_type_created_by_box(facts) {
        return fc_type;
    }
    assert!(
        facts.is_block_container(),
        "a box that creates no formatting context must be a block container to be laid out in one"
    );
    FormattingContextType::Block
}

/// Whether the block-axis percentage insets of the boxes whose containing block is `containing_block` resolve against a
/// definite block size: whether the box has a definite block size, or, where it is an anonymous box percentages see
/// through, whether `basis_beyond_it_is_definite`.
pub(crate) fn percentage_block_insets_have_definite_basis_in(
    pass: &LayoutPass<'_>,
    containing_block: Node,
    containing_block_has_definite_block_size: impl FnOnce() -> bool,
    basis_beyond_it_is_definite: bool,
) -> bool {
    let facts = NodeFacts::new(pass, containing_block);
    if !facts.is_anonymous() || facts.is_table_cell() {
        return containing_block_has_definite_block_size();
    }
    basis_beyond_it_is_definite
}

/// Lays the document out from its viewport over the arena and layout scratch of `state`:
/// propagates the root and body styles the viewport takes over, syncs enrolled content, then
/// computes and commits fragments. Answers what committing them owes the host; what the
/// propagated styles owe the shells goes into `work`.
pub(crate) fn lay_out_root(
    state: &mut super::ArenaHandle,
    work: &super::tree_mutation::OwedHostWork,
    root: NodeSlotId,
    stage: LayoutStageFacts,
    should_collect_devtools_layout_data: bool,
    measures_content_inline_size: bool,
) -> commit::CommitNotifications {
    assert!(!root.is_invalid());
    // The style rewrites enroll the affected boxes' text children for content sync, so the sync
    // follows them, and both precede the pass, which caches decoded style.
    let facts = viewport_propagation::viewport_propagation_facts(state.arena());
    viewport_propagation::propagate_root_styles_to_viewport(
        super::tree_mutation::HostCalls(work),
        state.arena_mut(),
        root,
        &facts,
    );
    super::layout_node_arena::sync_enrolled_content_for_layout(state.arena_mut());
    LayoutStageJob {
        kind: LayoutStageKind::Root {
            should_collect_devtools_layout_data,
            document_element_to_measure: measures_content_inline_size.then_some(facts.root_layout_node),
        },
        root,
        stage,
    }
    .run(state)
}

/// Lays out one partial relayout boundary over the arena and layout scratch of `state`, in the
/// containing block the planner found it still has, and commits its fragments. Answers what
/// committing them owes the host. Enrolled content is not synced here: the caller syncs once
/// ahead of a batch of boundaries.
pub(crate) fn lay_out_boundary(
    state: &mut super::ArenaHandle,
    boundary: super::partial_relayout::PlannedBoundary,
    stage: LayoutStageFacts,
) -> commit::CommitNotifications {
    LayoutStageJob {
        kind: LayoutStageKind::Boundary {
            containing_block: boundary.containing_block(),
        },
        root: boundary.root(),
        stage,
    }
    .run(state)
}

/// What every layout stage of a round reads besides the arena: the document's viewport and quirks
/// mode as the round began.
#[derive(Clone, Copy)]
pub(crate) struct LayoutStageFacts {
    pub(crate) viewport_inline_size: CssPixels,
    pub(crate) viewport_block_size: CssPixels,
    pub(crate) document_in_quirks_mode: bool,
    pub(crate) document_in_limited_quirks_mode: bool,
}

/// What a layout stage computes from: the arena and the layout stage's scratch, borrowed for the
/// pass, and the facts of the round. It holds no main thread token, so nothing the stage calls can
/// reach the rest of the host.
#[derive(Clone, Copy)]
struct LayoutStageInput<'a> {
    arena: &'a LayoutNodeArena,
    scratch: &'a super::run_state::LayoutScratch,
    root: NodeSlotId,
    stage: LayoutStageFacts,
}

/// The fragments a layout stage computed, which its commit consumes, and what the stage found out for the host.
struct LayoutStageOutput {
    fragments: fragment_tree::CompletedPassFragments,
    host_findings: super::run_state::HostFindings,
    /// The max-content inline size of the document's content, if the stage was asked to measure it.
    max_content_inline_size: Option<CssPixels>,
}

/// One layout stage: computes the fragments of the whole document from its viewport, or of one
/// partial relayout boundary in the containing block the planner found it still has.
struct LayoutStageJob {
    kind: LayoutStageKind,
    root: NodeSlotId,
    stage: LayoutStageFacts,
}

#[derive(Clone, Copy)]
enum LayoutStageKind {
    Root {
        should_collect_devtools_layout_data: bool,
        /// The box of the document element, or the invalid slot if it has none, where the stage measures the inline
        /// size of the document's content, as for a page that is as big as its content.
        document_element_to_measure: Option<NodeSlotId>,
    },
    Boundary {
        containing_block: NodeSlotId,
    },
}

impl LayoutStageJob {
    /// Runs the stage over the arena and layout scratch of `state`, commits the fragments it
    /// computed, and settles the arena-local bookkeeping every stage owes its caller: cache
    /// maintenance, and the reset of the update flags the committed subtree satisfied. Answers what
    /// committing them owes the host.
    fn run(self, state: &mut super::ArenaHandle) -> commit::CommitNotifications {
        let Self { kind, root, stage } = self;
        prepare_layout_stage(state, kind);
        let input = LayoutStageInput {
            arena: state.arena(),
            scratch: state.layout_scratch(),
            root,
            stage,
        };
        let mut content_inline_size = None;
        let output = match kind {
            LayoutStageKind::Root {
                should_collect_devtools_layout_data,
                document_element_to_measure,
            } => {
                let output = compute_root_layout(
                    input,
                    should_collect_devtools_layout_data,
                    document_element_to_measure.is_some(),
                );
                content_inline_size = document_element_to_measure
                    .map(|document_element| measure_content_inline_size(input, &output, document_element));
                output
            }
            LayoutStageKind::Boundary { containing_block } => compute_subtree_layout_fragments(input, containing_block),
        };
        let mut notifications = commit::commit_replacing(root, state.arena_mut(), &output.fragments);
        let super::run_state::HostFindings {
            messages,
            document_svg_root_natural_size,
            container_length_reads,
        } = output.host_findings;
        if let Some((root_box, natural_size)) = document_svg_root_natural_size {
            state
                .arena_mut()
                .note_document_svg_root_natural_size(root_box, natural_size);
        }
        state
            .arena_mut()
            .note_container_bases_read_by_committed_layout(container_length_reads);
        notifications.prepend_layout_messages(messages);
        if matches!(kind, LayoutStageKind::Root { .. }) {
            state.arena_mut().note_content_inline_size(content_inline_size);
        }
        let (arena, scratch) = state.arena_mut_and_layout_scratch();
        scratch.layout_trace.hand_back_to(&mut arena.layout_trace);
        scratch.end_layout_pass(arena);
        arena.reset_layout_update_flags_in_subtree(root);
        arena.leave_active_layout_pass();
        arena.mark_container_length_readers_whose_bases_moved_for_layout();
        match kind {
            // NB: The full pass covered every subtree the last build rebuilt.
            LayoutStageKind::Root { .. } => arena.clear_pending_rebuilt_subtree_roots(),
            LayoutStageKind::Boundary { .. } => {
                // SVG content boxes would need layout instead of an overflow update.
                debug_assert!(!node_facts::kind_is_svg_box(arena.data(root).kind.get()));
                arena.request_fragment_overflow_recalculation_of_containing_block(root);
            }
        }
        notifications
    }
}

/// The full layout stage: computes the fragments of the document from its viewport, without the
/// host.
fn compute_root_layout(
    input: LayoutStageInput<'_>,
    should_collect_devtools_layout_data: bool,
    measures_max_content_inline_size: bool,
) -> LayoutStageOutput {
    let LayoutStageInput {
        arena,
        scratch,
        root,
        stage,
    } = input;
    let host_findings_outside_runs = super::run_state::HostFindingsSink::default();
    let mut pass = LayoutPass::new(arena, scratch, &host_findings_outside_runs, stage);
    if !should_collect_devtools_layout_data {
        pass = pass.forking_runs();
    }
    let viewport_inline_size = stage.viewport_inline_size;
    let viewport_block_size = stage.viewport_block_size;

    let root_constraints = ContainingBlockConstraints {
        percentage_basis_inline_size: Some(viewport_inline_size),
        percentage_basis_block_size: Some(viewport_block_size),
        ..ContainingBlockConstraints::default()
    };
    RunState::with_root_building_fragments(
        pass,
        root,
        Node::INVALID,
        None,
        Some(fragment_tree::RunFragmentBuilder::new_entry_accumulator(&pass, root)),
        |entry_run_state, pass| {
            let _trace = scratch.layout_trace.pass(None);
            let entry_fragments = entry_run_state
                .fragments()
                .expect("an entry pass accumulates fragments");
            let entry_run = FormattingContextRun::new(
                entry_run_state,
                root,
                pass,
                RunMode::Commit {
                    devtools: should_collect_devtools_layout_data,
                },
                false,
                None,
            );

            let first_child = pass.first_child(root);
            let root_for_layout = if !first_child.is_invalid() && NodeFacts::new(&pass, first_child).is_svg_svg_box() {
                let mut viewport_cells = used_values::cells_before_sizing(&pass, root, root_constraints);
                viewport_cells.set_content_inline_size(viewport_inline_size);
                viewport_cells.set_content_block_size(viewport_block_size);
                place_child(
                    &entry_run,
                    root,
                    PlacedChild::new(fragment_tree::FragmentGeometry {
                        cells: viewport_cells,
                        line_data: None,
                    }),
                    FfiCssPixelPoint::default(),
                    None,
                    None,
                );
                first_child
            } else {
                root
            };
            let mut root_cells = used_values::cells_before_sizing(&pass, root_for_layout, root_constraints);
            root_cells.set_content_inline_size(viewport_inline_size);
            root_cells.set_content_block_size(viewport_block_size);
            root_cells.has_definite_block_size = true;
            if root_for_layout != root {
                svg_formatting_context::size_document_element_svg_from_its_width_and_height(
                    &pass,
                    root_for_layout,
                    &mut root_cells,
                );
            }
            // NB: The svg element of an SVG document is as wide as its width, or as the viewport if that is not a
            //     length, which is the width that its content asks for.
            let svg_root_inline_size = (root_for_layout != root).then(|| {
                root_cells.content_inline_size
                    + root_cells.padding_left
                    + root_cells.padding_right
                    + root_cells.border_left
                    + root_cells.border_right
                    + root_cells.margin_left
                    + root_cells.margin_right
            });
            let input = LayoutInput::new(
                AvailableSpace {
                    inline_size: AvailableSize::definite(viewport_inline_size),
                    block_size: AvailableSize::definite(viewport_block_size),
                },
                ContainingBlockConstraints::default(),
                ParticipationInParentFormattingContext::Root,
            );
            let request = RunRequest::new(
                &pass,
                root_for_layout,
                independent_formatting_context_type(root_for_layout, &pass),
                input,
                root_cells,
                RunCaller::Parent {
                    collects_fragments: true,
                },
                should_collect_devtools_layout_data,
            );
            let root_layout = run_formatting_context(pass, request, RunSideInputs::default());
            place_child(
                &entry_run,
                root_for_layout,
                root_layout.placed_child(),
                FfiCssPixelPoint::default(),
                None,
                root_layout.into_fragment_arrival(&entry_run),
            );
            // NB: The content's max-content inline size does not depend on the viewport's, so a page that is as big as
            //     its content is measured in whatever viewport it has now. An SVG document is as wide as its svg
            //     element.
            let max_content_inline_size = measures_max_content_inline_size.then(|| {
                svg_root_inline_size.unwrap_or_else(|| {
                    sizing_context::SizingContext::new(entry_run_state, pass)
                        .calculate_max_content_inline_size(sizing_context::SizedBox::unheld(root), root_constraints)
                })
            });
            let mut output = finish_entry_pass(
                entry_run_state,
                entry_fragments,
                &pass,
                &host_findings_outside_runs,
                should_collect_devtools_layout_data,
            );
            output.max_content_inline_size = max_content_inline_size;
            output
        },
    )
}

/// The inline size that the content of the document asks for, which does not depend on the viewport that `output` lays it
/// out in: the max-content inline size of the content, widened to where its absolutely positioned boxes show in a
/// viewport of that size.
fn measure_content_inline_size(
    input: LayoutStageInput<'_>,
    output: &LayoutStageOutput,
    document_element: NodeSlotId,
) -> CssPixels {
    let max_content_inline_size = output
        .max_content_inline_size
        .expect("the stage measured the max-content inline size");
    if document_element.is_invalid() {
        return max_content_inline_size;
    }
    let widened_to_positioned_boxes = |fragments| {
        content_inline_size::right_edge_of_positioned_boxes(input.arena, fragments, document_element, input.root)
            .max(max_content_inline_size)
    };
    let size = widened_to_positioned_boxes(&output.fragments);
    if size == max_content_inline_size || input.stage.viewport_inline_size <= max_content_inline_size {
        return size;
    }
    // In a viewport that is wider than the content, a box placed from the right is further right than the content needs it
    // to be. A page that took the size that this gives would move the box, and ask for a little less each time. So the
    // boxes are measured in a layout of their own, which is not committed.
    let stage = LayoutStageFacts {
        viewport_inline_size: max_content_inline_size,
        ..input.stage
    };
    let output = compute_root_layout(LayoutStageInput { stage, ..input }, false, false);
    widened_to_positioned_boxes(&output.fragments)
}

/// Brings the arena up to date for a stage before the stage borrows it: a root stage covers whatever kept pending
/// updates from a partial relayout, and the stage's memos take the arena's memo invalidations.
fn prepare_layout_stage(state: &mut super::ArenaHandle, kind: LayoutStageKind) {
    let (arena, scratch) = state.arena_mut_and_layout_scratch();
    if matches!(kind, LayoutStageKind::Root { .. }) {
        arena.clear_partial_relayout_escape();
    }
    arena.mark_container_length_readers_whose_bases_moved_for_layout();
    scratch.apply_memo_invalidations(arena);
    scratch.layout_trace.take_over_from(&mut arena.layout_trace);
    arena.begin_active_layout_pass();
}

fn finish_entry_pass(
    entry_run_state: &RunState,
    entry_fragments: &fragment_tree::RunFragmentBuilder,
    pass: &LayoutPass<'_>,
    host_findings_outside_runs: &super::run_state::HostFindingsSink,
    should_collect_devtools_layout_data: bool,
) -> LayoutStageOutput {
    abspos_engine::drain_abspos_with_placed_containing_blocks(
        entry_run_state,
        *pass,
        should_collect_devtools_layout_data,
        entry_fragments,
    );
    let pass_fragments = entry_fragments.take_completed_pass(pass);
    debug_assert!(
        !pass_fragments.roots.is_empty(),
        "an entry pass always produces the entry root's fragment"
    );
    let mut host_findings = host_findings_outside_runs.take();
    if let Some(found_by_entry_run) = entry_run_state.take_host_findings() {
        host_findings.receive(*found_by_entry_run);
    }
    LayoutStageOutput {
        fragments: pass_fragments,
        host_findings,
        max_content_inline_size: None,
    }
}

/// The partial layout stage: computes the fragments of one partial relayout boundary in place,
/// without the host, in the containing block the planner found the boundary still has.
fn compute_subtree_layout_fragments(input: LayoutStageInput<'_>, containing_block: NodeSlotId) -> LayoutStageOutput {
    let LayoutStageInput {
        arena,
        scratch,
        root,
        stage,
    } = input;
    let host_findings_outside_runs = super::run_state::HostFindingsSink::default();
    let pass = LayoutPass::new(arena, scratch, &host_findings_outside_runs, stage).forking_runs();

    // NB: Either way, the boundary root's own geometry lies in the frame of its containing block.
    let pass = if containing_block.is_invalid() {
        pass
    } else {
        pass.in_frame_of(frame_established_by(&pass, containing_block).writing_mode())
    };

    // Abspos boundaries recompute their size and position in their containing block's space.
    // In-flow boundaries keep their committed geometry and lay out only their contents.
    let root_is_absolutely_positioned = NodeFacts::new(&pass, root).is_absolutely_positioned();
    let (entry_root, entry_root_containing_block) = if root_is_absolutely_positioned {
        (containing_block, NodeSlotId::INVALID)
    } else {
        (root, containing_block)
    };
    RunState::with_root_building_fragments(
        pass,
        entry_root,
        entry_root_containing_block,
        None,
        Some(fragment_tree::RunFragmentBuilder::new_entry_accumulator(
            &pass, entry_root,
        )),
        |entry_run_state, pass| {
            let _trace = scratch.layout_trace.pass(Some(root));
            let entry_fragments = entry_run_state
                .fragments()
                .expect("an entry pass accumulates fragments");
            let entry_run = FormattingContextRun::new(
                entry_run_state,
                entry_root,
                pass,
                RunMode::Commit { devtools: false },
                false,
                None,
            );
            if root_is_absolutely_positioned {
                abspos_engine::AbsposEngine::for_run(&entry_run).replay(&entry_run, root);
            } else {
                layout_subtree_with_frozen_root_geometry(&entry_run);
            }
            finish_entry_pass(
                entry_run_state,
                entry_fragments,
                &pass,
                &host_findings_outside_runs,
                false,
            )
        },
    )
}

fn layout_subtree_with_frozen_root_geometry(run: &FormattingContextRun<'_>) {
    let root = run.box_;
    let pass = &run.pass;
    let committed_root_link = pass
        .committed_fragment_link(root)
        .expect("partial relayout root must have committed geometry");
    let root_cells = used_values::RootInputCells::of_committed_fragment_link(&committed_root_link, pass.frame);
    let fragments = run.fragments.expect("partial relayout must build fragments");
    let input = LayoutInput::new(
        AvailableSpace {
            inline_size: AvailableSize::definite(root_cells.content_inline_size),
            block_size: AvailableSize::definite(root_cells.content_block_size),
        },
        // The subtree root has definite sizes in both axes, so boxes
        // below it do not need inherited percentage constraints.
        ContainingBlockConstraints::default(),
        ParticipationInParentFormattingContext::Root,
    );

    let facts = NodeFacts::new(pass, root);
    let fc_type = formatting_context_type_created_by_box(facts)
        .expect("partial relayout root must establish an independent formatting context");
    let request = RunRequest::new(
        pass,
        root,
        fc_type,
        input,
        root_cells,
        RunCaller::Parent {
            collects_fragments: true,
        },
        run.collects_devtools_layout_data(),
    );
    let root_layout = run_formatting_context(*pass, request, RunSideInputs::default());
    assert_eq!(
        sizes_and_box_sides(root_layout.cells()),
        sizes_and_box_sides(root_cells),
        "the run of {root:?} changed the committed geometry of its root"
    );
    let root_geometry = root_layout.placed_child().geometry;
    let root_border_box_size = {
        let metrics = &root_geometry.cells;
        let collapsed = metrics.uses_collapsing_borders_model();
        pass.frame.size_to_physical(
            metrics.border_box_inline_size(collapsed),
            metrics.border_box_block_size(collapsed),
        )
    };
    let fragment_arrival = root_layout.into_fragment_arrival(run);
    let facts_decided_by_parent = run_state::FactsDecidedByParent::of_committed_link(
        &committed_root_link,
        pass.frame,
        fragment_tree::committed_content_size_of(pass, committed_root_link.placement.containing_block),
    );
    let placement = facts_decided_by_parent
        .placement
        .expect("the root of a partial relayout keeps the placement it committed");
    let Some(run_root_fragment) = fragment_arrival else {
        panic!("the root of a partial relayout is laid out by a run of its own");
    };
    fragments.take_in_child_root_at_placement(root, run_root_fragment, pass);
    // The retained offset already includes relative positioning. Publish it directly instead
    // of applying placement adjustments a second time.
    fragments.note_placed_box(
        &run.pass,
        root,
        placement,
        cells_kept_for_contained_abspos(run, root, pass.node_data(root), &root_geometry.cells),
    );
    fragments.build_fragment_for_placed_box(
        pass,
        root,
        None,
        root_geometry,
        facts_decided_by_parent,
        None,
        None,
        placement.content_offset_in_containing_block,
        None,
        FfiCssPixelPoint::default(),
    );
    // Placement lays out a CSS box's clip path, including an outermost svg element's. A frozen root skips placement.
    if (!facts.is_svg_svg_box() || is_outermost_svg_box(pass, root))
        && facts
            .computed_values_view_if_styled()
            .is_some_and(|style| crate::painting::style_queries::references_svg_resource(style.mask()))
    {
        svg_formatting_context::lay_out_css_box_resources(run, root, root_border_box_size);
    }
}

#[cfg(test)]
mod baseline_tests {
    use super::*;
    use crate::css::css_enums::keyword;
    use crate::css::display::FfiDisplay;
    use crate::css::style::layout_style::LayoutScratchStyle;
    use crate::layout::layout_node_arena::LayoutNodeArena;
    use crate::layout::node_data::{NodeConstructionFacts, NodeKind};
    use crate::layout::run_state::LayoutScratch;

    #[test]
    fn block_derivation_preserves_flex_last_baseline() {
        check_block_derivation(keyword::FLEX);
    }

    #[test]
    fn block_derivation_preserves_grid_last_baseline() {
        check_block_derivation(keyword::GRID);
    }

    fn check_block_derivation(display: u16) {
        let mut arena = LayoutNodeArena::new();
        let scratch = LayoutScratch::default();
        let parent_style = LayoutScratchStyle::over_defaults(|style| style.box_mut().display = FfiDisplay::block());
        let child_style = LayoutScratchStyle::over_defaults(|style| {
            style.box_mut().display = FfiDisplay::from_single_keyword(display).unwrap();
        });
        let facts = NodeConstructionFacts {
            kind: NodeKind::BlockContainer,
            is_anonymous: false,
            is_html_input_element: false,
            is_html_html_element: false,
            is_document_element: false,
            is_in_user_agent_shadow_tree: false,
            uses_button_layout: false,
            is_editing_host: false,
            is_body: false,
            dom_paint_facts: 0,
            style_node: 0,
        };
        let parent = arena.allocate(facts);
        let child = arena.allocate(facts);
        arena.set_node_style(parent, 0, Some(parent_style.style()));
        arena.set_node_style(child, 0, Some(child_style.style()));
        arena.insert_child(parent, child, Node::INVALID);
        let host_findings_outside_runs = super::run_state::HostFindingsSink::default();
        let pass = LayoutPass::new(
            &arena,
            &scratch,
            &host_findings_outside_runs,
            LayoutStageFacts {
                viewport_inline_size: CssPixels::from_integer(800),
                viewport_block_size: CssPixels::from_integer(600),
                document_in_quirks_mode: false,
                document_in_limited_quirks_mode: false,
            },
        );
        RunState::with_root(pass, parent, Node::INVALID, None, |_, pass| {
            let child_cells = used_values::RootInputCells::default();
            assert!(child_gives_container_baselines(&pass, parent, child));
            let mut baselines = DerivedBaselines::default();
            baselines.fold_in_later_child(baselines_laid_out_child_gives_container(
                &pass,
                LaidOutChild {
                    node: child,
                    metrics: &child_cells,
                    content_baselines: DerivedBaselines {
                        first: Some(CssPixels::from_integer(10)),
                        last: Some(CssPixels::from_integer(30)),
                        inline_alignment: None,
                        ..Default::default()
                    },
                    content_offset: FfiCssPixelPoint::default(),
                },
            ));
            assert_eq!(baselines.first, Some(CssPixels::from_integer(10)));
            assert_eq!(baselines.last, Some(CssPixels::from_integer(30)));
            assert_eq!(baselines.inline_alignment, Some(CssPixels::from_integer(10)));
        });
        arena
            .free_subtree(parent)
            .destroy_shells_and_invoke_callbacks(&crate::stage::MainThread::for_test());
    }
}

/// Whether `node` is the box of an outermost svg element, one that no SVG content contains.
pub(super) fn is_outermost_svg_box(pass: &LayoutPass<'_>, node: Node) -> bool {
    if pass.node_data(node).kind.get() != NodeKind::SVGSVGBox {
        return false;
    }
    let parent = pass.parent(node);
    parent.is_invalid() || !crate::painting::style_queries::kind_nests_svg_element(pass.node_data(parent).kind.get())
}
