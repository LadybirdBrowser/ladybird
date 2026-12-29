/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The transactions of a document's style engine: what was recorded of the document crosses into the engine as one, and
//! the engine restyles what it reaches, for the host to wait for or beside the event loop.

use super::arrival_walk::publish_pending_element_features;
use super::arrivals::{HiddenChildArrivals, take_in_pending_style_arrivals};
use super::boundary::StyleChange;
use super::bridge::{FfiFeatureKind, FfiFeatureValueKind, FfiLocalFeatureDelta, FfiStateFact};
use super::computation_inputs::gather_computation_inputs;
use super::engine_calls::{
    note_style_update_for_scratch_trim, record_deferred_validity_states, row_holds_attribute,
    style_engine_has_pending_transaction, style_engine_has_recorded_input, with_engine,
};
use super::font_computer::has_flown_style_update;
use super::host_atoms;
use super::sheet_input::host_of;
use super::style_computer::{style_engine_begin_style_record_view_epoch, style_engine_end_style_record_view_epoch};
use super::style_job;
use super::tree::StyleNodeID;
use crate::css::element_states::link_href;
use crate::css::state_invalidation::{record_current_state, record_validity_states};
use crate::dom::attributes::synchronize_attribute;
use crate::dom::cssom_view::forced_read;
use crate::dom::document::{DocumentLayoutStep, layout_step};
use crate::dom::element::as_element;
use crate::dom::element_core::ELEMENT_INITIAL_STYLE_FEATURES_PENDING;
use crate::dom::element_style::restyle_children_changed_beside_flown_transaction;
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::slots::assign_slottables_of_document_if_needed;
use crate::dom::strings::FlyStringField;
use crate::html::form_owner::is_form_associated_element;
use crate::painting::ffi::FfiFlightBlocker;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use std::time::Instant;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontComputerStep {
    /// Gives the engine the table and the cascades, where they moved since it was last given them.
    Publish,
    /// Takes in the fonts passes resolved against a table older than the document's.
    TakeInResolutionsAgainstOlderTables,
    /// Has the elements whose styles use a font that resolves differently since the transaction flew styled again.
    DidEndFlownStyleDrain,
}

unsafe extern "C" {
    fn web_css_font_computer_step(document: &NodeCell, step: FontComputerStep);
}

fn font_computer_step(_: &mut MainThread<'_>, document: NodeRef, step: FontComputerStep) {
    // SAFETY: The document is live, and the call is made on the main thread.
    unsafe { web_css_font_computer_step(document.cell(), step) };
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FfiStyleTransactionTimings {
    pub submission_microseconds: u64,
    pub bridge_microseconds: u64,
}

impl FfiStyleTransactionTimings {
    fn since(submission_started_at: Instant, bridge_started_at: Instant) -> Self {
        Self {
            submission_microseconds: (bridge_started_at - submission_started_at).as_micros() as u64,
            bridge_microseconds: bridge_started_at.elapsed().as_micros() as u64,
        }
    }
}

/// Publishes what was withheld from the engine that something of it may read now.
fn publish_withheld_element_features(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    document: NodeRef,
    read: &BegunRead,
) {
    let states = host_atoms::take_withheld_states_now_read(host, read);
    let names = host_atoms::take_withheld_attribute_names_now_read(host, read);
    if !states.local_link_state && !states.validity_state && names.is_empty() {
        return;
    }
    let memo = host.engine_memo();
    let record = |delta: &FfiLocalFeatureDelta| {
        memo.arrivals
            .request_frame_for_first_recorded_input(host, document, false);
        memo.projection.borrow_mut().writes().record_ffi_local_feature(delta);
    };
    // NB: A name comes to be read once in a document's life, so nothing is kept per element for it. An element whose
    //     initial features still wait reads the names as they are by then.
    for index in 1..memo.style_nodes.element_slot_count() {
        // NB: An element's identity may have been retired, or taken by another element, since a fact was withheld from
        //     it: what is published is read from whatever element holds the identity now.
        let Some(node) = StyleNodeID::from_raw(index) else {
            continue;
        };
        let Some(element) = memo.style_nodes.node(node).filter(|element| {
            element.is_connected()
                && element
                    .element_core()
                    .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0)
        }) else {
            continue;
        };
        // NB: The row may hold that the link was a local link before a URL change that was withheld.
        if states.local_link_state && link_href(main_thread, element).is_some() {
            record_current_state(main_thread, element, FfiStateFact::LocalLink);
        }
        if states.validity_state
            && (is_form_associated_element(element)
                || element.class_id().is_a(NodeClassId::HTMLFormElement)
                || element.class_id().is_a(NodeClassId::HTMLFieldSetElement))
        {
            record_validity_states(element);
        }
        for name in &names {
            synchronize_attribute(main_thread, element, || {
                name.namespace.is_none() && name.local_name.raw() == ak::fly_string_raw!("style")
            });
            let value = as_element(main_thread, element).attributes().iter().find(|attribute| {
                let namespace = attribute.name().namespace().filter(|namespace| !namespace.is_empty());
                attribute.name().local_name().raw_identity() == name.local_name.raw()
                    && namespace.map(FlyStringField::raw_identity) == name.namespace.as_ref().map(|name| name.raw())
            });
            let delta = FfiLocalFeatureDelta {
                node: node.raw(),
                feature_kind: FfiFeatureKind::Attribute,
                name_atom: name.atom.0,
                new_kind: FfiFeatureValueKind::Absent,
                new_atom: 0,
            };
            if let Some(attribute) = value {
                let value = attribute.value().to_fly_string();
                // SAFETY: The value lives for the call.
                let atom = unsafe { host_atoms::intern_attribute_value(host, name.atom, value.raw_identity()) };
                record(&FfiLocalFeatureDelta {
                    new_kind: FfiFeatureValueKind::Atom,
                    new_atom: atom.0,
                    ..delta
                });
            } else if row_holds_attribute(host, node, name.atom) {
                // NB: The row holds a value published before the name was known to be unread, of an attribute removed
                //     since.
                record(&delta);
            }
        }
    }
}

fn submit_recorded_input(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let host = host_of(document);
    assign_slottables_of_document_if_needed(main_thread, document);
    record_deferred_validity_states(document);
    let read = host.begun_read_of_script_call(forced_read());
    take_in_pending_style_arrivals(main_thread, host, document, HiddenChildArrivals::MayWait, read, true);
    publish_pending_element_features(main_thread, host, document, read);
    publish_withheld_element_features(main_thread, host, document, read);
    host.publish_element_writes();

    // Selector demand can arrive while the program change and element facts are still staged.
    // Refresh after applying the fact batch, then backfill values before matching observes it.
    host_atoms::refresh_attribute_value_text_requirements(host, read);
}

/// Submits everything recorded since the last flush as one transaction and normalizes it.
pub(crate) fn flush(main_thread: &mut MainThread<'_>, document: NodeRef) {
    submit_recorded_input(main_thread, document);
    host_of(document).queue_change(ArenaChange::Style(StyleChange::Flush));
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_flush_style_engine(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    flush(&mut main_thread, document);
}

pub(super) fn run(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
    root: StyleNodeID,
) -> FfiStyleTransactionTimings {
    let submission_started_at = Instant::now();
    submit_recorded_input(main_thread, document);
    let inputs = gather_computation_inputs(document);
    let bridge_started_at = Instant::now();
    font_computer_step(main_thread, document, FontComputerStep::Publish);
    // SAFETY: Nothing changed the document since the inputs were gathered.
    unsafe { style_job::run_style_job(host_of(document), read, root, inputs.inputs) };
    note_style_update_for_scratch_trim(document);
    FfiStyleTransactionTimings::since(submission_started_at, bridge_started_at)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_run_style_transaction(
    document: EntryNode<'_>,
    read: &BegunRead,
    root: u32,
) -> FfiStyleTransactionTimings {
    let (mut main_thread, document) = document.enter();
    let root = StyleNodeID::from_raw(root).expect("a document element whose style updates has a style node");
    run(&mut main_thread, document, read, root)
}

/// Takes in the transaction of `document` that flew, waiting for it to land, to drain its reactions against the inputs
/// it was sealed with. What was written beside it waits for end_flown_drain(): it is the next transaction's.
pub(super) fn drain_flown(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
) -> FfiStyleTransactionTimings {
    let host = host_of(document);
    let submission_started_at = Instant::now();
    // What was recorded beside the transaction is queued behind its drain, as the next transaction's input.
    submit_recorded_input(main_thread, document);
    let bridge_started_at = Instant::now();
    style_job::drain_flown_style_update(host, read);
    note_style_update_for_scratch_trim(document);
    // The transaction's reactions were read inside the style record view epoch its seal opened.
    style_engine_end_style_record_view_epoch(host);
    FfiStyleTransactionTimings::since(submission_started_at, bridge_started_at)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_drain_flown_style_transaction(
    document: EntryNode<'_>,
    read: &BegunRead,
) -> FfiStyleTransactionTimings {
    let (mut main_thread, document) = document.enter();
    drain_flown(&mut main_thread, document, read)
}

pub(super) fn end_flown_drain(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // NB: Where the host set its writes aside, those made beside the transaction are queued only once it queues them
    //     again.
    if style_job::end_flown_style_drain(host_of(document)) {
        queue_changes_that_waited_for_flown_drain(main_thread, document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_end_flown_style_drain(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    end_flown_drain(&mut main_thread, document);
}

/// Queues what a drain that ended while the writes of `document` were set aside left to wait behind them.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_did_queue_style_writes_set_aside(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    if host_of(document).engine_memo().changes_wait_for_writes_set_aside.take() {
        queue_changes_that_waited_for_flown_drain(&mut main_thread, document);
    }
}

fn queue_changes_that_waited_for_flown_drain(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // Behind the writes made beside the transaction, the children it counted whose siblings changed beside it are
    // counted again.
    restyle_children_changed_beside_flown_transaction(main_thread, document);
    // So are the elements whose styles use a font that resolves differently since the transaction flew.
    font_computer_step(main_thread, document, FontComputerStep::DidEndFlownStyleDrain);
}

/// Takes in the fonts passes resolved against a table older than that of `document`. Those of a transaction that flew
/// wait for the end of its drain, as what was written beside it does; a drain's own later passes publish the newer table
/// ahead of that.
pub(super) fn take_in_fonts_resolved_against_older_tables(main_thread: &mut MainThread<'_>, document: NodeRef) {
    font_computer_step(
        main_thread,
        document,
        FontComputerStep::TakeInResolutionsAgainstOlderTables,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_take_in_fonts_resolved_against_older_tables(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    take_in_fonts_resolved_against_older_tables(&mut main_thread, document);
}

/// Lets the pending transaction of `document` under `root`, its document element, fly beside the event loop where
/// `blocker` is none, and answers whether it flies. The next style update drains it first, with drain_flown().
pub(super) fn let_fly(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    root: StyleNodeID,
    blocker: FfiFlightBlocker,
) -> bool {
    let host = host_of(document);
    submit_recorded_input(main_thread, document);
    let inputs = gather_computation_inputs(document);
    font_computer_step(main_thread, document, FontComputerStep::Publish);
    // The reactions are read inside the style record view epoch the transaction is taken in, which stays open until
    // drain_flown() takes them.
    style_engine_begin_style_record_view_epoch(host);
    // SAFETY: Nothing changed the document since the inputs were gathered.
    let flies = unsafe { style_job::let_style_job_fly(host, root, inputs.inputs, blocker) };
    if !flies {
        style_engine_end_style_record_view_epoch(host);
    }
    flies
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_let_style_transaction_fly(
    document: EntryNode<'_>,
    root: u32,
    blocker: FfiFlightBlocker,
) -> bool {
    let (mut main_thread, document) = document.enter();
    let root = StyleNodeID::from_raw(root).expect("a document element whose style updates has a style node");
    let_fly(&mut main_thread, document, root, blocker)
}

pub(crate) fn has_pending(document: NodeRef, read: &BegunRead) -> bool {
    let host = host_of(document);
    style_engine_has_recorded_input(host)
        || has_flown_style_update(document)
        || style_engine_has_pending_transaction(host, read)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_has_pending_style_transaction(document: EntryNode<'_>, read: &BegunRead) -> bool {
    let (_, document) = document.enter();
    has_pending(document, read)
}

pub(crate) fn pending_may_affect_layout_geometry(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
) -> bool {
    submit_recorded_input(main_thread, document);
    with_engine(read, host_of(document), |engine| {
        engine.pending_transaction_may_affect_layout_geometry()
    })
}

pub(crate) fn defer_pending_for_geometry_read(main_thread: &mut MainThread<'_>, document: NodeRef, read: &BegunRead) {
    submit_recorded_input(main_thread, document);
    document.document_core().set_may_have_deferred_style_change_event(true);
    with_engine(read, host_of(document), |engine| {
        engine.defer_pending_transaction_for_geometry_read();
    });
}

/// Runs the style update of the transaction a geometry read of `document` deferred, if it is still deferred.
pub(super) fn flush_deferred(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // OPTIMIZATION: Only a geometry read defers a transaction, so until one has, every input recorded meanwhile is
    //               spared the question.
    if !document.document_core().may_have_deferred_style_change_event() {
        return;
    }
    let host = host_of(document);
    let read = host.begun_read_of_script_call(forced_read());
    let has_deferred_transaction = with_engine(read, host, |engine| engine.has_deferred_geometry_transaction());
    document
        .document_core()
        .set_may_have_deferred_style_change_event(has_deferred_transaction);
    if !has_deferred_transaction {
        return;
    }

    submit_recorded_input(main_thread, document);
    let begun = with_engine(read, host, |engine| engine.begin_deferred_geometry_transaction_flush());
    // All non-replayable style inputs consume the boundary before changing their authoritative state. Where the flush
    // did not begin, exact local-fact journalling coarsened, so preserve correctness by settling the combined
    // transaction even though it cannot remain a distinct transition style-change event. Nothing that the update records
    // may flush that transaction again.
    if !begun {
        document.document_core().set_may_have_deferred_style_change_event(false);
    }
    layout_step(main_thread, document, DocumentLayoutStep::UpdateStyle);
    if begun {
        host.queue_change(ArenaChange::Style(StyleChange::EndDeferredGeometryTransactionFlush));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_flush_deferred_style_change_event(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    flush_deferred(&mut main_thread, document);
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_css_font_computer_step(_: &NodeCell, _: FontComputerStep) {}
}
