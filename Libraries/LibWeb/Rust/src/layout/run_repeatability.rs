/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! With LIBWEB_VERIFY_RUN_REPEATABILITY=cold, every layout run that executes is laid out twice. The first layout reads
//! no memoized layout from before it, keeps none after it, and its result is discarded; the second is the run itself.
//! Both have to agree on everything the run hands its parent, which shows that a run depends on nothing but its input
//! and the state of the pass, and that what it reads from memoized layout is what it would have computed.
//!
//! With LIBWEB_VERIFY_UNOBSERVED_BLOCK_SIZE, every run that claims it never observed its own block size or block
//! margins is laid out again the same way, at the other definiteness of that size, with extra space and at other block
//! margins, and has to agree with the run too.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunRepeatabilityVerification {
    Off,
    Cold,
}

fn run_repeatability_verification() -> RunRepeatabilityVerification {
    static VERIFICATION: std::sync::OnceLock<RunRepeatabilityVerification> = std::sync::OnceLock::new();
    *VERIFICATION.get_or_init(|| match std::env::var("LIBWEB_VERIFY_RUN_REPEATABILITY").as_deref() {
        Err(_) => RunRepeatabilityVerification::Off,
        Ok("cold") => RunRepeatabilityVerification::Cold,
        Ok(other) => panic!("LIBWEB_VERIFY_RUN_REPEATABILITY must be cold, not {other:?}"),
    })
}

pub(super) fn verification_is_enabled() -> bool {
    run_repeatability_verification() != RunRepeatabilityVerification::Off
}

/// Lays out a run whose result is discarded through `run`, where the verification is on and no such run is in
/// progress around it already. Nothing it does is traced.
pub(super) fn lay_out_discarded_run(
    pass: &LayoutPass<'_>,
    run: impl for<'discarded> FnOnce(LayoutPass<'discarded>) -> formatting_context::LayoutResult,
) -> Option<formatting_context::LayoutResult> {
    if run_repeatability_verification() == RunRepeatabilityVerification::Off || pass.is_discarded_run() {
        return None;
    }
    Some(pass.lay_out_discarded_run(run))
}

/// Checks that the run of `box_` that produced `used` repeated what the discarded run that produced `discarded` did.
pub(super) fn verify_repeated_run(
    box_: Node,
    discarded: &formatting_context::LayoutResult,
    used: &formatting_context::LayoutResult,
) {
    ComparedLayouts {
        checked: &format!("the run of {box_:?}"),
        reference: "its discarded repetition",
    }
    .verify(box_, used, discarded);
}

fn unobserved_own_block_size_verification_is_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LIBWEB_VERIFY_UNOBSERVED_BLOCK_SIZE").is_some())
}

fn run_is_verified_at_other_block_margins(own_block_size: formatting_context::OwnBlockSizeObservation) -> bool {
    matches!(
        own_block_size,
        formatting_context::OwnBlockSizeObservation::Unobserved
            | formatting_context::OwnBlockSizeObservation::ObservedOnlyByAbsposContainedByRoot
    )
}

fn root_inputs_at_other_own_block_sizes(
    root_cells: used_values::RootInputCells,
    input: LayoutInput,
    own_block_size: formatting_context::OwnBlockSizeObservation,
    automatic_content_block_size: CssPixels,
) -> Vec<(used_values::RootInputCells, LayoutInput)> {
    match own_block_size {
        formatting_context::OwnBlockSizeObservation::Observed => Vec::new(),
        formatting_context::OwnBlockSizeObservation::Unobserved => {
            root_inputs_at_other_unobserved_own_block_sizes(root_cells, input, automatic_content_block_size)
        }
        formatting_context::OwnBlockSizeObservation::ObservedOnlyByAbsposContainedByRoot => {
            root_inputs_at_other_definiteness_leaving_root_with_same_block_size(
                root_cells,
                input,
                automatic_content_block_size,
            )
            .into_iter()
            .collect()
        }
    }
}

fn root_inputs_at_other_unobserved_own_block_sizes(
    root_cells: used_values::RootInputCells,
    input: LayoutInput,
    automatic_content_block_size: CssPixels,
) -> Vec<(used_values::RootInputCells, LayoutInput)> {
    let mut other_definite_own_block_sizes = Vec::new();
    if root_cells.has_definite_block_size {
        other_definite_own_block_sizes.push(None);
    }
    let definite_block_size_with_extra_space_beyond_assigned_and_automatic_sizes =
        root_cells.content_block_size.max(automatic_content_block_size) + CssPixels::from_integer(50);
    if definite_block_size_with_extra_space_beyond_assigned_and_automatic_sizes.raw_value() != i32::MAX {
        other_definite_own_block_sizes.push(Some(
            definite_block_size_with_extra_space_beyond_assigned_and_automatic_sizes,
        ));
    }
    other_definite_own_block_sizes
        .into_iter()
        .map(|definite_own_block_size| {
            let cells = used_values::RootInputCells {
                content_block_size: definite_own_block_size.unwrap_or_default(),
                has_definite_block_size: definite_own_block_size.is_some(),
                ..root_cells
            };
            let mut input = input.clone();
            input.available_space.block_size =
                definite_own_block_size.map_or(AvailableSize::Indefinite, AvailableSize::definite);
            (cells, input)
        })
        .collect()
}

// NB: The absolutely positioned boxes the root contains read the block size the run leaves the root with, so the run is
//     verified only where it leaves the root with the same one: definite where the root adopted its automatic block
//     size, and adopting it where the root was handed that size.
fn root_inputs_at_other_definiteness_leaving_root_with_same_block_size(
    root_cells: used_values::RootInputCells,
    mut input: LayoutInput,
    automatic_content_block_size: CssPixels,
) -> Option<(used_values::RootInputCells, LayoutInput)> {
    let block_size_left = formatting_context::content_block_size_run_leaves_root_whose_cells_its_parent_owns(
        &input,
        root_cells,
        automatic_content_block_size,
    );
    if root_cells.has_definite_block_size {
        if clamp_to_max_dimension_value(automatic_content_block_size.max(CssPixels::default())) != block_size_left {
            return None;
        }
        input.available_space.block_size = AvailableSize::Indefinite;
        input.sizing.content_block_size_after_run = geometry::ContentBlockSizeAfterRun::Automatic;
        let cells = used_values::RootInputCells {
            content_block_size: CssPixels::default(),
            has_definite_block_size: false,
            ..root_cells
        };
        return Some((cells, input));
    }
    input.available_space.block_size = AvailableSize::definite(block_size_left);
    input.sizing.content_block_size_after_run = geometry::ContentBlockSizeAfterRun::HandedOver;
    let cells = used_values::RootInputCells {
        content_block_size: block_size_left,
        has_definite_block_size: true,
        ..root_cells
    };
    Some((cells, input))
}

fn root_cells_at_other_block_margins(
    root_cells: used_values::RootInputCells,
    own_block_size: formatting_context::OwnBlockSizeObservation,
) -> Option<used_values::RootInputCells> {
    run_is_verified_at_other_block_margins(own_block_size).then(|| used_values::RootInputCells {
        margin_top: root_cells.margin_top + CssPixels::from_integer(30),
        margin_bottom: root_cells.margin_bottom - CssPixels::from_integer(20),
        ..root_cells
    })
}

pub(super) fn verify_run_ignores_its_unobserved_own_block_size_and_block_margins(
    pass: &LayoutPass<'_>,
    box_: Node,
    root_cells: used_values::RootInputCells,
    input: &LayoutInput,
    outputs: &formatting_context::LayoutResult,
    lay_out: impl for<'discarded> Fn(
        LayoutPass<'discarded>,
        used_values::RootInputCells,
        LayoutInput,
    ) -> formatting_context::LayoutResult,
) {
    if !unobserved_own_block_size_verification_is_enabled() || pass.is_discarded_run() {
        return;
    }
    let checked = format!("the run of {box_:?}, which never observed its own block size or block margins,");
    let own_block_size = outputs.observed.never_observed.own_block_size;
    let mut reference_inputs = root_inputs_at_other_own_block_sizes(
        root_cells,
        input.clone(),
        own_block_size,
        outputs.outcome.automatic_content_block_size,
    )
    .into_iter()
    .map(|(cells, input)| {
        let reference = if cells.has_definite_block_size {
            format!("its layout at the definite block size {:?}", cells.content_block_size)
        } else {
            "its layout at an indefinite block size".to_owned()
        };
        (cells, input, reference)
    })
    .collect::<Vec<_>>();
    if let Some(cells) = root_cells_at_other_block_margins(root_cells, own_block_size) {
        let reference = format!(
            "its layout at the block margins {:?} and {:?}",
            cells.margin_top, cells.margin_bottom
        );
        reference_inputs.push((cells, input.clone(), reference));
    }
    for (reference_cells, reference_input, reference) in reference_inputs {
        let reference_outputs = pass.lay_out_discarded_run(|pass| lay_out(pass, reference_cells, reference_input));
        ComparedLayouts {
            checked: &checked,
            reference: &reference,
        }
        .verify(box_, outputs, &reference_outputs);
    }
}

struct ComparedLayouts<'a> {
    checked: &'a str,
    reference: &'a str,
}

impl ComparedLayouts<'_> {
    fn verify(
        &self,
        box_: Node,
        checked_outputs: &formatting_context::LayoutResult,
        reference_outputs: &formatting_context::LayoutResult,
    ) {
        let Self { checked, reference } = self;
        assert_eq!(
            checked_outputs.outcome, reference_outputs.outcome,
            "{checked} returned a result {reference} does not"
        );
        // NB: Where the parent owns the root's cells, they are those of the layout's own input.
        let cells_left_by_run = |outputs: &formatting_context::LayoutResult| {
            (!outputs.observed.parent_owns_root_cells).then_some(outputs.cells)
        };
        assert_eq!(
            cells_left_by_run(checked_outputs),
            cells_left_by_run(reference_outputs),
            "{checked} left root cells {reference} does not"
        );
        assert!(
            checked_outputs.line_data().map(|line_data| &**line_data)
                == reference_outputs.line_data().map(|line_data| &**line_data),
            "{checked} left line data {reference} does not"
        );
        assert_eq!(
            checked_outputs.observed, reference_outputs.observed,
            "{checked} claims to have never observed inputs {reference} does not"
        );
        assert!(
            host_findings_match(
                checked_outputs.residue.as_deref().map(|residue| &residue.host_findings),
                reference_outputs
                    .residue
                    .as_deref()
                    .map(|residue| &residue.host_findings)
            ),
            "{checked} found out for the host what {reference} does not"
        );
        let (checked_root, reference_root) = match (&checked_outputs.fragment, &reference_outputs.fragment) {
            (None, None) => return,
            (Some(checked_root), Some(reference_root)) => (checked_root, reference_root),
            _ => panic!("{checked} and {reference} do not both build fragments"),
        };
        assert!(
            checked_root
                .fragment
                .has_payloads_of_same_value_as(&reference_root.fragment),
            "{checked} hands its root's fragment payloads {reference} does not"
        );
        assert!(
            same_elements_in_any_order(
                &checked_root.payloads_past_run().pending_abspos,
                &reference_root.payloads_past_run().pending_abspos
            ) && same_elements_in_any_order(
                &checked_root.payloads_past_run().anchor_candidates,
                &reference_root.payloads_past_run().anchor_candidates
            ) && same_elements_in_any_order(
                &checked_root.payloads_past_run().inline_containing_block_rects,
                &reference_root.payloads_past_run().inline_containing_block_rects
            ) && same_elements_in_any_order(
                &checked_root.payloads_past_run().abspos_containing_block_info,
                &reference_root.payloads_past_run().abspos_containing_block_info
            ),
            "{checked} propagates payloads {reference} does not"
        );
        if let Err(difference) =
            compare_children(box_, &checked_root.fragment.children, &reference_root.fragment.children)
        {
            panic!("{checked} lays out descendants unlike {reference}: {difference}");
        }
    }
}

fn same_elements_in_any_order<T: PartialEq>(left: &[T], right: &[T]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut matched = vec![false; right.len()];
    left.iter().all(|element| {
        let Some(index) = (0..right.len()).find(|&index| !matched[index] && right[index] == *element) else {
            return false;
        };
        matched[index] = true;
        true
    })
}

fn host_findings_match(left: Option<&run_state::HostFindings>, right: Option<&run_state::HostFindings>) -> bool {
    let none = run_state::HostFindings::default();
    let left = left.unwrap_or(&none);
    let right = right.unwrap_or(&none);
    same_elements_in_any_order(&left.messages, &right.messages)
        && same_elements_in_any_order(&left.container_length_reads, &right.container_length_reads)
        && left.document_svg_root_natural_size == right.document_svg_root_natural_size
}

/// Compares the descendant fragments a run produced with those a fresh layout of its root produced.
fn compare_children(
    parent: Node,
    expected: &[fragment_tree::FragmentLink],
    fresh: &[fragment_tree::FragmentLink],
) -> Result<(), String> {
    if expected.len() != fresh.len() {
        return Err(format!(
            "{parent:?} has children {:?} where the fresh layout has {:?}",
            nodes_of(expected),
            nodes_of(fresh)
        ));
    }
    for (index, fresh_link) in fresh.iter().enumerate() {
        let node = fresh_link.fragment.node;
        let expected_link = if expected[index].fragment.node == node {
            &expected[index]
        } else {
            let occurrence = fresh[..index].iter().filter(|link| link.fragment.node == node).count();
            expected
                .iter()
                .filter(|link| link.fragment.node == node)
                .nth(occurrence)
                .ok_or_else(|| {
                    format!(
                        "{parent:?} has children {:?} where the fresh layout has {:?}",
                        nodes_of(expected),
                        nodes_of(fresh)
                    )
                })?
        };
        compare_links(expected_link, fresh_link)?;
    }
    Ok(())
}

fn compare_links(expected: &fragment_tree::FragmentLink, fresh: &fragment_tree::FragmentLink) -> Result<(), String> {
    let node = fresh.fragment.node;
    if !expected.has_same_placement(fresh) {
        return Err(format!(
            "{node:?} is placed at {} where the fresh layout places it at {}",
            describe_placement(expected),
            describe_placement(fresh)
        ));
    }
    compare_fragments(node, &expected.fragment, &fresh.fragment)
}

/// Compares a fragment of `node` and the fragments it holds with those of a fresh layout of the box.
pub(super) fn compare_fragments(
    node: Node,
    expected: &fragment_tree::Fragment,
    fresh: &fragment_tree::Fragment,
) -> Result<(), String> {
    // OPTIMIZATION: A fragment both layouts share is the same.
    if std::ptr::eq(expected, fresh) {
        return Ok(());
    }
    if !expected.has_same_box_properties_comparing_payloads_by_value(fresh) || expected.outer_links != fresh.outer_links
    {
        return Err(format!("{node:?} has box properties unlike the fresh layout"));
    }
    if expected.line_data.as_deref() != fresh.line_data.as_deref() {
        return Err(format!("{node:?} has line data unlike the fresh layout"));
    }
    if expected.scrollable_overflow != fresh.scrollable_overflow {
        return Err(format!(
            "{node:?} has scrollable overflow {:?} where the fresh layout has {:?}",
            expected.scrollable_overflow, fresh.scrollable_overflow
        ));
    }
    compare_children(node, &expected.children, &fresh.children)
}

fn nodes_of(links: &[fragment_tree::FragmentLink]) -> Vec<Node> {
    links.iter().map(|link| link.fragment.node).collect()
}

fn describe_placement(link: &fragment_tree::FragmentLink) -> String {
    format!(
        "offset ({:?}, {:?}) insets ({:?} {:?} {:?} {:?}) line box {:?} in {:?}, abspos inputs {}",
        link.offset.x,
        link.offset.y,
        link.placement.insets().top,
        link.placement.insets().right,
        link.placement.insets().bottom,
        link.placement.insets().left,
        link.placement.containing_line_box_index(),
        link.placement.containing_block,
        if link.placement.abspos_layout_inputs().is_some() {
            "present"
        } else {
            "absent"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(value: i64) -> CssPixels {
        CssPixels::from_integer(value)
    }

    fn item_root_inputs(
        content_block_size: i64,
        has_definite_block_size: bool,
    ) -> (used_values::RootInputCells, LayoutInput) {
        let root_cells = used_values::RootInputCells {
            content_block_size: px(content_block_size),
            has_definite_block_size,
            ..used_values::RootInputCells::default()
        };
        let input = LayoutInput::new(
            AvailableSpace {
                inline_size: AvailableSize::definite(px(300)),
                block_size: if has_definite_block_size {
                    AvailableSize::definite(px(content_block_size))
                } else {
                    AvailableSize::Indefinite
                },
            },
            ContainingBlockConstraints::default(),
            ParticipationInParentFormattingContext::Item,
        );
        (root_cells, input)
    }

    fn own_block_sizes_verified_from(
        (root_cells, input): (used_values::RootInputCells, LayoutInput),
        automatic_content_block_size: i64,
    ) -> Vec<Option<CssPixels>> {
        root_inputs_at_other_own_block_sizes(
            root_cells,
            input,
            formatting_context::OwnBlockSizeObservation::Unobserved,
            px(automatic_content_block_size),
        )
        .into_iter()
        .map(|(cells, input)| {
            assert_eq!(
                cells.has_definite_block_size,
                matches!(input.available_space.block_size, AvailableSize::Definite(_))
            );
            cells.has_definite_block_size.then_some(cells.content_block_size)
        })
        .collect()
    }

    #[test]
    fn an_unobserved_own_block_size_is_verified_at_the_other_definiteness_and_with_extra_space() {
        let (root_cells, input) = item_root_inputs(40, false);
        assert!(
            root_inputs_at_other_own_block_sizes(
                root_cells,
                input,
                formatting_context::OwnBlockSizeObservation::Observed,
                px(40)
            )
            .is_empty()
        );
        assert_eq!(
            own_block_sizes_verified_from(item_root_inputs(40, false), 40),
            [Some(px(90))]
        );
        assert_eq!(
            own_block_sizes_verified_from(item_root_inputs(20, false), 40),
            [Some(px(90))]
        );
        assert_eq!(
            own_block_sizes_verified_from(item_root_inputs(40, true), 40),
            [None, Some(px(90))],
            "a stretched run whose content fills it exactly is also verified where extra space is left"
        );
        let (mut saturated_cells, saturated_input) = item_root_inputs(40, true);
        saturated_cells.content_block_size = CssPixels::from_raw(i32::MAX);
        assert_eq!(
            own_block_sizes_verified_from((saturated_cells, saturated_input), 40),
            [None]
        );
    }

    #[test]
    fn an_own_block_size_observed_only_by_abspos_is_verified_where_the_root_is_left_with_the_same_block_size() {
        let observed_only_by_abspos = formatting_context::OwnBlockSizeObservation::ObservedOnlyByAbsposContainedByRoot;
        let (measured_cells, mut measured_input) = item_root_inputs(0, false);
        measured_input.sizing.content_block_size_after_run = geometry::ContentBlockSizeAfterRun::Automatic;
        let references =
            root_inputs_at_other_own_block_sizes(measured_cells, measured_input, observed_only_by_abspos, px(40));
        let [(cells, input)] = references.as_slice() else {
            panic!("a measured run is verified once, at the block size it adopted");
        };
        assert!(cells.has_definite_block_size);
        assert_eq!(cells.content_block_size, px(40));
        assert_eq!(input.available_space.block_size, AvailableSize::definite(px(40)));
        assert_eq!(
            input.sizing.content_block_size_after_run,
            geometry::ContentBlockSizeAfterRun::HandedOver
        );

        let (stretched_cells, stretched_input) = item_root_inputs(40, true);
        let references = root_inputs_at_other_own_block_sizes(
            stretched_cells,
            stretched_input.clone(),
            observed_only_by_abspos,
            px(40),
        );
        let [(cells, input)] = references.as_slice() else {
            panic!("a run stretched to its automatic block size is verified once, adopting it");
        };
        assert!(!cells.has_definite_block_size);
        assert_eq!(input.available_space.block_size, AvailableSize::Indefinite);
        assert_eq!(
            input.sizing.content_block_size_after_run,
            geometry::ContentBlockSizeAfterRun::Automatic
        );
        assert!(
            root_inputs_at_other_own_block_sizes(stretched_cells, stretched_input, observed_only_by_abspos, px(30))
                .is_empty(),
            "a run stretched past its automatic block size leaves the root with no other block size"
        );
        assert!(root_cells_at_other_block_margins(stretched_cells, observed_only_by_abspos).is_some());
    }

    #[test]
    fn unobserved_block_margins_are_verified_at_other_block_margins_only() {
        let (root_cells, _) = item_root_inputs(40, true);
        assert_eq!(
            root_cells_at_other_block_margins(root_cells, formatting_context::OwnBlockSizeObservation::Observed),
            None
        );
        let cells =
            root_cells_at_other_block_margins(root_cells, formatting_context::OwnBlockSizeObservation::Unobserved)
                .expect("an unobserved own block size is verified at other block margins");
        assert_ne!(cells.margin_top, root_cells.margin_top);
        assert_ne!(cells.margin_bottom, root_cells.margin_bottom);
        assert_eq!(
            used_values::RootInputCells {
                margin_top: root_cells.margin_top,
                margin_bottom: root_cells.margin_bottom,
                ..cells
            },
            root_cells
        );
    }
}
