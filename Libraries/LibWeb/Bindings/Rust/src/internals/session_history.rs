/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dump of the session history that the browser process keeps for a navigable.

use core::fmt::Write;

use liburl_rust::url::{BasicParseOptions, basic_parse, percent_decode_bytes};
use serde_json::Value;

use crate::html::navigable::CppNavigable;

/// The entries of the nested history with the ID in the entries, or in those of one of their nested histories.
fn entries_of_nested_history<'a>(entries: &'a [Value], id: &str) -> Option<&'a [Value]> {
    let nested_histories = entries
        .iter()
        .filter_map(|entry| entry["nestedHistories"].as_array())
        .flatten();
    for nested_history in nested_histories {
        let Some(entries) = nested_history["entries"].as_array() else {
            continue;
        };
        if nested_history["id"].as_str() == Some(id) {
            return Some(entries);
        }
        if let Some(entries) = entries_of_nested_history(entries, id) {
            return Some(entries);
        }
    }
    None
}

/// The last segment of the path of a URL, which is all of an opaque path, with its query and its fragment.
fn display_name(url: &str) -> Option<String> {
    let url = basic_parse(url, BasicParseOptions::new())?;
    let file_name = url.path_segments().last().unwrap_or_default();
    let mut display_name = String::from_utf8_lossy(&percent_decode_bytes(file_name.as_bytes())).into_owned();
    if let Some(query) = url.query() {
        display_name.push('?');
        display_name.push_str(query);
    }
    if let Some(fragment) = url.fragment() {
        display_name.push('#');
        display_name.push_str(fragment);
    }
    Some(display_name)
}

/// The entries of the navigable in the session history that the JSON text of the browser process holds, one per line.
pub(super) fn dump(history: &str, navigable: &CppNavigable) -> String {
    let history: Value = serde_json::from_str(history).unwrap_or_default();
    let (Some(mut entries), Some(used_steps)) = (
        history["entries"].as_array().map(Vec::as_slice),
        history["usedSteps"].as_array(),
    ) else {
        return "(invalid UI process session history)".to_owned();
    };
    let current_step = used_steps
        .iter()
        .find(|step| step["current"] == true)
        .and_then(|step| step["step"].as_i64());

    if !navigable.is_top_level_traversable() {
        let id = navigable.id();
        let id = format!("{}:{}", id.namespace_id, id.local_id);
        let Some(nested_entries) = entries_of_nested_history(entries, &id) else {
            return "(no canonical session history entries)".to_owned();
        };
        entries = nested_entries;
    }

    // Output the steps relative to the first one, so that it is stable across test runs.
    let first_step = entries.iter().filter_map(|entry| entry["step"].as_i64()).min();

    let mut dump = String::new();
    for entry in entries {
        let (Some(step), Some(first_step)) = (entry["step"].as_i64(), first_step) else {
            continue;
        };
        let Some(display_name) = entry["url"].as_str().and_then(display_name) else {
            continue;
        };
        let current = if current_step == Some(step) { " (current)" } else { "" };
        writeln!(dump, "  step {} {display_name}{current}", step - first_step).expect("writing to a string succeeds");
    }
    dump
}
