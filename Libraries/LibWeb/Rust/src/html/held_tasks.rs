/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which tasks a rendering update holds back until the whole of it has run, where its style update or its layout flies
//! beside the event loop.

use super::focus::focus_fixup_rule_may_apply;
use super::rendering_update::rendering_update_hooks;
use crate::animations::rendering_update::timelines_hold_rendering_update_tasks;
use crate::css::style::computation_inputs::has_starting_style_rules;
use crate::css::style::sheet_input::{host_if_made, host_of};
use crate::dom::entry_node::{EntryNode, LentNode};
use crate::dom::flown_layout::{flown_layout_may_go_on, focus_fixup_rule_may_apply_in_update};
use crate::dom::intersection_observation::{
    has_intersection_observation_targets, observes_intersections_in_other_documents,
};
use crate::dom::node_ref::NodeRef;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HeldTasks {
    None,
    OfLastDocument,
    All,
}

/// Whether the style update of `document` that flies may start a CSS transition. The first one of a document only does
/// from a starting style, as no element has a style to change from yet.
fn style_update_may_start_transitions(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    host_of(document)
        .engine_memo()
        .css_transitions_may_observe_style_changes
        .get()
        && (document.document_core().has_completed_style_update() || has_starting_style_rules(main_thread, document))
}

fn has_pending_event_timing_entries(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    (rendering_update_hooks(main_thread).has_pending_event_timing_entries)(document.cell())
}

fn has_resize_observers(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    (rendering_update_hooks(main_thread).has_resize_observers)(document.cell())
}

/// Whether the steps of a rendering update after the layout of `document`, whose style it has taken in, may run script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_rendering_update_may_run_script_after_layout(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    has_resize_observers(&mut main_thread, document)
        || has_pending_event_timing_entries(&mut main_thread, document)
        || focus_fixup_rule_may_apply_in_update(document, true)
}

/// Which tasks a rendering update of `docs` whose style update flies for `last_document`, its last doc, holds back
/// until the whole of it has run, as the steps after its style and layout deliver to script what comes before any task:
/// the intersection observations of every doc, whose roots and targets the script of any document may reach, rendered
/// or not, the resize observations the last doc's layout answers, and the animations it samples and transitions it
/// starts, whose timing script sees follow the update. Once the transaction is taken in, those are the ones its style
/// began, and the ones running on the compositor, which the update's frame publishes. The Event Timing entries pending
/// for any doc count too: The update sets their durations from the time it reaches them, and queues those that lasted
/// 16ms or more for observers to see.
// AD-HOC: The render clock's lanes of the docs the update took in present nothing until its frame: a task beside the
//         update would leave the pointer unhovered and the animations still for as long as it runs, where the lanes
//         would hover or animate beside it. A test that holds the layout that flies runs the doc's tasks beside it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_tasks_rendering_update_holds(
    last_document: EntryNode<'_>,
    docs: ak::Span<'_, &LentNode>,
    style_taken_in: bool,
    layout_held_for_testing: bool,
) -> HeldTasks {
    let (mut main_thread, document) = last_document.enter();
    let main_thread = &mut main_thread;
    let docs: Vec<NodeRef> = docs.as_slice().iter().map(|doc| doc.hold(main_thread)).collect();
    let docs_before = &docs[..docs.len() - 1];

    // The layout of an update of one doc is observed as it flew, whatever script writes beside it. The style it flies
    // with, the layout of an earlier doc, or the rounds of a layout that goes on after the one that flew, are not kept
    // apart from what script writes.
    if (!style_taken_in || !docs_before.is_empty() || flown_layout_may_go_on(document))
        && docs
            .iter()
            .any(|&doc| has_intersection_observation_targets(main_thread, doc))
    {
        return HeldTasks::All;
    }
    // Only the writes to the docs of the update are kept apart from its layout.
    if observes_intersections_in_other_documents(main_thread, document) {
        return HeldTasks::All;
    }
    // The focus fixup of every doc whose focused area is not its viewport reads that area as the update leaves it, and
    // the Event Timing entries pending for a doc are reported as the update reaches them.
    if docs_before.iter().any(|&doc| {
        focus_fixup_rule_may_apply(doc.document_core().focused_area())
            || has_pending_event_timing_entries(main_thread, doc)
    }) {
        return HeldTasks::All;
    }
    // The lanes of a doc the update took in present nothing until it seals their plan, which its tasks would hold up.
    let lanes_wait =
        |doc| !layout_held_for_testing && host_if_made(doc).is_some_and(DocumentHost::lanes_hold_tasks_of_the_update);
    if docs_before.iter().any(|&doc| lanes_wait(doc)) {
        return HeldTasks::All;
    }
    // Style that follows scroll containers, through scroll timelines or scroll-state() queries, settles only once the
    // update has laid the doc out, and script of any doc may read it.
    if !style_taken_in && host_of(document).engine_memo().style_may_follow_scrolling.get() {
        return HeldTasks::All;
    }

    if !has_resize_observers(main_thread, document)
        && !has_pending_event_timing_entries(main_thread, document)
        && !lanes_wait(document)
        && !timelines_hold_rendering_update_tasks(document, style_taken_in)
        && (style_taken_in || !style_update_may_start_transitions(main_thread, document))
        && !focus_fixup_rule_may_apply_in_update(document, style_taken_in)
    {
        return HeldTasks::None;
    }
    // NB: Only an update that holds no tasks is observed before script changes what it observes, and script of any doc
    //     may.
    if has_intersection_observation_targets(main_thread, document) {
        HeldTasks::All
    } else {
        HeldTasks::OfLastDocument
    }
}
