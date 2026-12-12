/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::computed_values::{BoxValues, MiscLayoutValues};
use crate::css::table_group_builder::group_index;

fn engine_with_containers() -> (StyleEngine, [StyleNodeID; 3]) {
    let mut engine = StyleEngine::new();
    let mut raw = [0; 3];
    engine.allocate_style_nodes(&mut raw);
    let nodes = raw.map(|raw| StyleNodeID::from_raw(raw).unwrap());
    for (index, node) in nodes.iter().copied().enumerate() {
        let parent = index.checked_sub(1).map(|index| nodes[index]);
        engine.record_tree_delta(
            node,
            None,
            Some(TreeRelations {
                parent,
                ..TreeRelations::detached(TreeScopeID::DOCUMENT)
            }),
        );
    }
    super::tests::discard_transaction(&mut engine);
    assert_eq!(engine.projection.flat_tree_parent(nodes[1]), Some(nodes[0]));
    assert_eq!(engine.projection.flat_tree_parent(nodes[2]), Some(nodes[1]));
    publish_box(
        &mut engine,
        nodes[0],
        bridge::ElementBoxKind::FromDisplay,
        crate::css::display::FfiDisplay::block(),
        crate::css::css_enums::appearance::AUTO,
    );
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::FromDisplay,
        crate::css::display::FfiDisplay::block(),
        crate::css::css_enums::appearance::AUTO,
    );
    set_width(&mut engine, nodes[0], 500);
    set_width(&mut engine, nodes[1], 200);
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    (engine, nodes)
}

fn publish_box(
    engine: &mut StyleEngine,
    node: StyleNodeID,
    kind: bridge::ElementBoxKind,
    display: crate::css::display::FfiDisplay,
    appearance: u8,
) -> u64 {
    publish_box_with_types(engine, node, kind, display, appearance, (false, true, false))
}

fn publish_box_with_types(
    engine: &mut StyleEngine,
    node: StyleNodeID,
    kind: bridge::ElementBoxKind,
    display: crate::css::display::FfiDisplay,
    appearance: u8,
    types: (bool, bool, bool),
) -> u64 {
    engine.set_element_box_kind(node, kind);
    let mut payloads = engine.default_groups().groups().clone();
    // SAFETY: The groups at these indices hold the named payload types.
    unsafe {
        payloads.write_group::<BoxValues>(group_index::BOX, |box_values| {
            box_values.display = display;
            box_values.is_size_container = types.0;
            box_values.is_inline_size_container = types.1;
            box_values.is_scroll_state_container = types.2;
        });
        payloads.write_group::<MiscLayoutValues>(group_index::MISC_LAYOUT, |misc| misc.appearance = appearance);
    }
    let record = engine
        .install_test_record(
            computed::ComputedStyleTarget::new(node, u8::MAX),
            None,
            Some(&payloads),
            0,
        )
        .raw();
    let held = engine.computed_group_sets.host_record(record).cloned();
    engine.set_held_style_record(node, held);
    record
}

fn set_width(engine: &mut StyleEngine, node: StyleNodeID, width: i32) {
    engine.apply_layout_style_snapshot_commit(&[crate::layout::style_snapshot::CommittedGeometry {
        node,
        content_width_raw: crate::css::css_pixels::CssPixels::from_integer(i64::from(width)).raw_value(),
        content_height_raw: 0,
        has_committed_box: true,
    }]);
}

#[test]
fn direct_pseudo_origin() {
    let (engine, nodes) = engine_with_containers();
    let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
    engine.container_unit_bases(nodes[1], true).apply_to(&mut length);
    assert_eq!(length.container_width_basis, 200.0);
}

#[test]
fn box_kind_row_refresh() {
    let (mut engine, nodes) = engine_with_containers();
    let node = nodes[1];
    let record = publish_box(
        &mut engine,
        node,
        bridge::ElementBoxKind::Image,
        crate::css::display::FfiDisplay::inline(),
        crate::css::css_enums::appearance::AUTO,
    );
    assert!(engine.container_query_inputs(node).unwrap().size_queries_available);
    engine.set_element_box_kind(node, bridge::ElementBoxKind::FromDisplay);
    assert!(!engine.container_query_inputs(node).unwrap().size_queries_available);
    assert_eq!(engine.held_style_record(node), Some(record));
    engine.set_element_box_kind(node, bridge::ElementBoxKind::Image);
    assert!(engine.container_query_inputs(node).unwrap().size_queries_available);
}

#[test]
fn native_appearance_eligibility() {
    for kind in [
        bridge::ElementBoxKind::InputButton,
        bridge::ElementBoxKind::InputCheckBox,
        bridge::ElementBoxKind::InputRadioButton,
        bridge::ElementBoxKind::InputRange,
        bridge::ElementBoxKind::InputText,
    ] {
        let (mut engine, nodes) = engine_with_containers();
        engine.set_element_construction_facts(nodes[1], bridge::element_construction_fact::IS_HTML_INPUT_ELEMENT);
        publish_box(
            &mut engine,
            nodes[1],
            kind,
            crate::css::display::FfiDisplay::inline(),
            crate::css::css_enums::appearance::AUTO,
        );
        assert!(engine.container_query_inputs(nodes[1]).unwrap().size_queries_available);
        publish_box(
            &mut engine,
            nodes[1],
            kind,
            crate::css::display::FfiDisplay::inline(),
            crate::css::css_enums::appearance::NONE,
        );
        assert!(
            engine.container_query_inputs(nodes[1]).unwrap().size_queries_available,
            "{kind:?}"
        );
    }
}

#[test]
fn native_appearance_atomic_controls() {
    let (mut engine, nodes) = engine_with_containers();
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::InputButton,
        crate::css::display::FfiDisplay::from_single_keyword(crate::css::css_enums::keyword::INLINE_BLOCK).unwrap(),
        crate::css::css_enums::appearance::NONE,
    );
    assert!(engine.container_query_inputs(nodes[1]).unwrap().size_queries_available);
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::Image,
        crate::css::display::FfiDisplay::inline(),
        crate::css::css_enums::appearance::NONE,
    );
    assert!(engine.container_query_inputs(nodes[1]).unwrap().size_queries_available);
}

#[test]
fn removing_a_size_query_dependent_discards_its_starting_style_recheck() {
    let (mut engine, [_, container, target]) = engine_with_containers();
    engine.document_style_computation_inputs.has_starting_style_rules = true;
    engine.set_element_size_container_query_facts(container, true, false);
    engine.set_element_size_container_query_facts(target, false, true);
    engine.record_size_container_query_dependents(container);
    assert!(
        engine
            .size_container_queries
            .invalidated_starting_styles
            .contains(&target)
    );

    let relations = TreeRelations {
        parent: Some(container),
        ..TreeRelations::detached(TreeScopeID::DOCUMENT)
    };
    engine.record_tree_delta(target, Some(relations), None);
    super::tests::discard_transaction(&mut engine);
    assert!(engine.size_container_queries.invalidated_starting_styles.is_empty());
}

#[test]
fn box_kind_change_invalidates_same_size_dependents() {
    let (mut engine, nodes) = engine_with_containers();
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::Image,
        crate::css::display::FfiDisplay::inline(),
        crate::css::css_enums::appearance::AUTO,
    );
    engine.set_element_size_container_query_facts(nodes[1], true, false);
    engine.set_element_size_container_query_facts(nodes[2], false, true);
    engine.set_element_box_kind(nodes[1], bridge::ElementBoxKind::FromDisplay);
    assert!(engine.has_size_containers_needing_evaluation_after_layout());
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    assert!(engine.has_deferred_element_style_input(nodes[2]));
}

#[test]
fn no_box_skips_query_container() {
    for display in [
        crate::css::display::FfiDisplay::block(),
        crate::css::display::FfiDisplay::from_single_keyword(crate::css::css_enums::keyword::INLINE_BLOCK).unwrap(),
    ] {
        let (mut engine, nodes) = engine_with_containers();
        publish_box(
            &mut engine,
            nodes[1],
            bridge::ElementBoxKind::NoBox,
            display,
            crate::css::css_enums::appearance::AUTO,
        );
        engine.apply_layout_style_snapshot_commit(&[crate::layout::style_snapshot::CommittedGeometry {
            node: nodes[1],
            content_width_raw: 0,
            content_height_raw: 0,
            has_committed_box: false,
        }]);
        assert!(!engine.container_query_inputs(nodes[1]).unwrap().size_queries_available);
        let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
        engine.container_unit_bases(nodes[2], false).apply_to(&mut length);
        assert_eq!(length.container_width_basis, 500.0);
    }
}

#[test]
fn newly_eligible_unqueried_container_invalidates_dependents() {
    let (mut engine, nodes) = engine_with_containers();
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::FromDisplay,
        crate::css::display::FfiDisplay::inline(),
        crate::css::css_enums::appearance::AUTO,
    );
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    engine.set_element_size_container_query_facts(nodes[1], false, false);
    engine.set_element_size_container_query_facts(nodes[2], false, true);
    engine.set_element_box_kind(nodes[1], bridge::ElementBoxKind::Image);
    engine.size_query_container_scan_visits(true);
    engine.record_size_container_query_dependents(nodes[1]);
    assert_eq!(engine.size_query_container_scan_visits(true), 0);
    assert!(engine.has_size_containers_needing_evaluation_after_layout());
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    assert!(engine.has_deferred_element_style_input(nodes[2]));
    engine.size_query_container_scan_visits(true);
    engine.record_size_container_query_dependents(nodes[1]);
    assert_eq!(engine.size_query_container_scan_visits(true), 0);
}

#[test]
fn box_kind_no_change_and_no_held_controls() {
    let (mut engine, nodes) = engine_with_containers();
    engine.set_element_box_kind(nodes[1], bridge::ElementBoxKind::FromDisplay);
    assert!(!engine.has_size_containers_needing_evaluation_after_layout());
    engine.set_element_box_kind(nodes[2], bridge::ElementBoxKind::Image);
    assert!(engine.container_query_inputs(nodes[2]).is_none());
    assert!(!engine.has_size_containers_needing_evaluation_after_layout());
}

#[test]
fn input_construction_fact_keeps_generic_boxes_atomic() {
    for appearance in [
        crate::css::css_enums::appearance::AUTO,
        crate::css::css_enums::appearance::NONE,
    ] {
        for kind in [bridge::ElementBoxKind::FromDisplay, bridge::ElementBoxKind::NoBox] {
            let (mut engine, nodes) = engine_with_containers();
            engine.set_element_construction_facts(nodes[1], bridge::element_construction_fact::IS_HTML_INPUT_ELEMENT);
            publish_box(
                &mut engine,
                nodes[1],
                kind,
                crate::css::display::FfiDisplay::inline(),
                appearance,
            );
            assert_eq!(
                engine.container_query_inputs(nodes[1]).unwrap().size_queries_available,
                kind != bridge::ElementBoxKind::NoBox
            );
        }
    }
}

fn assert_scroll_only_publication_does_not_scan(unrelated_dependent: bool) {
    let (mut engine, nodes) = engine_with_containers();
    engine.size_container_queries.forget_availability(nodes[1]);
    engine.set_element_size_container_query_facts(nodes[0], false, unrelated_dependent);
    engine.size_query_container_scan_visits(true);
    publish_box_with_types(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::FromDisplay,
        crate::css::display::FfiDisplay::block(),
        crate::css::css_enums::appearance::AUTO,
        (false, false, true),
    );
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    assert_eq!(
        engine.size_query_container_scan_visits(true),
        0,
        "unrelated dependent: {unrelated_dependent}"
    );
    publish_box_with_types(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::FromDisplay,
        crate::css::display::FfiDisplay::block(),
        crate::css::css_enums::appearance::AUTO,
        (false, false, true),
    );
    assert!(!engine.has_size_containers_needing_evaluation_after_layout());
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    assert_eq!(engine.size_query_container_scan_visits(true), 0);
}

#[test]
fn scroll_only_publication_does_not_scan_size_dependents() {
    assert_scroll_only_publication_does_not_scan(false);
}
#[test]
fn scroll_only_publication_with_unrelated_dependents_does_not_scan() {
    assert_scroll_only_publication_does_not_scan(true);
}

#[test]
fn size_eligibility_without_any_dependents_does_not_walk() {
    let (mut engine, nodes) = engine_with_containers();
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::FromDisplay,
        crate::css::display::FfiDisplay::inline(),
        crate::css::css_enums::appearance::AUTO,
    );
    engine.size_query_container_scan_visits(true);
    engine.evaluate_size_containers_needing_evaluation_after_layout();
    assert_eq!(engine.size_query_container_scan_visits(true), 0);
}

#[test]
fn foreign_object_inline_box_matches_layout_atomicity_and_selection() {
    let (mut engine, nodes) = engine_with_containers();
    let record = publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::SvgForeignObject,
        crate::css::display::FfiDisplay::inline(),
        crate::css::css_enums::appearance::AUTO,
    );
    let payloads = engine.computed_group_sets.style_record_payloads(record).unwrap();
    let values = crate::css::computed_value_views::ComputedValuesView::of(&payloads);
    let kind = crate::layout::node_data::NodeKind::SVGForeignObjectBox;
    let flags = crate::layout::node_facts::construction_flags(kind, false, 0);
    assert!(!crate::layout::node_facts::kind_is_replaced_box(kind));
    assert!(crate::layout::node_facts::node_is_atomic_inline(
        &(kind, flags),
        Some(values)
    ));
    let available = engine.container_query_inputs(nodes[1]).unwrap().size_queries_available;
    let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
    engine.container_unit_bases(nodes[2], false).apply_to(&mut length);
    // https://drafts.csswg.org/css-contain-2/#containment-types
    // NB: Containment does not apply to the boxes SVG lays out, so container units skip the foreignObject.
    assert_eq!((available, length.container_width_basis), (false, 500.0));
}

#[test]
fn eligibility_preserves_display_and_no_box_exclusions() {
    use crate::css::css_enums::keyword;
    for (display, available) in [
        (keyword::BLOCK, true),
        (keyword::NONE, false),
        (keyword::CONTENTS, false),
        (keyword::RUBY, false),
        (keyword::TABLE, false),
        (keyword::TABLE_ROW, false),
    ] {
        let (mut engine, nodes) = engine_with_containers();
        publish_box(
            &mut engine,
            nodes[1],
            bridge::ElementBoxKind::FromDisplay,
            crate::css::display::FfiDisplay::from_single_keyword(display).unwrap(),
            crate::css::css_enums::appearance::AUTO,
        );
        assert_eq!(
            engine.container_query_inputs(nodes[1]).unwrap().size_queries_available,
            available
        );
        let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
        engine.container_unit_bases(nodes[2], false).apply_to(&mut length);
        assert_eq!(length.container_width_basis, if available { 200.0 } else { 500.0 });
    }
    for display in [
        crate::css::display::FfiDisplay::inline(),
        crate::css::display::FfiDisplay::block(),
    ] {
        let (mut engine, nodes) = engine_with_containers();
        publish_box(
            &mut engine,
            nodes[1],
            bridge::ElementBoxKind::NoBox,
            display,
            crate::css::css_enums::appearance::AUTO,
        );
        assert!(!engine.container_query_inputs(nodes[1]).unwrap().size_queries_available);
        let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
        engine.container_unit_bases(nodes[2], false).apply_to(&mut length);
        assert_eq!(length.container_width_basis, 500.0);
    }
    // https://drafts.csswg.org/css-contain-2/#containment-types
    // NB: Containment does not apply to the boxes SVG lays out, so a foreignObject answers no size queries even with a
    //     display that would otherwise allow them.
    let (mut engine, nodes) = engine_with_containers();
    publish_box(
        &mut engine,
        nodes[1],
        bridge::ElementBoxKind::SvgForeignObject,
        crate::css::display::FfiDisplay::block(),
        crate::css::css_enums::appearance::AUTO,
    );
    assert!(!engine.container_query_inputs(nodes[1]).unwrap().size_queries_available);
    let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
    engine.container_unit_bases(nodes[2], false).apply_to(&mut length);
    assert_eq!(length.container_width_basis, 500.0);
}

#[test]
fn other_svg_box_eligibility_keeps_existing_atomic_kinds() {
    use bridge::ElementBoxKind;
    for (kind, available) in [
        (ElementBoxKind::SvgSvg, true),
        (ElementBoxKind::SvgGraphics, false),
        (ElementBoxKind::SvgText, false),
        (ElementBoxKind::SvgTextPath, false),
        (ElementBoxKind::SvgImage, false),
        (ElementBoxKind::SvgGeometry, false),
    ] {
        let (mut engine, nodes) = engine_with_containers();
        publish_box(
            &mut engine,
            nodes[1],
            kind,
            crate::css::display::FfiDisplay::inline(),
            crate::css::css_enums::appearance::AUTO,
        );
        assert_eq!(
            engine.container_query_inputs(nodes[1]).unwrap().size_queries_available,
            available,
            "{kind:?}"
        );
        let mut length = crate::css::style_compute::FfiLengthResolutionContext::default();
        engine.container_unit_bases(nodes[2], false).apply_to(&mut length);
        assert_eq!(length.container_width_basis, if available { 200.0 } else { 500.0 });
    }
}
