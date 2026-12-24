/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A dump of the style records the elements of a tree hold, for tests.

use super::bridge::host_record_identity;
use super::fast_hash::FastMap;
use super::pipeline::Record;
use crate::css::computed_values::StyleGroupIndex;
use crate::css::table_group_builder::group_index;
use crate::dom::node_ref::NodeRef;
use crate::dom::render_state_testing::debug_description;
use crate::layout::row_reads::{RowIdentities, RowSnapshot};
use crate::stage::MainThread;
use std::ffi::c_void;
use std::hash::Hash;

/// The names of the groups, by `group_index`.
const GROUP_NAMES: [&str; group_index::COUNT] = [
    "inheritedListTable",
    "inheritedUI",
    "inheritedSVG",
    "inheritedText",
    "font",
    "animation",
    "svgReset",
    "grid",
    "anchor",
    "content",
    "alignment",
    "miscLayout",
    "miscInteraction",
    "effects",
    "mask",
    "textReset",
    "transform",
    "background",
    "border",
    "sizing",
    "surround",
    "box",
];

/// Numbers what the dump names, from one, in the order it comes to them.
struct Numbers<K>(FastMap<K, usize>);

impl<K: Eq + Hash> Numbers<K> {
    fn number(&mut self, key: K) -> usize {
        let next = self.0.len() + 1;
        *self.0.entry(key).or_insert(next)
    }
}

/// Dumps the style records of the elements of a tree, one line for each element.
pub(crate) struct StyleRecordsDump<'a> {
    main_thread: &'a MainThread<'a>,
    /// The rows of the layout of the document, for saying which record the box of each element holds.
    layout: Option<(&'a RowIdentities, &'a RowSnapshot)>,
    names_custom_property_environments: bool,
    names_groups: bool,
    records: Numbers<u64>,
    environments: Numbers<u64>,
    payloads: Numbers<*const c_void>,
    text: Vec<u16>,
}

impl<'a> StyleRecordsDump<'a> {
    pub(crate) fn new(
        main_thread: &'a MainThread<'a>,
        layout: Option<(&'a RowIdentities, &'a RowSnapshot)>,
        names_custom_property_environments: bool,
        names_groups: bool,
    ) -> Self {
        Self {
            main_thread,
            layout,
            names_custom_property_environments,
            names_groups,
            records: Numbers(FastMap::default()),
            environments: Numbers(FastMap::default()),
            payloads: Numbers(FastMap::default()),
            text: Vec::new(),
        }
    }

    pub(crate) fn into_text(self) -> Vec<u16> {
        self.text
    }

    fn push(&mut self, text: &str) {
        self.text.extend(text.encode_utf16());
    }

    /// Dumps the elements of the tree of `root`, and of the shadow trees in it.
    pub(crate) fn dump(&mut self, root: NodeRef) {
        // NB: Each node with its depth, last first.
        let mut pending = vec![(root, 0)];
        while let Some((node, depth)) = pending.pop() {
            let element = node.read(self.main_thread).as_element();
            let child_depth = depth + usize::from(element.is_some());
            let first_of_children = pending.len();
            if element.is_some() {
                self.dump_element(node, depth);
                pending.extend(node.shadow_root().map(|shadow_root| (shadow_root, child_depth)));
            }
            pending.extend(node.children().map(|child| (child, child_depth)));
            pending[first_of_children..].reverse();
        }
    }

    fn dump_element(&mut self, node: NodeRef, depth: usize) {
        let element = node
            .read(self.main_thread)
            .as_element()
            .expect("the node is an element");
        let record = element.installed_style();
        self.push(&"  ".repeat(depth));
        self.text.extend(debug_description(self.main_thread, node));
        match record.map_or(0, host_record_identity) {
            0 => self.push(" no record"),
            identity => {
                let number = self.records.number(identity);
                self.push(&format!(" record {number}"));
                if self.names_custom_property_environments {
                    let number = match record.map_or(0, Record::custom_property_environment) {
                        0 => 0,
                        environment => self.environments.number(environment),
                    };
                    self.push(&format!(" environment {number}"));
                }
            }
        }
        if let Some((identities, rows)) = self.layout {
            let row = node
                .style_node_id()
                .and_then(|style_node| identities.bound_row(style_node))
                .filter(|&row| identities.shell_facts(row).is_some());
            match row.map(|row| rows.style_record(row)) {
                None => self.push(", no box"),
                Some(0) => self.push(", box holds no record"),
                Some(identity) => {
                    let number = self.records.number(identity);
                    self.push(&format!(", box record {number}"));
                }
            }
        }
        if self.names_groups
            && let Some(record) = record
        {
            let parent = node
                .parent()
                .and_then(|parent| parent.read(self.main_thread).as_element()?.installed_style());
            self.dump_groups(record, parent);
        }
        self.push("\n");
    }

    /// Says of each group of `record` whether the record shares it with `parent`, whether it holds the default values,
    /// or else which one it is.
    fn dump_groups(&mut self, record: &Record, parent: Option<&Record>) {
        let groups = record.payloads.pointers();
        let parent_groups = parent.map(|parent| parent.payloads.pointers());
        for (index, name) in GROUP_NAMES.into_iter().enumerate() {
            if parent_groups.is_some_and(|parent_groups| parent_groups[index] == groups[index]) {
                self.push(&format!(" {name}=parent"));
            } else if record.payloads.group(StyleGroupIndex::new(index)).holds_the_defaults() {
                self.push(&format!(" {name}=default"));
            } else {
                let number = self.payloads.number(groups[index]);
                self.push(&format!(" {name}={number}"));
            }
        }
    }
}
