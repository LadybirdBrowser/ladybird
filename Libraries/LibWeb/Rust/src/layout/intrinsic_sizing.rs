/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::geometry::ContentBlockSizeMeasurement;
use super::*;
use ak::character_types::is_ascii_space;

pub(super) struct ContentSizingScope {
    node: Node,
    root_cells: used_values::RootInputCells,
}

impl ContentSizingScope {
    pub(super) fn new(
        pass: &LayoutPass<'_>,
        node: Node,
        constraints: ContainingBlockConstraints,
        block_size: Option<CssPixels>,
    ) -> Self {
        let mut root_cells = used_values::cells_before_sizing(pass, node, constraints);
        // NB: A parent layout can assign a definite block size that is not present in computed style,
        //     such as the stretched cross size of a flex item. Preserve it so descendant percentages
        //     resolve against the same size during intrinsic measurement.
        if let Some(block_size) = block_size {
            root_cells.set_content_block_size(block_size);
            root_cells.has_definite_block_size = true;
        }
        root_cells.has_definite_inline_size = false;
        Self { node, root_cells }
    }

    pub(super) fn root_cells(&self) -> used_values::RootInputCells {
        self.root_cells
    }

    pub(super) fn available_block_size(&self) -> AvailableSize {
        if self.root_cells.has_definite_block_size {
            AvailableSize::definite(self.root_cells.content_block_size)
        } else {
            AvailableSize::Indefinite
        }
    }

    fn measure(
        &self,
        pass: LayoutPass<'_>,
        size_content: impl FnOnce(&FormattingContextRun<'_>) -> sizing_context::ContentSizes,
    ) -> sizing_context::ContentInlineSizes {
        self.enter(pass, |run| {
            let sizes = size_content(run);
            content_inline_sizes_measured_without_layout(&run.sizing(), self.node, sizes)
        })
    }

    fn enter<R>(&self, pass: LayoutPass<'_>, size_content: impl FnOnce(&FormattingContextRun<'_>) -> R) -> R {
        RunState::with_content_inline_sizes_root(
            pass,
            self.node,
            pass.in_flow_containing_block(self.node),
            |state, pass| {
                size_content(&FormattingContextRun::new(
                    state,
                    self.node,
                    pass,
                    formatting_context::RunMode::Measure,
                    false,
                    None,
                ))
            },
        )
    }
}

/// The content inline sizes `sizes` of `node`, measured without laying anything out.
fn content_inline_sizes_measured_without_layout(
    sizing: &sizing_context::SizingContext<'_, '_>,
    node: Node,
    sizes: sizing_context::ContentSizes,
) -> sizing_context::ContentInlineSizes {
    sizing_context::ContentInlineSizes {
        sizes,
        first_line_max_content: FirstLineMaxContent::without_floats(sizes.max),
        dependencies: IntrinsicMeasurementDependencies {
            percentage_block_size: sizing.resolve_percentage_block_size_dependency(node),
            percentage_inline_basis: sizing.measurement_root_observes_percentage_inline_basis(node),
            block_size: false,
        },
    }
}

pub(super) fn content_sizes_of_inline_content(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
) -> sizing_context::ContentInlineSizes {
    let node = scope.node;
    let facts = NodeFacts::new(&pass, node);
    let style = StyleValues::for_node(&pass, node);
    scope.enter(pass, |run| {
        let child_constraints = run
            .sizing()
            .constraints_for_child_context(node, &scope.root_cells(), constraints);
        let sizes = if inline_content_has_no_in_flow_content(&pass, node) {
            let sizing = run.sizing();
            let mut contributions_of_floats = BlockLevelContributions::default();
            contributions_of_floats.place_floats_among_children_of(
                &pass,
                &sizing,
                node,
                scope.available_block_size(),
                child_constraints,
            );
            content_inline_sizes_measured_without_layout(&sizing, node, contributions_of_floats.largest)
        } else {
            let input = LayoutInput::new(
                AvailableSpace {
                    inline_size: AvailableSize::MaxContent,
                    block_size: scope.available_block_size(),
                },
                child_constraints,
                ParticipationInParentFormattingContext::BlockLevel,
            );
            let parent = block_formatting_context::BlockFormattingContext::new(run, scope.root_cells(), None, None);
            let mut context = inline_formatting_context::InlineFormattingContext::new_with_rust_parent(
                run,
                block_formatting_context::BlockContainer::root_of(run, scope.root_cells()),
                input,
                FfiCssPixelPoint::default(),
                run.pass,
                &parent,
            );
            context.content_inline_sizes()
        };
        if !facts.lays_out_in_columns() {
            return sizes;
        }
        let multicol_sizes = multicol_content_sizes(style, sizes.sizes);
        sizing_context::ContentInlineSizes {
            sizes: multicol_sizes,
            first_line_max_content: FirstLineMaxContent::without_floats(multicol_sizes.max),
            ..sizes
        }
    })
}

fn multicol_content_sizes(
    style: StyleValues<'_>,
    largest_contributions: sizing_context::ContentSizes,
) -> sizing_context::ContentSizes {
    sizing_context::ContentSizes {
        min: fragmentation::multicol_intrinsic_inline_size(style, largest_contributions.min, true),
        max: fragmentation::multicol_intrinsic_inline_size(style, largest_contributions.max, false),
    }
}

pub(super) fn floats_to_the_left(style: StyleValues<'_>) -> bool {
    matches!(style.float_(), float::LEFT | float::INLINE_START)
}

pub(super) fn clears_left_floats(clear: u8) -> bool {
    matches!(clear, clear::LEFT | clear::BOTH | clear::INLINE_START)
}

pub(super) fn clears_right_floats(clear: u8) -> bool {
    matches!(clear, clear::RIGHT | clear::BOTH | clear::INLINE_END)
}

#[derive(Clone, Copy, Default)]
struct FloatsBesideNextBlockLevelBox {
    left_inline_size: CssPixels,
    right_inline_size: CssPixels,
}

impl FloatsBesideNextBlockLevelBox {
    fn inline_size(self) -> CssPixels {
        self.left_inline_size + self.right_inline_size
    }

    fn is_empty(self) -> bool {
        self.inline_size() == CssPixels::default()
    }

    fn clear(&mut self, clear: u8) {
        if clears_left_floats(clear) {
            self.left_inline_size = CssPixels::default();
        }
        if clears_right_floats(clear) {
            self.right_inline_size = CssPixels::default();
        }
    }

    fn add(&mut self, floats_to_the_left: bool, margin_box_inline_size: CssPixels) {
        if margin_box_inline_size <= CssPixels::default() {
            return;
        }
        if floats_to_the_left {
            self.left_inline_size += margin_box_inline_size;
        } else {
            self.right_inline_size += margin_box_inline_size;
        }
    }

    fn max_content_of_first_line_beside_them(self, first_line: FirstLineMaxContent) -> CssPixels {
        let mut floats_not_cleared_by_first_line = self;
        floats_not_cleared_by_first_line.clear(first_line.clear_of_first_float);
        first_line.inline_size_of_content
            + self.inline_size().max(
                floats_not_cleared_by_first_line.inline_size()
                    + first_line.inline_size_of_floats_before_first_clearance,
            )
    }

    fn line_insets_of_box_avoiding_them(self, margin_left: CssPixels, margin_right: CssPixels) -> CssPixels {
        let inset = |floats_inline_size: CssPixels, margin: CssPixels| {
            if margin > CssPixels::default() {
                floats_inline_size.max(margin)
            } else {
                floats_inline_size + margin
            }
        };
        inset(self.left_inline_size, margin_left) + inset(self.right_inline_size, margin_right)
    }
}

#[derive(Default)]
struct BlockLevelContributions {
    largest: sizing_context::ContentSizes,
    floats_beside_next_box: FloatsBesideNextBlockLevelBox,
}

impl BlockLevelContributions {
    fn clear_floats(&mut self, clear: u8) {
        if clear == clear::NONE {
            return;
        }
        self.largest.max = self.largest.max.max(self.floats_beside_next_box.inline_size());
        self.floats_beside_next_box.clear(clear);
    }

    fn place_float(&mut self, float_style: StyleValues<'_>, margin_box_contributions: sizing_context::ContentSizes) {
        self.clear_floats(float_style.clear());
        self.floats_beside_next_box
            .add(floats_to_the_left(float_style), margin_box_contributions.max);
        self.largest = self.largest.largest_of(sizing_context::ContentSizes {
            min: margin_box_contributions.min,
            max: self.floats_beside_next_box.inline_size(),
        });
    }

    fn place_floats_among_children_of(
        &mut self,
        pass: &LayoutPass<'_>,
        sizing: &sizing_context::SizingContext<'_, '_>,
        container: Node,
        available_block_size: AvailableSize,
        constraints: ContainingBlockConstraints,
    ) {
        for float in pass
            .children(container)
            .filter(|&child| NodeFacts::new(pass, child).is_floating())
        {
            let margin_box_contributions = sizing
                .outer_inline_contributions(float, available_block_size, constraints)
                .margin_box_contributions();
            self.place_float(StyleValues::for_node(pass, float), margin_box_contributions);
        }
    }

    fn add_in_flow_box(&mut self, contributions: sizing_context::ContentSizes) {
        self.largest = self.largest.largest_of(contributions);
        self.floats_beside_next_box = FloatsBesideNextBlockLevelBox::default();
    }
}

fn is_anonymous_wrapper_of_inline_content(facts: NodeFacts<'_>) -> bool {
    facts.is_anonymous()
        && !facts.is_generated_for_pseudo_element()
        && facts.is_block_container()
        && facts.children_are_inline()
        && !facts.is_table_wrapper()
}

fn text_is_collapsible_whitespace(pass: &LayoutPass<'_>, text_node: Node) -> bool {
    StyleValues::for_node(pass, pass.parent(text_node)).white_space_collapse() == white_space_collapse::COLLAPSE
        && !NodeFacts::new(pass, text_node).produces_line_box_fragment_when_empty()
        && pass
            .text_content(text_node)
            .text
            .iter()
            .all(|&unit| is_ascii_space(unit))
}

fn inline_content_has_no_in_flow_content(pass: &LayoutPass<'_>, block_container: Node) -> bool {
    pass.children(block_container).all(|child| {
        let facts = NodeFacts::new(pass, child);
        if facts.is_text_node() {
            text_is_collapsible_whitespace(pass, child)
        } else {
            facts.is_box() && (facts.is_floating() || facts.is_absolutely_positioned())
        }
    })
}

fn is_anonymous_wrapper_without_in_flow_content(pass: &LayoutPass<'_>, node: Node) -> bool {
    is_anonymous_wrapper_of_inline_content(NodeFacts::new(pass, node))
        && inline_content_has_no_in_flow_content(pass, node)
}

fn measure_outer_inline_contributions_of_children_ahead(
    pass: &LayoutPass<'_>,
    node: Node,
    available_block_size: AvailableSize,
    child_constraints: ContainingBlockConstraints,
) {
    let children = parallel_layout::fork_candidates(pass, pass.children(node), |child| child)
        .into_iter()
        .filter(|&child| {
            let child_facts = NodeFacts::new(pass, child);
            child_facts.is_flow_layout_participant()
                && !child_facts.is_table_wrapper()
                && (block_formatting_context::box_avoids_floats_because_it_establishes_formatting_context(pass, child)
                    || !is_anonymous_wrapper_without_in_flow_content(pass, child))
        })
        .collect();
    sizing_context::measure_ahead(
        pass,
        children,
        |&child| child,
        |sizing, child| {
            sizing.outer_inline_contributions(child, available_block_size, child_constraints);
        },
    );
}

pub(super) fn content_sizes_of_block_container(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
) -> sizing_context::ContentInlineSizes {
    let node = scope.node;
    let facts = NodeFacts::new(&pass, node);
    let style = StyleValues::for_node(&pass, node);
    scope.measure(pass, |run| {
        let sizing = run.sizing();
        let child_constraints = sizing.constraints_for_child_context(node, &scope.root_cells(), constraints);
        let collects_column_spanners = facts.lays_out_in_columns();
        measure_outer_inline_contributions_of_children_ahead(
            &run.pass,
            node,
            scope.available_block_size(),
            child_constraints,
        );
        let mut contributions_of_children = BlockLevelContributions::default();
        let mut largest_column_spanner_contributions = sizing_context::ContentSizes::default();
        for child in pass.children(node) {
            let child_facts = NodeFacts::new(&pass, child);
            if !child_facts.is_flow_layout_participant() {
                continue;
            }
            let child_avoids_floats =
                block_formatting_context::box_avoids_floats_because_it_establishes_formatting_context(&pass, child);
            if !child_avoids_floats && is_anonymous_wrapper_without_in_flow_content(&pass, child) {
                contributions_of_children.place_floats_among_children_of(
                    &pass,
                    &sizing,
                    child,
                    scope.available_block_size(),
                    child_constraints,
                );
                continue;
            }
            // NB: A measuring run holds only its root.
            let sized_child = sizing_context::SizedBox::unheld(child);
            let contributions = if child_facts.is_table_wrapper() {
                sizing.block_level_table_wrapper_outer_inline_contributions(sized_child, child_constraints)
            } else {
                sizing.outer_inline_contributions(child, scope.available_block_size(), child_constraints)
            };
            let margin_box_contributions = contributions.margin_box_contributions();
            if collects_column_spanners && block_formatting_context::is_column_spanner(&pass, child) {
                largest_column_spanner_contributions =
                    largest_column_spanner_contributions.largest_of(margin_box_contributions);
                continue;
            }
            let child_style = StyleValues::for_node(&pass, child);
            if child_facts.is_floating() {
                contributions_of_children.place_float(child_style, margin_box_contributions);
                continue;
            }
            if child_avoids_floats {
                contributions_of_children.clear_floats(child_style.clear());
            }
            let floats = contributions_of_children.floats_beside_next_box;
            let max_content_contribution = if child_avoids_floats {
                let border_box_max_content_inline_size = contributions.border_start
                    + contributions.padding_start
                    + contributions.max_content_inline_size
                    + contributions.padding_end
                    + contributions.border_end;
                border_box_max_content_inline_size
                    + floats.line_insets_of_box_avoiding_them(contributions.margin_start, contributions.margin_end)
            } else if !floats.is_empty() && is_anonymous_wrapper_of_inline_content(child_facts) {
                let first_line_max_content = sizing
                    .content_inline_sizes(sized_child, child_constraints, None)
                    .first_line_max_content;
                margin_box_contributions
                    .max
                    .max(floats.max_content_of_first_line_beside_them(first_line_max_content))
            } else {
                margin_box_contributions.max
            };
            contributions_of_children.add_in_flow_box(sizing_context::ContentSizes {
                min: margin_box_contributions.min,
                max: max_content_contribution,
            });
        }
        if collects_column_spanners {
            multicol_content_sizes(style, contributions_of_children.largest)
                .largest_of(largest_column_spanner_contributions)
        } else {
            contributions_of_children.largest
        }
    })
}

pub(super) fn content_sizes_of_table(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
) -> sizing_context::ContentInlineSizes {
    let node = scope.node;
    let is_table_box = formatting_context::independent_formatting_context_type(node, &pass)
        == formatting_context::FormattingContextType::Table;
    scope.measure(pass, |run| {
        if is_table_box {
            table_formatting_context::TableFormattingContext::new(
                run,
                scope.root_cells(),
                table_formatting_context::AutoTableInlineSize::FillsAvailableInlineSize,
            )
            .content_inline_sizes(LayoutInput::new(
                AvailableSpace {
                    inline_size: AvailableSize::MaxContent,
                    block_size: scope.available_block_size(),
                },
                constraints,
                ParticipationInParentFormattingContext::Root,
            ))
        } else {
            run.sizing()
                .table_wrapper_content_inline_sizes(node, scope.available_block_size(), constraints)
        }
    })
}

pub(super) fn content_sizes_of_flex_container(
    pass: LayoutPass<'_>,
    node: Node,
    constraints: ContainingBlockConstraints,
    block_size: Option<CssPixels>,
) -> sizing_context::ContentInlineSizes {
    let scope = ContentSizingScope::new(&pass, node, constraints, block_size);
    scope.measure(pass, |run| {
        flex_formatting_context::FlexFormattingContext::new(run, scope.root_cells())
            .content_inline_sizes(scope.available_block_size(), constraints)
    })
}

pub(super) fn content_sizes_of_grid_container(
    pass: LayoutPass<'_>,
    node: Node,
    constraints: ContainingBlockConstraints,
    block_size: Option<CssPixels>,
) -> sizing_context::ContentInlineSizes {
    content_sizes_of_container_under_each_inline_size_constraint(
        pass,
        node,
        constraints,
        block_size,
        content_size_named_by_maximum_inline_size(&pass, node),
        |run, root_cells, input, maximum_inline_size_resolved_by_caller| {
            grid_formatting_context::GridFormattingContext::new(run, root_cells, None)
                .content_inline_size(input, maximum_inline_size_resolved_by_caller)
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContentSizeNamedByMaximum {
    MinContent,
    MaxContent,
}

impl ContentSizeNamedByMaximum {
    pub(super) fn available_inline_size(self) -> AvailableSize {
        match self {
            Self::MinContent => AvailableSize::MinContent,
            Self::MaxContent => AvailableSize::MaxContent,
        }
    }
}

pub(super) fn content_size_named_by_maximum_inline_size(
    pass: &LayoutPass<'_>,
    node: Node,
) -> Option<ContentSizeNamedByMaximum> {
    let maximum = StyleValues::for_node(pass, node).max_width();
    if maximum.calc_size().is_some() {
        None
    } else if maximum.is_min_content() {
        Some(ContentSizeNamedByMaximum::MinContent)
    } else if maximum.is_max_content() {
        Some(ContentSizeNamedByMaximum::MaxContent)
    } else {
        None
    }
}

pub(super) fn available_inline_size_under_content_size_named_by_maximum(
    content_size_named_by_maximum_inline_size: Option<ContentSizeNamedByMaximum>,
) -> AvailableSize {
    content_size_named_by_maximum_inline_size.map_or(
        AvailableSize::MaxContent,
        ContentSizeNamedByMaximum::available_inline_size,
    )
}

fn content_sizes_of_container_under_each_inline_size_constraint(
    pass: LayoutPass<'_>,
    node: Node,
    constraints: ContainingBlockConstraints,
    block_size: Option<CssPixels>,
    content_size_named_by_maximum_inline_size: Option<ContentSizeNamedByMaximum>,
    content_inline_size: impl Fn(
        &FormattingContextRun<'_>,
        used_values::RootInputCells,
        LayoutInput,
        Option<CssPixels>,
    ) -> CssPixels,
) -> sizing_context::ContentInlineSizes {
    let content_inline_size_under =
        |available_inline_size: AvailableSize, content_size_named_by_maximum: Option<CssPixels>| {
            let scope = ContentSizingScope::new(&pass, node, constraints, block_size);
            scope.enter(pass, |run| {
                let sizing = run.sizing();
                let input = LayoutInput::new(
                    AvailableSpace {
                        inline_size: available_inline_size,
                        block_size: scope.available_block_size(),
                    },
                    constraints,
                    ParticipationInParentFormattingContext::Root,
                );
                let maximum_inline_size_resolved_by_caller = content_size_named_by_maximum.map(|content_size| {
                    sizing.apply_transferred_limits_to_intrinsic_inline_size(
                        sizing_context::SizedBox::of_own_metrics(node, &scope.root_cells(), run.pass.frame),
                        clamp_to_max_dimension_value(content_size),
                        available_inline_size_under_content_size_named_by_maximum(
                            content_size_named_by_maximum_inline_size,
                        ),
                        constraints,
                    )
                });
                let size = content_inline_size(run, scope.root_cells(), input, maximum_inline_size_resolved_by_caller);
                let dependencies = IntrinsicMeasurementDependencies {
                    percentage_block_size: sizing.resolve_percentage_block_size_dependency(node),
                    percentage_inline_basis: sizing.measurement_root_observes_percentage_inline_basis(node),
                    block_size: false,
                };
                (size, dependencies)
            })
        };
    let ((min, min_content_dependencies), (max, max_content_dependencies)) =
        measure_under_each_inline_size_constraint_named_maximum_first(
            content_size_named_by_maximum_inline_size,
            content_inline_size_under,
            |(size, _)| *size,
        );
    sizing_context::ContentInlineSizes {
        sizes: sizing_context::ContentSizes { min, max },
        first_line_max_content: FirstLineMaxContent::without_floats(max),
        dependencies: min_content_dependencies.union(max_content_dependencies),
    }
}

pub(super) fn measure_under_each_inline_size_constraint_named_maximum_first<Measurement>(
    content_size_named_by_maximum_inline_size: Option<ContentSizeNamedByMaximum>,
    measure_under: impl Fn(AvailableSize, Option<CssPixels>) -> Measurement,
    content_inline_size_of: impl Fn(&Measurement) -> CssPixels,
) -> (Measurement, Measurement) {
    match content_size_named_by_maximum_inline_size {
        Some(ContentSizeNamedByMaximum::MinContent) => {
            let min_content = measure_under(AvailableSize::MinContent, None);
            let max_content = measure_under(AvailableSize::MaxContent, Some(content_inline_size_of(&min_content)));
            (min_content, max_content)
        }
        Some(ContentSizeNamedByMaximum::MaxContent) => {
            let max_content = measure_under(AvailableSize::MaxContent, None);
            let min_content = measure_under(AvailableSize::MinContent, Some(content_inline_size_of(&max_content)));
            (min_content, max_content)
        }
        None => (
            measure_under(AvailableSize::MinContent, None),
            measure_under(AvailableSize::MaxContent, None),
        ),
    }
}

pub(super) fn content_sizes_of_replaced_content(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
) -> sizing_context::ContentInlineSizes {
    let size = match formatting_context::independent_formatting_context_type(scope.node, &pass) {
        formatting_context::FormattingContextType::ReplacedWithChildren => scope.root_cells().content_inline_size,
        _ => CssPixels::default(),
    };
    scope.measure(pass, |_| sizing_context::ContentSizes { min: size, max: size })
}

// https://drafts.csswg.org/css-writing-modes-4/#orthogonal-shrink-to-fit
// "when a child box auto-sized in its block axis establishes an orthogonal flow, the used block size of the child is
//  calculated to fit its content; and this resulting content-based size is used as input to the inline-axis
//  min-content size and max-content size of the parent."
pub(super) fn content_sizes_of_orthogonal_flow(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
) -> sizing_context::ContentInlineSizes {
    let laid_out = lay_out_orthogonal_flow(pass, scope, constraints, None);
    let size = laid_out.result.automatic_content_block_size;
    sizing_context::ContentInlineSizes {
        sizes: sizing_context::ContentSizes { min: size, max: size },
        first_line_max_content: FirstLineMaxContent::without_floats(size),
        dependencies: IntrinsicMeasurementDependencies {
            percentage_block_size: laid_out.result.depends_on_percentage_block_size
                || laid_out.own_style_depends_on_percentage_block_size
                || laid_out.inline_size_is_sized_from_parent_block_size,
            percentage_inline_basis: laid_out.observes_percentage_inline_basis,
            block_size: true,
        },
    }
}

/// The baselines of a box that establishes an orthogonal flow, across its block axis as `pass` sees it, as the box is
/// laid out for its content inline size in `pass`.
// NB: The box is laid out at the block size it ends up with once its preferred, min and max block sizes apply, rather
//     than the automatic one its content lays out to, as placing it does. That size aligns its content in its block
//     axis, and its baselines, measured from the block-start edge of its content box, are turned around within it
//     where that edge lies on its right side.
pub(super) fn baselines_of_orthogonal_flow(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
    content_block_size: CssPixels,
) -> Option<formatting_context::DerivedBaselines> {
    let result = lay_out_orthogonal_flow(pass, scope, constraints, Some(content_block_size)).result;
    let own_frame = formatting_context::frame_established_by(&pass, scope.node);
    formatting_context::orthogonal_flow_baselines(
        result.baselines,
        content_block_size,
        &pass,
        scope.node,
        pass.frame,
        own_frame,
    )
}

/// The layout of a box that establishes an orthogonal flow, in its own frame, that measures its content inline size in
/// its parent's frame, and what that measurement depends on. The box is laid out at its automatic block size, unless
/// it is given one.
struct OrthogonalFlowLayout {
    result: formatting_context::ChildLayoutResult,
    observes_percentage_inline_basis: bool,
    own_style_depends_on_percentage_block_size: bool,
    inline_size_is_sized_from_parent_block_size: bool,
}

fn lay_out_orthogonal_flow(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
    content_block_size: Option<CssPixels>,
) -> OrthogonalFlowLayout {
    let node = scope.node;
    let own_frame = formatting_context::frame_established_by(&pass, node);
    let pass_in_own_frame = pass.in_frame_of(own_frame.writing_mode());
    let constraints_in_own_frame = ContainingBlockConstraints {
        percentage_basis_inline_size: constraints.percentage_basis_block_size,
        percentage_basis_block_size: constraints.percentage_basis_inline_size,
        quirks_mode_percentage_basis_block_size: None,
    };
    let (observes_percentage_inline_basis, own_style_depends_on_percentage_block_size) = scope.enter(pass, |run| {
        let sizing = run.sizing();
        (
            sizing.measurement_root_observes_percentage_inline_basis(node),
            sizing.own_style_depends_on_percentage_block_size(node),
        )
    });
    let available_inline_size_in_own_frame = scope.available_block_size();
    let mut root_cells = scope.root_cells().in_frame(pass.frame, own_frame);
    let inline_size_is_sized_from_parent_block_size = !root_cells.has_definite_inline_size;
    let inline_size = if root_cells.has_definite_inline_size {
        root_cells.content_inline_size
    } else {
        let scope_in_own_frame = ContentSizingScope { node, root_cells };
        scope_in_own_frame.enter(pass_in_own_frame, |run| {
            // NB: A measurement does not resolve the box's padding, which a border-box size or limit takes off.
            let cells = Cell::new(scope_in_own_frame.root_cells());
            run.sizing().resolve_box_model_metrics_against_inline_basis(
                sizing_context::SizedCells::new(node, &cells, run.pass.frame),
                constraints.inline_basis(),
            );
            run.sizing().orthogonal_flow_inline_size(
                sizing_context::SizedBox::of_own_metrics(node, &cells.get(), run.pass.frame),
                AvailableSpace {
                    inline_size: available_inline_size_in_own_frame,
                    block_size: AvailableSize::Indefinite,
                },
                constraints_in_own_frame,
            )
        })
    };
    root_cells.set_content_inline_size(inline_size);
    match content_block_size {
        Some(content_block_size) => {
            root_cells.set_content_block_size(content_block_size);
            root_cells.has_definite_block_size = true;
        }
        None => root_cells.has_definite_block_size = false,
    }
    let mut input = LayoutInput::new(
        AvailableSpace {
            inline_size: AvailableSize::definite(inline_size),
            block_size: content_block_size.map_or(AvailableSize::Indefinite, AvailableSize::definite),
        },
        constraints_in_own_frame,
        ParticipationInParentFormattingContext::Root,
    );
    input.sizing.content_block_size_measurement = (content_block_size.is_none()
        && matches!(
            formatting_context::independent_formatting_context_type(node, &pass_in_own_frame),
            formatting_context::FormattingContextType::Flex | formatting_context::FormattingContextType::Grid
        ))
    .then_some(ContentBlockSizeMeasurement::WithLayout);
    let result =
        formatting_context::lay_out_measurement_root_for_its_result(pass_in_own_frame, node, root_cells, input);
    OrthogonalFlowLayout {
        result,
        observes_percentage_inline_basis,
        own_style_depends_on_percentage_block_size,
        inline_size_is_sized_from_parent_block_size,
    }
}

// https://w3c.github.io/mathml-core/#layout-algorithms
// NB: MathML layout does not break lines, so the min-content and max-content inline sizes of a MathML box are both the
//     inline size its layout gives it.
pub(super) fn content_sizes_of_math(
    pass: LayoutPass<'_>,
    scope: &ContentSizingScope,
    constraints: ContainingBlockConstraints,
) -> sizing_context::ContentInlineSizes {
    let node = scope.node;
    let input = LayoutInput::new(
        AvailableSpace {
            inline_size: AvailableSize::Indefinite,
            block_size: scope.available_block_size(),
        },
        constraints,
        ParticipationInParentFormattingContext::Root,
    );
    let laid_out = formatting_context::run_root_without_parent_fragments(pass, node, scope.root_cells(), input);
    let size = laid_out.root_cells_left_by_run.content_inline_size;
    let observes_percentage_inline_basis = scope.enter(pass, |run| {
        run.sizing().measurement_root_observes_percentage_inline_basis(node)
    });
    sizing_context::ContentInlineSizes {
        sizes: sizing_context::ContentSizes { min: size, max: size },
        first_line_max_content: FirstLineMaxContent::without_floats(size),
        dependencies: IntrinsicMeasurementDependencies {
            percentage_block_size: laid_out.result.depends_on_percentage_block_size,
            percentage_inline_basis: observes_percentage_inline_basis,
            block_size: true,
        },
    }
}
