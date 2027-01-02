/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What is alive while a page is written, but that nothing in the file leads to. The page would lose it without a word:
//! a request that runs, an observer, or an object of a class that nobody has thought of yet. So every such cell of
//! LibWeb, every object that is not built in, and every promise that something is still to settle refuses the page,
//! unless it is known here that the loaded page does without it.

use std::collections::{BTreeSet, HashSet};

use libgc_api::walk::{for_each_cell, for_each_edge_of, for_each_explicit_root};
use libjs_rust::api::snapshot::{RealmWriter, collect_garbage_before_writing, header};
use libjs_rust::api::{CellHeader, Gc, Object, Promise, PromiseCapability, PromiseState, Vm};
use libsnapshot_rust::Writer;
use libweb_rust::dom::page_snapshot::saved_node::objects_of_attributes;
use libweb_rust::dom::page_snapshot::{is_in_shadow_tree_of_user_agent, refuse_what_user_agent_does_not_make_again};

use super::{EMBEDDER, PageWriter, name_of_cell, nodes, wrappers};
use crate::bindings::world::on_main_thread;

/// The classes of the browser around the page, which the loaded page has one of its own of. What the page has under way
/// there is unfinished work.
const AROUND_THE_PAGE: &[&str] = &[
    "BrowsingContext",
    "EventLoop",
    "GeolocationCoordinates",
    "HTMLScriptingAgentData",
    "HistoryExecutor",
    "IndexedDBStorage",
    "LocalTraversableNavigable",
    "NavigableScrolling",
    "Page",
    "PageClient",
    "PageState",
    "Pointers",
    "TaskQueue",
    "WebLocksAgentObjects",
    "WindowProxy",
    "WrapperWorld",
];

/// The classes of what belongs to a document, a window or a realm. Their fields, or the fields that they are in, say what
/// becomes of them.
const OF_A_DOCUMENT_OR_A_WINDOW: &[&str] = &[
    "CustomElementRegistry",
    "DOMStringList",
    "DevToolsConsole",
    "DocumentPaintTimingState",
    "FontComputer",
    "FontFaceSet",
    "GlobalScopeObjects",
    "HTMLGlobalTimers",
    "HTMLTimer",
    "HTMLTimerTask",
    "History",
    "Internals",
    "LargestContentfulPaint",
    "Location",
    "MapOfPreloadedResources",
    "Navigation",
    "NavigationActivation",
    "NavigationHistoryEntry",
    "PerformanceNavigationTiming",
    "PerformancePaintTiming",
    "PerformanceResourceTiming",
    "PerformanceTimeline",
    "RealmData",
    "RealmExecutionContext",
    "Selection",
    "SharedResponses",
    "VisibilityStateEntry",
    "WindowEnvironmentSettingsObject",
    "WindowEventTimingState",
    "WindowState",
];

/// The classes of parts that many others have. What holds one decides about it, so it may not be a root that does.
const PARTS_OF_OTHERS: &[&str] = &[
    "CallbackType",
    "ClassicScript",
    "DOMEventListener",
    "Function",
    "HTMLScriptJavaScriptState",
    "PendingSteps",
    "RustEventTarget",
    "Timer",
];

/// The classes of OF_A_DOCUMENT_OR_A_WINDOW that make objects in the realm of the page before script asks for them.
const HAVE_OBJECTS_THAT_SCRIPT_HAS_NOT_SEEN: &[&str] = &["DevToolsConsole", "FontFaceSet"];

/// Frees what no script can reach any more, so that it does not keep the page from being saved.
///
/// # Safety
///
/// No frame on the stack may hold a cell that is not rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_snapshot_collect_garbage() {
    let vm = Vm::of_this_thread();
    let cells = live_cells(vm).into_iter();
    // SAFETY: Guaranteed by the caller.
    unsafe { collect_garbage_before_writing(vm, cells.filter(|&cell| !(EMBEDDER.has_no_class)(cell))) };
}

/// To be called before the writer makes a realm and wrappers of its own.
pub(super) fn live_cells(vm: &Vm) -> Vec<Gc<CellHeader>> {
    let mut cells = Vec::new();
    for_each_cell(vm.heap().handle(), |cell| cells.push(header(cell)));
    cells
}

const PROMISE_TO_SETTLE: &str = "a promise that something is still to settle";

pub(super) fn refuse_what_was_not_met(realm_writer: &RealmWriter<'_>, writer: &mut Writer<'_>) {
    let page = PageWriter::of_realm_writer(realm_writer);
    let heap = page.vm.heap().handle();
    let are_in_shadow_trees_of_user_agent = cells_of_shadow_trees_of_user_agent(page, writer);
    let was_met = |cell: Gc<CellHeader>| writer.place_of(cell.as_non_null().cast()).is_some();

    let (cells_of_libweb, cells_of_language): (Vec<_>, Vec<_>) = page
        .cells_when_writing_began
        .iter()
        .partition(|&&cell| is_of_libweb(cell));
    // NB: The record of a wrapper decides about all that it wraps.
    let have_met_wrappers: HashSet<_> = cells_of_language
        .into_iter()
        .filter(|&cell| was_met(cell))
        .filter_map(|cell| cell.downcast::<Object>().and_then(wrappers::implementation_of))
        .collect();

    let kept_by_nodes_without_an_object = page.kept_by_nodes_without_an_object.borrow();
    let mut lost = BTreeSet::new();
    let mut have_what_script_has_seen = Vec::new();
    for cell in cells_of_libweb {
        let name = name_of_cell(cell);
        let is_in = |names: &[&str]| names.contains(&name.as_str());
        if !is_in(HAVE_OBJECTS_THAT_SCRIPT_HAS_NOT_SEEN) {
            have_what_script_has_seen.push(cell);
        }
        let is_decided_about = is_in(AROUND_THE_PAGE)
            || is_in(OF_A_DOCUMENT_OR_A_WINDOW)
            || is_in(PARTS_OF_OTHERS)
            || kept_by_nodes_without_an_object.contains(&cell)
            || are_in_shadow_trees_of_user_agent.contains(&cell);
        if !is_decided_about && !was_met(cell) && !have_met_wrappers.contains(&cell) {
            lost.insert(name);
        }
    }

    for_each_explicit_root(heap, |cell, _| {
        let cell = header(cell);
        if !is_of_libweb(cell) {
            have_what_script_has_seen.push(cell);
            let promise = cell.downcast::<Promise>();
            if promise.is_some_and(|promise| promise.state() == PromiseState::Pending) {
                lost.insert(PROMISE_TO_SETTLE.into());
            }
            return;
        }
        let name = name_of_cell(cell);
        if PARTS_OF_OTHERS.contains(&name.as_str()) && !was_met(cell) {
            lost.insert(name);
        }
    });
    // NB: What only the engine holds, such as the last callee of a call for its compiler, is not lost.
    for cell in unmet_cells_of_language_that_lead_from(have_what_script_has_seen, &was_met) {
        if cell.downcast::<PromiseCapability>().is_some() {
            lost.insert(PROMISE_TO_SETTLE.into());
        } else if realm_writer.is_object_of_script(cell) {
            lost.insert(format!(
                "an object of the class {} that nothing in the page leads to",
                name_of_cell(cell)
            ));
        }
    }
    for what in lost {
        writer.refuse_for_now(what);
    }
}

/// The nodes that the user agent made for the shadow trees of elements, and what they keep. A loaded page makes them again
/// with the elements, as new ones, so each of them has to be like that.
fn cells_of_shadow_trees_of_user_agent(page: &PageWriter<'_>, writer: &mut Writer<'_>) -> HashSet<Gc<CellHeader>> {
    let mut cells = HashSet::new();
    let nodes = page
        .cells_when_writing_began
        .iter()
        .filter_map(|&cell| nodes::as_node(cell));
    for node in nodes.filter(|&node| is_in_shadow_tree_of_user_agent(node)) {
        refuse_what_user_agent_does_not_make_again(node, writer);
        cells.insert(nodes::cell_of(node.cell()));
        cells.extend(
            objects_of_attributes(on_main_thread(page.vm), node.cell())
                .into_iter()
                .map(header),
        );
    }
    cells
}

fn is_of_libweb(cell: Gc<CellHeader>) -> bool {
    (EMBEDDER.has_no_class)(cell) || RealmWriter::is_embedder_cell(cell)
}

fn unmet_cells_of_language_that_lead_from(
    mut cells: Vec<Gc<CellHeader>>,
    was_met: &dyn Fn(Gc<CellHeader>) -> bool,
) -> HashSet<Gc<CellHeader>> {
    let is_wanted = |cell: Gc<CellHeader>| !is_of_libweb(cell) && !was_met(cell);
    let mut found: HashSet<_> = cells.iter().copied().filter(|&cell| is_wanted(cell)).collect();
    while let Some(cell) = cells.pop() {
        // SAFETY: The cell is live, and on the thread of its heap.
        unsafe {
            for_each_edge_of(cell.as_non_null().cast(), |held| {
                let held = header(held);
                if is_wanted(held) && found.insert(held) {
                    cells.push(held);
                }
            });
        }
    }
    found
}
