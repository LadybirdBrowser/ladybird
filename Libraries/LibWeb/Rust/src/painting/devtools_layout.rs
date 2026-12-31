/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The grid and flex containers of a document as JSON, for the layout inspector of DevTools.

use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::tree::StyleNodeID;
use crate::dom::cssom_view::forced_read;
use crate::dom::devtools_tree::box_of;
use crate::dom::document::{UpdateLayoutReason, update_layout};
use crate::dom::entry_node::EntryNode;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::html::navigable_container::content_document_of;
use crate::layout::{formatting_context, grid_formatting_context};
use crate::painting::paintable_geometry::{committed_flex_layout_data, committed_grid_layout_data};
use crate::stage::MainThread;
use crate::stage::MayRunScript;

use serde_json::{Value, json};

fn grid_track_type_name(type_: grid_formatting_context::GridTrackType) -> &'static str {
    match type_ {
        grid_formatting_context::GridTrackType::Explicit => "explicit",
        grid_formatting_context::GridTrackType::Implicit => "implicit",
    }
}

fn grid_track_state_name(state: grid_formatting_context::GridTrackState) -> &'static str {
    match state {
        grid_formatting_context::GridTrackState::Static => "static",
        grid_formatting_context::GridTrackState::Repeat => "repeat",
        grid_formatting_context::GridTrackState::Removed => "removed",
    }
}

fn serialize_grid_line(line: &grid_formatting_context::GridLayoutLine) -> Value {
    json!({
        "breadth": line.breadth.to_double(),
        "names": line.names,
        "negativeNumber": line.negative_number,
        "number": line.number,
        "start": line.start.to_double(),
        "type": grid_track_type_name(line.type_),
    })
}

fn serialize_grid_track(track: &grid_formatting_context::GridLayoutTrack) -> Value {
    json!({
        "breadth": track.breadth.to_double(),
        "start": track.start.to_double(),
        "state": grid_track_state_name(track.state),
        "type": grid_track_type_name(track.type_),
    })
}

fn serialize_grid_area(area: &grid_formatting_context::GridLayoutArea) -> Value {
    json!({
        "columnEnd": area.column_end,
        "columnStart": area.column_start,
        "name": area.name,
        "rowEnd": area.row_end,
        "rowStart": area.row_start,
        "type": grid_track_type_name(area.type_),
    })
}

fn serialize_grid_dimension(dimension: &grid_formatting_context::GridLayoutDimension) -> Value {
    json!({
        "lines": dimension.lines.iter().map(serialize_grid_line).collect::<Vec<_>>(),
        "tracks": dimension.tracks.iter().map(serialize_grid_track).collect::<Vec<_>>(),
    })
}

fn serialize_grid_fragment(fragment: &grid_formatting_context::GridLayoutFragment) -> Value {
    json!({
        "areas": fragment.areas.iter().map(serialize_grid_area).collect::<Vec<_>>(),
        "cols": serialize_grid_dimension(&fragment.columns),
        "rows": serialize_grid_dimension(&fragment.rows),
    })
}

fn serialize_grid_layout(data: &grid_formatting_context::GridLayoutData, container_node_id: i64) -> Value {
    json!({
        "containerNodeId": container_node_id,
        "direction": crate::css::css_enums::direction::NAMES[data.direction as usize],
        "gridFragments": data.fragments.iter().map(serialize_grid_fragment).collect::<Vec<_>>(),
        "isSubgrid": data.is_subgrid,
        "writingMode": crate::css::css_enums::writing_mode::NAMES[data.writing_mode as usize],
    })
}

fn flex_layout_growth_state_name(state: formatting_context::FlexLayoutGrowthState) -> &'static str {
    match state {
        formatting_context::FlexLayoutGrowthState::Growing => "growing",
        formatting_context::FlexLayoutGrowthState::Shrinking => "shrinking",
    }
}

fn flex_layout_clamp_state_name(state: formatting_context::FlexLayoutClampState) -> &'static str {
    match state {
        formatting_context::FlexLayoutClampState::Unclamped => "unclamped",
        formatting_context::FlexLayoutClampState::ClampedToMin => "clamped_to_min",
        formatting_context::FlexLayoutClampState::ClampedToMax => "clamped_to_max",
    }
}

fn axis_direction_name(direction: u8) -> &'static str {
    match direction {
        0 => "horizontal-lr",
        1 => "horizontal-rl",
        2 => "vertical-tb",
        3 => "vertical-bt",
        _ => unreachable!("invalid flex axis direction"),
    }
}

fn serialize_flex_layout(
    data: &formatting_context::FlexLayoutData,
    container_node_id: i64,
    mut resolve_node_id: impl FnMut(StyleNodeID) -> Option<i64>,
) -> Value {
    let main_axis_direction = axis_direction_name(data.main_axis_direction);
    let cross_axis_direction = axis_direction_name(data.cross_axis_direction);
    let main_size_property_name = if data.main_axis_direction <= 1 {
        "width"
    } else {
        "height"
    };
    let items = data
        .lines
        .iter()
        .flat_map(|line| line.items.iter().map(move |item| (line, item)))
        .filter_map(|(line, item)| {
            let node_id = resolve_node_id(item.style_node?)?;
            let sizing = json!({
                "clampState": flex_layout_clamp_state_name(item.clamp_state),
                "crossAxisDirection": cross_axis_direction,
                "crossMaxSize": item.cross_max_size.to_double(),
                "crossMinSize": item.cross_min_size.to_double(),
                "lineGrowthState": flex_layout_growth_state_name(line.growth_state),
                "mainAxisDirection": main_axis_direction,
                "mainBaseSize": item.main_base_size.to_double(),
                "mainDeltaSize": item.main_delta_size.to_double(),
                "mainMaxSize": item.main_max_size.to_double(),
                "mainMinSize": item.main_min_size.to_double(),
            });
            let mut properties = serde_json::Map::new();
            properties.insert("flex-basis".into(), item.flex_basis.clone().into());
            properties.insert("flex-grow".into(), item.flex_grow.into());
            properties.insert("flex-shrink".into(), item.flex_shrink.into());
            properties.insert(main_size_property_name.into(), item.main_size_property.clone().into());
            properties.insert(
                format!("min-{main_size_property_name}"),
                item.main_min_size_property.clone().into(),
            );
            properties.insert(
                format!("max-{main_size_property_name}"),
                item.main_max_size_property.clone().into(),
            );
            Some(json!({
                "nodeId": node_id,
                "flexItemSizing": sizing,
                "properties": properties,
                "computedStyle": {
                    "flexGrow": item.flex_grow,
                    "flexShrink": item.flex_shrink,
                },
            }))
        })
        .collect::<Vec<_>>();

    json!({
        "containerNodeId": container_node_id,
        "properties": {
            "align-content": crate::css::css_enums::align_content::NAMES[data.align_content as usize],
            "align-items": crate::css::css_enums::align_items::NAMES[data.align_items as usize],
            "flex-direction": crate::css::css_enums::flex_direction::NAMES[data.flex_direction as usize],
            "flex-wrap": crate::css::css_enums::flex_wrap::NAMES[data.flex_wrap as usize],
            "justify-content": crate::css::css_enums::justify_content::NAMES[data.justify_content as usize],
        },
        "items": items,
    })
}

fn grid_layout_of(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<Value> {
    let document = node.document();
    let (host, row) = box_of(main_thread, &document, node)?;
    let data = host.read_rows(forced_read(), false, |rows| committed_grid_layout_data(rows, row))?;
    Some(serialize_grid_layout(&data, unique_id(main_thread, node)))
}

fn flex_layout_of(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<Value> {
    let document = node.document();
    let (host, row) = box_of(main_thread, &document, node)?;
    let data = host.read_rows(forced_read(), false, |rows| committed_flex_layout_data(rows, row))?;
    let container_node_id = unique_id(main_thread, node);
    // NB: The row that laid a flex item out names it by its style node.
    Some(serialize_flex_layout(&data, container_node_id, |style_node| {
        Some(unique_id(main_thread, node_for_style_node(document, style_node.raw())?))
    }))
}

fn append_grid_layouts(main_thread: &mut MayRunScript<'_>, root: NodeRef, grid_layouts: &mut Vec<Value>) {
    update_layout(main_thread, root.document(), UpdateLayoutReason::Debugging);
    for node in root.inclusive_descendants() {
        grid_layouts.extend(grid_layout_of(main_thread, node));
        if let Some(content_document) = content_document_of(node) {
            append_grid_layouts(main_thread, content_document, grid_layouts);
        }
    }
}

/// The raw word of a reference to the string of `value`, which passes to the caller.
fn into_raw_json(value: Option<Value>) -> usize {
    ak::Utf16String::from_utf8(&value.unwrap_or_default().to_string()).into_raw()
}

/// The array of the grid containers at and below `root`, those in the frames below it included, as JSON.
#[unsafe(no_mangle)]
pub extern "C" fn rust_devtools_inspect_grid_layouts(root: EntryNode<'_>) -> usize {
    let (mut main_thread, root) = root.enter_to_run_script();
    let mut grid_layouts = Vec::new();
    append_grid_layouts(&mut main_thread, root, &mut grid_layouts);
    into_raw_json(Some(grid_layouts.into()))
}

/// The grid container that `node` is, or that is the closest one around it, as JSON, or null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_devtools_inspect_current_grid(node: EntryNode<'_>) -> usize {
    let (mut main_thread, node) = node.enter_to_run_script();
    update_layout(&mut main_thread, node.document(), UpdateLayoutReason::Debugging);
    let mut ancestors = core::iter::successors(Some(node), |node| node.parent_or_shadow_host());
    into_raw_json(ancestors.find_map(|node| grid_layout_of(&mut main_thread, node)))
}

/// The flex container that `node` is, unless `only_look_at_parents`, or that is the closest one around it, as JSON, or
/// null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_devtools_inspect_current_flexbox(node: EntryNode<'_>, only_look_at_parents: bool) -> usize {
    let (mut main_thread, node) = node.enter_to_run_script();
    update_layout(&mut main_thread, node.document(), UpdateLayoutReason::Debugging);
    let mut ancestors =
        core::iter::successors(Some(node), |node| node.parent_or_shadow_host()).skip(usize::from(only_look_at_parents));
    into_raw_json(ancestors.find_map(|node| flex_layout_of(&mut main_thread, node)))
}
