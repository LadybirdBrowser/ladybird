/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What changes in the DOM of a page while DevTools shows it.
//!
//! The changes of a document are gathered by the node they are of, and told together, so a page that changes a node many
//! times in a row costs DevTools one message. Each tells the node as it is then, and not what is below it: DevTools asks
//! for the children of the nodes it shows open.

use core::cell::RefCell;

use ak::{Span, Utf16FlyString};
use libcore_rust::core_event_loop::CoreEventLoop;

use super::devtools_tree::{Json, NodeForm, rendering_lays_out, shown_node, write_node};
use super::document::layout_is_up_to_date;
use super::mutation_observers::{MutationRecordFacts, MutationRecordType};
use super::node_directory::{node_from_unique_id, unique_id};
use super::node_ref::{NodeRef, RawNodeRef};
use crate::fast_hash::FastMap;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    // None of these runs script, or updates style or layout.

    /// Tells the client of the page of `document` of changes, a JSON array in UTF-8.
    fn web_page_did_change_dom(document: RawNodeRef, changes: Span<'_, u8>);
}

/// The name of an attribute without its prefix, which a mutation record does not tell.
#[derive(PartialEq, Eq)]
struct AttributeName {
    namespace: Option<Utf16FlyString>,
    local_name: Utf16FlyString,
}

/// The unique IDs of the nodes that joined and left the children of a node.
#[derive(Default)]
struct ChangedChildren {
    added: Vec<i64>,
    removed: Vec<i64>,
}

#[derive(Default)]
struct NodeChanges {
    attributes: Vec<AttributeName>,
    character_data: bool,
    children: Option<ChangedChildren>,
}

/// The changes of a document that DevTools was not told of yet.
#[derive(Default)]
struct DocumentChanges {
    /// The changed nodes by their unique IDs, in the order they first changed. None of them is kept alive.
    nodes: Vec<(i64, NodeChanges)>,
    index_of_node: FastMap<i64, usize>,
    flush_is_scheduled: bool,
}

impl DocumentChanges {
    fn changes_of(&mut self, node: i64) -> &mut NodeChanges {
        let index = *self.index_of_node.entry(node).or_insert_with(|| {
            self.nodes.push((node, NodeChanges::default()));
            self.nodes.len() - 1
        });
        &mut self.nodes[index].1
    }
}

thread_local! {
    /// The changes of each document that has any, by its unique ID.
    static CHANGES: RefCell<FastMap<i64, DocumentChanges>> = RefCell::default();
}

/// Has `change` note a change of `node`, if DevTools shows the tree it is in.
fn note_change(main_thread: &mut MainThread<'_>, node: NodeRef, change: impl FnOnce(&mut NodeChanges)) {
    let document = node.document();
    if !document.document_core().reports_changes_to_devtools() || !node.is_connected() || shown_node(node) != node {
        return;
    }
    let document_id = unique_id(main_thread, document);
    let node_id = unique_id(main_thread, node);
    let schedules_flush = CHANGES.with_borrow_mut(|changes| {
        let changes = changes.entry(document_id).or_default();
        change(changes.changes_of(node_id));
        !core::mem::replace(&mut changes.flush_is_scheduled, true)
    });
    if schedules_flush {
        CoreEventLoop::current().deferred_invoke_local(move || {
            // SAFETY: The event loop runs the invocation on the main thread, while no code holds a borrow of a node.
            let mut main_thread = unsafe { self::main_thread() };
            flush_if_ready(&mut main_thread, document_id);
        });
    }
}

/// Notes the change that a mutation record made of `facts`, `added_nodes` and `removed_nodes` is queued for.
pub(super) fn note_mutation(
    main_thread: &mut MainThread<'_>,
    target: NodeRef,
    facts: &MutationRecordFacts,
    added_nodes: &[NodeRef],
    removed_nodes: &[NodeRef],
) {
    if !target.document_core().reports_changes_to_devtools() {
        return;
    }
    match facts.record_type {
        MutationRecordType::Attributes => {
            // SAFETY: The caller holds the strings of the facts, which are fly strings.
            let fly_string = |raw: usize| unsafe { Utf16FlyString::from_raw_borrowed(raw) };
            let name = AttributeName {
                namespace: (facts.namespace_uri != 0).then(|| fly_string(facts.namespace_uri)),
                local_name: fly_string(facts.name),
            };
            note_change(main_thread, target, |changes| {
                if !changes.attributes.contains(&name) {
                    changes.attributes.push(name);
                }
            });
        }
        MutationRecordType::CharacterData => {
            note_change(main_thread, target, |changes| changes.character_data = true);
        }
        MutationRecordType::ChildList => {
            let mut ids_of =
                |nodes: &[NodeRef]| -> Vec<i64> { nodes.iter().map(|&node| unique_id(main_thread, node)).collect() };
            let (added, removed) = (ids_of(added_nodes), ids_of(removed_nodes));
            note_change(main_thread, target, |changes| {
                let children = changes.children.get_or_insert_default();
                children.added.extend(added);
                children.removed.extend(removed);
            });
        }
    }
}

/// Notes that the children that DevTools shows for `node` changed without a mutation record: it became a shadow host, or
/// the document it contains is another one.
pub(crate) fn note_children_changed(main_thread: &mut MainThread<'_>, node: NodeRef) {
    note_change(main_thread, node, |changes| {
        changes.children.get_or_insert_default();
    });
}

/// Tells DevTools of the changes of the document, unless the next rendering update is to lay it out, after which
/// [`flush`] runs: What is told of a node has the state of its box.
fn flush_if_ready(main_thread: &mut MainThread<'_>, document_id: i64) {
    let Some(document) = node_from_unique_id(main_thread, document_id) else {
        CHANGES.with_borrow_mut(|changes| changes.remove(&document_id));
        return;
    };
    if layout_is_up_to_date(document) || !rendering_lays_out(document) {
        flush(main_thread, document);
        return;
    }
    CHANGES.with_borrow_mut(|changes| {
        if let Some(changes) = changes.get_mut(&document_id) {
            changes.flush_is_scheduled = false;
        }
    });
}

/// Tells DevTools of the changes of `document`, whose layout is up to date if any rendering update brings it up to date.
pub(super) fn flush(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // OPTIMIZATION: This runs with every layout of every document.
    if CHANGES.with_borrow(FastMap::is_empty) {
        return;
    }
    let document_id = unique_id(main_thread, document);
    let Some(changes) = CHANGES.with_borrow_mut(|changes| changes.remove(&document_id)) else {
        return;
    };
    if !document.document_core().reports_changes_to_devtools() {
        return;
    }

    let mut json = Json(String::from("["));
    for (node_id, changes) in changes.nodes {
        // NB: DevTools hears of a node that left the tree from its old parent.
        let Some(node) =
            node_from_unique_id(main_thread, node_id).filter(|node| node.is_connected() && node.document() == document)
        else {
            continue;
        };
        write_changes(main_thread, &mut json, node, &changes);
    }
    json.0.push(']');
    if json.0 != "[]" {
        // SAFETY: The document is live, and the text outlives the call.
        unsafe { web_page_did_change_dom(document, Span::new(json.0.as_bytes())) };
    }
}

fn begin_change(main_thread: &mut MainThread<'_>, json: &mut Json, kind: &str, node: NodeRef) {
    json.next();
    json.0.push('{');
    json.member("type", kind);
    json.key("target");
    write_node(main_thread, json, node, NodeForm::Shallow);
}

fn write_changes(main_thread: &mut MainThread<'_>, json: &mut Json, node: NodeRef, changes: &NodeChanges) {
    for name in &changes.attributes {
        begin_change(main_thread, json, "attributes", node);
        write_attribute(json, node, name);
        json.0.push('}');
    }
    if changes.character_data {
        begin_change(main_thread, json, "characterData", node);
        json.0.push('}');
    }
    if let Some(children) = &changes.children {
        begin_change(main_thread, json, "childList", node);
        // NB: A node can join and leave the children many times before DevTools hears of it.
        for (name, ids, tells_children) in [("added", &children.added, true), ("removed", &children.removed, false)] {
            let mut ids: Vec<i64> = ids
                .iter()
                .copied()
                .filter(|&id| {
                    let is_child =
                        node_from_unique_id(main_thread, id).is_some_and(|child| child.parent() == Some(node));
                    is_child == tells_children
                })
                .collect();
            ids.sort_unstable();
            ids.dedup();
            json.member(name, ids);
        }
        json.0.push('}');
    }
}

fn write_attribute(json: &mut Json, node: NodeRef, name: &AttributeName) {
    let attribute = node
        .element_core()
        .into_iter()
        .flat_map(|core| core.attributes())
        .find(|attribute| {
            attribute.name().local_name().raw_identity() == name.local_name.raw_identity()
                && attribute.name().namespace().map(|namespace| namespace.raw_identity())
                    == name.namespace.as_ref().map(|namespace| namespace.raw_identity())
        });
    match attribute {
        Some(attribute) => {
            json.string_member("name", attribute.name().as_string().units());
            json.string_member("value", attribute.value().units());
        }
        None => {
            json.string_member("name", name.local_name.as_units());
            json.member("value", ());
        }
    }
}
