/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What Internals reports of the accessibility tree of a document, for tests: its node data, and where what the
//! document keeps from one build of the tree to the next differs from computing it again.

use core::fmt::Write;
use std::collections::{HashMap, HashSet};

use ak::Utf16String;

use crate::dom::document::{self, UpdateLayoutReason};
use crate::dom::element::as_element;
use crate::dom::node_directory::{node_from_unique_id, unique_id};
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::push_units;
use crate::html::accessibility_changes::ChangeTracker;
use crate::html::accessibility_data::{
    CHECKED_STATE_CHECKED, CHECKED_STATE_MIXED, CHECKED_STATE_NOT_APPLICABLE, EXPANDED_STATE_EXPANDED,
    EXPANDED_STATE_NOT_APPLICABLE, NodeData, PRESSED_STATE_MIXED, PRESSED_STATE_NOT_APPLICABLE, PRESSED_STATE_PRESSED,
};
use crate::html::accessibility_tree::{self, KeptDataUse, accessible_text, build_tree_change, node_data_of_tree};
use crate::html::accessible_name::TextSources;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The accessibility tree as change_tracking_mismatches() last left it, built up from changes alone.
#[derive(Default)]
pub(crate) struct TrackedTree {
    tracker: ChangeTracker,
    nodes: HashMap<i64, NodeData>,
    last_change_size: String,
}

fn update_layout(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    document::update_layout(main_thread, document, UpdateLayoutReason::InspectAccessibilityTree);
}

fn text_of(string: &Utf16String) -> String {
    String::from_utf16_lossy(&string.to_utf16())
}

fn role_of(node: &NodeData) -> &'static str {
    node.kept.role.unwrap_or_default()
}

/// The accessibility tree of `document`, as JSON.
pub(crate) fn dump_tree(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> Utf16String {
    update_layout(main_thread, document);
    accessibility_tree::tree_as_json(main_thread, document)
}

/// The position where each character of `node` starts, as the node data reports it.
pub(crate) fn character_offsets(main_thread: &mut MayRunScript<'_>, node: NodeRef) -> String {
    let document = node.document();
    update_layout(main_thread, document);
    let id = unique_id(main_thread, node);
    node_data_of_tree(main_thread, document, KeptDataUse::WhileConsumed)
        .iter()
        .find(|data| data.id == id)
        .and_then(|data| data.text_geometry.as_deref())
        .map(|geometry| joined(geometry.character_offsets().map(|(x, y)| format!("{x},{y}"))))
        .unwrap_or_default()
}

fn joined(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join(" ")
}

fn quoted(string: &Utf16String) -> String {
    let mut out = String::from("\"");
    for character in text_of(string).chars() {
        match character {
            '"' | '\\' => out.extend(['\\', character]),
            '\n' => out.push_str("\\n"),
            _ => out.push(character),
        }
    }
    out.push('"');
    out
}

/// The node data of `root` and its subtree, in a form that stays the same from run to run: node IDs become labels in
/// tree order (n0 is `root`), a reference to a node outside the subtree prints as "outside", and only the fields that
/// differ from their defaults print. So a test can compare the data the UI process receives before and after a change.
pub(crate) fn dump_node_data(main_thread: &mut MayRunScript<'_>, root: NodeRef) -> String {
    let document = root.document();
    update_layout(main_thread, document);
    let mut nodes = node_data_of_tree(main_thread, document, KeptDataUse::WhileConsumed);

    // NB: Each node's bounds are relative to its nearest ancestor that has bounds. Nodes come after their parents.
    let mut origins: HashMap<i64, (i32, i32)> = HashMap::with_capacity(nodes.len());
    for node in &mut nodes {
        let mut origin = origins.get(&node.parent_id).copied().unwrap_or_default();
        if node.bounds != Default::default() {
            node.bounds.x += origin.0;
            node.bounds.y += origin.1;
            origin = (node.bounds.x, node.bounds.y);
        }
        origins.insert(node.id, origin);
    }

    let index_by_id: HashMap<i64, usize> = nodes.iter().enumerate().map(|(index, node)| (node.id, index)).collect();
    let Some(&root_index) = index_by_id.get(&unique_id(main_thread, root)) else {
        return "(not in the accessibility tree)".into();
    };

    // Label the subtree's nodes in tree order.
    let mut labels: HashMap<i64, usize> = HashMap::new();
    let mut order: Vec<(usize, usize)> = Vec::new();
    let mut pending = vec![(root_index, 0)];
    while let Some((index, depth)) = pending.pop() {
        let node = &nodes[index];
        if labels.contains_key(&node.id) {
            continue;
        }
        labels.insert(node.id, labels.len());
        order.push((index, depth));
        let children = node.child_ids.iter().rev().filter_map(|id| index_by_id.get(id));
        pending.extend(children.map(|&child| (child, depth + 1)));
    }

    let mut out = String::new();
    for (label, &(index, depth)) in order.iter().enumerate() {
        write_node_data(&mut out, &nodes[index], label, depth, &labels).expect("writing to a string succeeds");
    }
    out
}

fn write_node_data(
    out: &mut String,
    node: &NodeData,
    label: usize,
    depth: usize,
    labels: &HashMap<i64, usize>,
) -> core::fmt::Result {
    let reference = |id: i64| match labels.get(&id) {
        _ if id == -1 => "none".to_string(),
        Some(label) => format!("n{label}"),
        None => "outside".to_string(),
    };
    let references = |ids: &[i64]| joined(ids.iter().map(|&id| reference(id)));
    let tristate = |is_true: bool, is_mixed: bool| match (is_true, is_mixed) {
        (_, true) => "mixed",
        (true, _) => "true",
        _ => "false",
    };

    let kept = &node.kept;
    write!(out, "{:indentation$}n{label} ", "", indentation = depth * 2)?;
    out.push_str(kept.role.filter(|role| !role.is_empty()).unwrap_or("(no role)"));

    let quoted_field = |out: &mut String, name: &str, value: &Utf16String| {
        if !value.is_empty() {
            write!(out, " {name}={}", quoted(value))?;
        }
        Ok(())
    };
    let number_field = |out: &mut String, name: &str, value: i32, default: i32| {
        if value != default {
            write!(out, " {name}={value}")?;
        }
        Ok(())
    };
    let details = kept.details.as_deref().cloned().unwrap_or_default();
    quoted_field(out, "name", &kept.name)?;
    quoted_field(out, "description", &details.description)?;
    quoted_field(out, "value", &details.value)?;
    quoted_field(out, "url", &details.url)?;
    if !details.language.is_empty() {
        write!(out, " language={}", text_of(&details.language))?;
    }
    let bounds = node.bounds;
    write!(
        out,
        " bounds={},{} {}x{}",
        bounds.x, bounds.y, bounds.width, bounds.height
    )?;
    if node.is_focused {
        out.push_str(" focused");
    }
    if kept.is_disabled {
        out.push_str(" disabled");
    }
    number_field(out, "heading_level", kept.heading_level, 0)?;
    number_field(out, "hierarchical_level", kept.hierarchical_level, 0)?;
    if let Some(live) = details.live {
        write!(out, " live={live}")?;
    }
    if details.column_span != 1 || details.row_span != 1 {
        write!(out, " span={}x{}", details.column_span, details.row_span)?;
    }
    number_field(out, "column_index", details.cell_column_index, -1)?;
    number_field(out, "row_index", details.table_row_index, -1)?;
    if details.table_row_count != -1 || details.table_column_count != -1 {
        write!(out, " table={}x{}", details.table_row_count, details.table_column_count)?;
    }
    if details.table_caption_id != -1 {
        write!(out, " caption={}", reference(details.table_caption_id))?;
    }
    quoted_field(out, "summary", &details.table_summary)?;
    if !details.column_header_ids.is_empty() {
        write!(out, " column_headers=[{}]", references(&details.column_header_ids))?;
    }
    if !details.row_header_ids.is_empty() {
        write!(out, " row_headers=[{}]", references(&details.row_header_ids))?;
    }
    quoted_field(out, "keybinding", &details.keybinding)?;
    for (name, value) in [
        ("value_now", details.value_numeric),
        ("value_min", details.value_minimum),
        ("value_max", details.value_maximum),
        ("value_step", details.value_step),
    ] {
        if let Some(value) = value {
            write!(out, " {name}={}", ak::float_format::format_f64(value))?;
        }
    }
    if kept.is_selected {
        out.push_str(" selected");
    }
    for (name, state, not_applicable, is_true, is_mixed) in [
        (
            "checked",
            kept.checked_state,
            CHECKED_STATE_NOT_APPLICABLE,
            kept.checked_state == CHECKED_STATE_CHECKED,
            kept.checked_state == CHECKED_STATE_MIXED,
        ),
        (
            "expanded",
            kept.expanded_state,
            EXPANDED_STATE_NOT_APPLICABLE,
            kept.expanded_state == EXPANDED_STATE_EXPANDED,
            false,
        ),
        (
            "pressed",
            kept.pressed_state,
            PRESSED_STATE_NOT_APPLICABLE,
            kept.pressed_state == PRESSED_STATE_PRESSED,
            kept.pressed_state == PRESSED_STATE_MIXED,
        ),
    ] {
        if state != not_applicable {
            write!(out, " {name}={}", tristate(is_true, is_mixed))?;
        }
    }
    for (name, value) in [
        ("editable", kept.is_editable),
        ("multi_line", kept.is_multi_line),
        ("password", kept.is_password),
        ("read_only", kept.is_read_only),
        ("required", kept.is_required),
        ("invalid", kept.is_invalid),
        ("multi_selectable", kept.is_multi_selectable),
    ] {
        if value {
            write!(out, " {name}")?;
        }
    }
    number_field(out, "caret", node.caret_offset, -1)?;
    if node.selection_start != -1 || node.selection_end != -1 {
        write!(out, " selection={}..{}", node.selection_start, node.selection_end)?;
    }
    if let Some(style) = &kept.text_style {
        if !style.font_family.is_empty() {
            write!(
                out,
                " font={} {} {} {}",
                quoted(&style.font_family),
                text_of(&style.font_size),
                text_of(&style.font_weight),
                style.font_style
            )?;
        }
        write!(out, " color={}", text_of(&style.color))?;
        if !style.background_color.is_empty() {
            write!(out, " background={}", text_of(&style.background_color))?;
        }
        let text_decoration = text_of(&style.text_decoration);
        if text_decoration != "none" {
            write!(out, " decoration={text_decoration}")?;
        }
    }
    if let Some(geometry) = &node.text_geometry {
        let characters = joined(geometry.character_offsets().map(|(x, y)| format!("{x},{y}")));
        if !characters.is_empty() {
            write!(out, " characters={characters}")?;
        }
        let lines = geometry
            .line_break_character_offsets()
            .iter()
            .zip(geometry.line_heights());
        let lines = joined(lines.map(|(offset, height)| format!("{offset}@{height}")));
        if !lines.is_empty() {
            write!(out, " lines={lines}")?;
        }
    }
    out.push('\n');
    Ok(())
}

fn sorted_lines(mut lines: Vec<String>) -> String {
    lines.sort_unstable();
    lines.concat()
}

/// Each name or description that `document` keeps that differs from what computing it again gives.
pub(crate) fn kept_text_mismatches(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> String {
    update_layout(main_thread, document);
    let Some(accessibility) = document.document_core().accessibility().get() else {
        return String::new();
    };
    let mut mismatches = Vec::new();
    for (id, kept) in accessibility.texts() {
        let Some(element) = node_from_unique_id(main_thread, id) else {
            mismatches.push(format!("node {id} is gone, but its text is still cached\n"));
            continue;
        };
        let computed = accessible_text(main_thread, element, &mut TextSources::default());
        if computed == kept {
            continue;
        }
        let id = as_element(main_thread, element)
            .id()
            .map(|id| format!(" id={}", text_of(&id.to_fly_string().into())));
        mismatches.push(format!(
            "<{}{}>: cached \"{}\" / \"{}\", but computed \"{}\" / \"{}\"\n",
            local_name(main_thread, element),
            id.unwrap_or_default(),
            text_of(&kept.name),
            text_of(&kept.description),
            text_of(&computed.name),
            text_of(&computed.description),
        ));
    }
    sorted_lines(mismatches)
}

fn local_name(main_thread: &MainThread<'_>, element: NodeRef) -> String {
    let mut units = Vec::new();
    push_units(&mut units, as_element(main_thread, element).local_name().units());
    String::from_utf16_lossy(&units)
}

/// Each node whose kept data differs from what computing it again gives.
pub(crate) fn kept_record_mismatches(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> String {
    update_layout(main_thread, document);
    let Some(accessibility) = document.document_core().accessibility().get() else {
        return String::new();
    };
    let mut mismatches = Vec::new();
    for data in node_data_of_tree(main_thread, document, KeptDataUse::Bypassed) {
        let Some(node) = node_from_unique_id(main_thread, data.id) else {
            continue;
        };
        let Some((kept, _)) = accessibility.record(main_thread, node) else {
            continue;
        };
        if kept == data.kept {
            continue;
        }
        let name = if node.is_element() {
            local_name(main_thread, node)
        } else {
            "#text".into()
        };
        mismatches.push(format!(
            "{name} \"{}\" (role {}): the kept data differs from computing it again\n",
            text_of(&data.kept.name),
            role_of(&data),
        ));
    }
    sorted_lines(mismatches)
}

/// Each text node whose kept geometry differs from what computing it again gives.
pub(crate) fn kept_geometry_mismatches(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> String {
    update_layout(main_thread, document);
    if document.document_core().accessibility().get().is_none() {
        return String::new();
    }
    // NB: A build that reuses the kept geometry wherever it's still good, against one that computes all of it again.
    let kept = node_data_of_tree(main_thread, document, KeptDataUse::WhileConsumed);
    let computed = node_data_of_tree(main_thread, document, KeptDataUse::Bypassed);
    let computed_by_id: HashMap<i64, &NodeData> = computed.iter().map(|data| (data.id, data)).collect();
    let mismatches = kept.iter().filter(|data| {
        computed_by_id
            .get(&data.id)
            .is_some_and(|computed| data.bounds != computed.bounds || data.text_geometry != computed.text_geometry)
    });
    sorted_lines(
        mismatches
            .map(|data| {
                format!(
                    "#text \"{}\": the kept geometry differs from computing it again\n",
                    text_of(&data.kept.name)
                )
            })
            .collect(),
    )
}

/// Applies what changed in the accessibility tree since the last call to the tree as it stood then, as the UI process
/// does with what WebContent sends it, and answers where the result differs from the whole tree built again.
pub(crate) fn change_tracking_mismatches(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> String {
    update_layout(main_thread, document);
    let mut tracked = document
        .document_core()
        .accessibility()
        .ensure()
        .tracked_tree_for_tests
        .borrow_mut();
    let TrackedTree {
        tracker,
        nodes,
        last_change_size,
    } = &mut **tracked.get_or_insert_default();

    let mut changed = Vec::new();
    let change = build_tree_change(main_thread, document, tracker, false, &mut |data| changed.push(data));
    *last_change_size = if change.is_whole_tree {
        nodes.clear();
        format!("whole tree of {} nodes", changed.len())
    } else {
        format!("{} nodes changed, {} removed", changed.len(), change.removed_ids.len())
    };
    for id in &change.removed_ids {
        nodes.remove(id);
    }
    nodes.extend(changed.into_iter().map(|data| (data.id, data)));

    let mut mismatches = String::new();
    let mut note = |data: &NodeData, difference: &str| {
        let name = text_of(&data.kept.name);
        writeln!(mismatches, "{} \"{name}\": {difference}", role_of(data)).expect("writing to a string succeeds");
    };
    let mut built_ids = HashSet::new();
    for data in node_data_of_tree(main_thread, document, KeptDataUse::WhileConsumed) {
        built_ids.insert(data.id);
        match nodes.get(&data.id) {
            None => note(&data, "missing from the tree built from changes"),
            Some(tracked) if *tracked != data => note(&data, "differs in the tree built from changes"),
            Some(_) => {}
        }
    }
    for data in nodes.values().filter(|data| !built_ids.contains(&data.id)) {
        note(data, "still in the tree built from changes");
    }
    mismatches
}

/// The size of the change that the last call of change_tracking_mismatches() applied.
pub(crate) fn last_change_size(document: NodeRef) -> String {
    document
        .document_core()
        .accessibility()
        .get()
        .and_then(|accessibility| {
            Some(
                accessibility
                    .tracked_tree_for_tests
                    .borrow()
                    .as_ref()?
                    .last_change_size
                    .clone(),
            )
        })
        .unwrap_or_default()
}
