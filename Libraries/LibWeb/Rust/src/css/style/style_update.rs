/*
 * Copyright (c) 2018-present, the Ladybird developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bringing the style of a document, or of one element of it, up to date.

use super::arrival_walk::{has_elements_awaiting_initial_style_work, prepare_elements_for_style_computation};
use super::arrivals::{
    HiddenChildArrivals, note_waiting_arrivals_if_keys_moved, pending_arrivals_cannot_affect_chain,
    subtree_arrivals_may_be_due, take_in_pending_style_arrivals, track_document_tree,
};
use super::computed_style_read::{has_inclusive_ancestor_hidden_by_display_none, is_in_display_none_subtree};
use super::document_style::{
    begin_style_stabilization_epoch, end_style_stabilization_epoch, has_dirty_style_attributes,
    has_dirty_style_attributes_to_report, has_unreported_style_attributes_to_report, is_at_style_stabilization_bound,
    note_style_stabilization_has_style_reactions, style_of, synchronize_dirty_style_attributes,
};
use super::engine_calls::{
    has_deferred_element_style_inputs, knows_engine_facts, record_deferred_validity_states,
    style_engine_has_recorded_input, unpublished_writes_may_affect_chain,
};
use super::font_computer::font_computer_hooks;
use super::non_author_sheets::{non_author_sheets_are_recorded, record_non_author_sheets};
use super::reaction_application::{
    self, FfiStyleUpdateMode, TargetedStyleAnswer, first_element_of_inheritance_chain, set_needs_to_record_display_list,
};
use super::scope_sheets::settle_counter_style_scopes;
use super::sheet_input::host_of;
use super::style_computer::{style_engine_begin_style_record_view_epoch, style_engine_end_style_record_view_epoch};
use super::style_invalidation::StyleInvalidation;
use super::style_job;
use super::transaction;
use crate::animations::animated_style_updates::{
    begin_flown_style_drain, end_flown_style_drain, flush_throttled_animation_style_update_for_node,
    needs_animated_style_update, sample_effects_needing_style_update,
};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_pixels::FfiCssPixelRect;
use crate::css::custom_property_registration::{
    republish_custom_property_environments_if_needed, update_custom_property_registry,
};
use crate::css::deferred_string_releases::{begin_complete_style_update, end_complete_style_update};
use crate::css::style::environment_changes::evaluate_media_rules;
use crate::css::style::sheet_input::host_if_made;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::{document_element, viewport_rect};
use crate::dom::document::{
    DocumentLayoutStep, UpdateLayoutReason, begin_layout_read, is_running_update_layout, layout_is_up_to_date,
    layout_step, update_layout,
};
use crate::dom::element::as_element;
use crate::dom::element_style::style_depends_on_size_container_query;
use crate::dom::entry_node::EntryNode;
use crate::dom::highlight_styles::{needs_highlight_style_update, update_styles_of_moved_highlights};
use crate::dom::node_core::CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING;
use crate::dom::node_core::PageDarkness;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::referenced_element;
use crate::dom::slots::{
    has_noted_assigned_slot_changes, note_style_update_flew_past_assigned_slot_changes,
    settle_animations_after_assigned_slot_changes,
};
use crate::html::navigable_container::node_navigable;
use crate::layout::render_state_refresh_line_and_letter_styles;
use crate::painting::recording_slot::FlightLicense;
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use smallvec::SmallVec;
use std::time::Instant;

/// These only attribute time and never choose style work, but for the pass guard hits.
#[derive(Clone, Copy, Default)]
pub struct StyleUpdateStatistics {
    /// A run consumes one non-empty batch of reactions.
    pub reaction_batch_runs: u64,
    /// These include the inheritance reactions derived from others.
    pub reaction_elements: u64,
    /// The reactions emitted at the transaction boundary, before they propagate.
    pub published_reactions: u64,
    /// How often a style update stopped at its limit of passes.
    pub pass_guard_hits: u64,
    pub transaction_setups: u64,
    pub transaction_setup_microseconds: u64,
    pub update_microseconds: u64,
    /// This and the three below are exclusive intervals within update_microseconds.
    pub submission_microseconds: u64,
    pub bridge_microseconds: u64,
    pub apply_microseconds: u64,
    pub remainder_microseconds: u64,
}

pub(crate) fn statistics(document: NodeRef) -> StyleUpdateStatistics {
    style_of(&document).style_update_statistics.get()
}

fn record_statistics(document: NodeRef, record: impl FnOnce(&mut StyleUpdateStatistics)) {
    let mut statistics = statistics(document);
    record(&mut statistics);
    style_of(&document).style_update_statistics.set(statistics);
}

fn microseconds_since(started_at: Instant) -> u64 {
    started_at.elapsed().as_micros() as u64
}

fn measure_update(main_thread: &mut MayRunScript<'_>, document: NodeRef, update: impl FnOnce(&mut MayRunScript<'_>)) {
    let started_at = Instant::now();
    let measured = |statistics: StyleUpdateStatistics| {
        statistics.submission_microseconds + statistics.bridge_microseconds + statistics.apply_microseconds
    };
    let measured_before = measured(statistics(document));
    update(main_thread);
    let whole = microseconds_since(started_at);
    record_statistics(document, |statistics| {
        statistics.update_microseconds += whole;
        // NB: The intervals are disjoint. Rounding each down leaves fractional time here too.
        let remainder = whole.wrapping_sub(measured(*statistics) - measured_before);
        statistics.remainder_microseconds = statistics.remainder_microseconds.wrapping_add(remainder);
    });
}

/// Runs `steps` as one style update of `document`: its style computation, the style record views it reads, and the
/// strings the engine lets go of meanwhile, whose release waits for the update to end.
fn in_style_update<R>(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    steps: impl FnOnce(&mut MayRunScript<'_>) -> R,
) -> R {
    let host = host_of(document);
    let style_computer = &host.engine_memo().style_computer;
    begin_complete_style_update();
    style_computer.begin_style_update();
    style_engine_begin_style_record_view_epoch(host);
    let result = steps(main_thread);
    style_engine_end_style_record_view_epoch(host);
    style_computer.end_style_update();
    end_complete_style_update();
    result
}

fn in_stabilization_epoch<R>(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    steps: impl FnOnce(&mut MayRunScript<'_>) -> R,
) -> R {
    begin_style_stabilization_epoch(main_thread, document);
    let result = steps(main_thread);
    end_style_stabilization_epoch(main_thread, document);
    result
}

/// Has what `document` shows follow what a style update damaged of it, packed as [`FfiStyleInvalidationField`] names
/// it.
fn apply_document_style_invalidation(main_thread: &mut MainThread<'_>, document: NodeRef, invalidation: u32) {
    let invalidation = StyleInvalidation::unpack(invalidation);
    let core = document.document_core();
    if invalidation.cursor_changed {
        core.cursor_may_be_stale.set(true);
    }
    if invalidation.background_visibility_changed {
        core.page_darkness.set(PageDarkness::Unknown);
    }
    set_needs_to_record_display_list(main_thread, document, invalidation.display_list_invalidation());
}

fn current_viewport_rect(document: NodeRef) -> FfiCssPixelRect {
    viewport_rect(document).into()
}

fn update_viewport_rect(document: NodeRef) {
    let memo = host_of(document).engine_memo();
    let previous = memo.style_computer.viewport_rect();
    let viewport = current_viewport_rect(document);
    if previous.width != viewport.width || previous.height != viewport.height {
        memo.needs_pass_for_read.set(true);
    }
    memo.style_computer.update_viewport_rect(viewport);
    document.document_core().invalidated_viewport_axes().set(0);
}

fn styles_resolve_against_current_viewport(document: NodeRef) -> bool {
    host_of(document).engine_memo().style_computer.viewport_rect() == current_viewport_rect(document)
}

fn embedding_container(document: NodeRef) -> Option<NodeRef> {
    node_navigable(document)
        .and_then(|navigable| navigable.container())
        .filter(|container| container.document() != document)
}

fn lay_out_container(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // NOTE: If our parent document needs a relayout, we must do that *first*. This is required as it may cause the
    // viewport to change which will can affect media query evaluation and the value of the `vw` unit.
    // OPTIMIZATION: A settled embedding chain has no relayout to do, and finding that out by laying it out publishes
    //               its whole style environment.
    if let Some(container) = embedding_container(document)
        && !embedding_chain_is_settled(main_thread, document)
    {
        update_layout(
            main_thread,
            container.document(),
            UpdateLayoutReason::ChildDocumentStyleUpdate,
        );
    }
}

/// Whether every embedding document up the container chain needs no style or layout work, so that bringing the
/// embedding chain up to date couldn't invalidate anything in `document`.
fn embedding_chain_is_settled(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    let mut embedded_document = document;
    while let Some(container) = embedding_container(embedded_document) {
        let embedding_document = container.document();
        let (_, read) = begin_layout_read(embedding_document);
        if has_style_work_a_read_waits_for(main_thread, embedding_document, read)
            || !layout_is_up_to_date(embedding_document)
            || as_element(main_thread, container).installed_style().is_none()
        {
            return false;
        }
        embedded_document = embedding_document;
    }
    true
}

/// Whether anything is unsettled that a read of a style that an element holds has to wait for. That is all the sources
/// of style work in has_style_work() but two:
/// - What the host does not know the engine would answer, as this asks the engine instead.
/// - An element awaiting its first style work: on the chain of elements the read inherits through it holds no style,
///   which sends the read to a style update, and elsewhere it has not told the engine anything a held style could read.
fn has_style_work_a_read_waits_for(main_thread: &mut MainThread<'_>, document: NodeRef, read: &BegunRead) -> bool {
    let host = host_of(document);
    let core = document.document_core();
    // A rootless flush drains the pending inputs but preserves element style inputs for the first transaction with a
    // document root, so has_pending() alone would report a settled engine still owing an element its recomputation.
    !core.has_completed_style_update()
        || style_engine_has_recorded_input(host)
        || core.has_flown_style_update()
        || subtree_arrivals_may_be_due(host, document, read)
        || has_noted_assigned_slot_changes(document)
        || has_dirty_style_attributes(main_thread, document)
        || has_unreported_style_attributes_to_report(main_thread, document)
        || needs_highlight_style_update(document)
        || core.needs_media_rule_evaluation()
        || needs_animated_style_update(document)
        || core.counter_style_scopes_need_update()
        || !styles_resolve_against_current_viewport(document)
        || !non_author_sheets_are_recorded(document)
        || transaction::has_pending(document, read)
        || has_deferred_element_style_inputs(host, read)
}

/// Whether anything the document's style depends on may have moved since its last style update. Every source of style
/// work leaves a flag, an entry in a set, or a fact the style engine reports as it is recorded, so the answer takes no
/// walk of the document and no job on its render state.
pub(super) fn has_style_work(main_thread: &mut MainThread<'_>, document: NodeRef, read: &BegunRead) -> bool {
    let host = host_of(document);
    // NB: Writes queued since the last job may have moved what the engine answers of itself, which only a job on the
    //     render state finds out. They are style work as far as this check knows, and the update that follows asks.
    !knows_engine_facts(host)
        || has_elements_awaiting_initial_style_work(host)
        || has_style_work_a_read_waits_for(main_thread, document, read)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_document_has_style_work(document: EntryNode<'_>, read: &BegunRead) -> bool {
    let (mut main_thread, document) = document.enter();
    has_style_work(&mut main_thread, document, read)
}

/// Brings up to date and records what a style update of `document` runs against, once its container is laid out, and
/// answers whether there may be a transaction to take.
fn begin_inputs(main_thread: &mut MayRunScript<'_>, document: NodeRef, read: &BegunRead) -> bool {
    let core = document.document_core();
    let host = host_of(document);
    let submission_started_at = Instant::now();
    synchronize_dirty_style_attributes(main_thread, document);

    // Fetch the viewport rect once, instead of repeatedly, during style computation.
    update_viewport_rect(document);

    // An element may have rendering-only descendants that must join the transaction which first styles it. Prepare
    // those descendants before selector inputs cross the transaction boundary.
    prepare_elements_for_style_computation(main_thread, host);

    // Media rules are evaluated before the transaction boundary, because evaluating them is itself a source of inputs:
    // a rule that starts or stops applying publishes its activation. A transaction taken ahead of that would leave
    // those inputs for the next flush, so the flush that made a rule apply would not be the flush that recomputed the
    // elements it applies to.
    evaluate_media_rules_if_needed(main_thread, document);

    // The user-agent and user sheets have no author-sheet attachment event, so compare their identities before deciding
    // whether there is a transaction to take. Rendering opportunities update style even for quiescent documents, and
    // animation ticks do not themselves change selector or cascade inputs. Apply an animation-only update first, then
    // take a transaction only if the resulting inherited-style feedback requires one.
    record_non_author_sheets(main_thread, document);
    if document.cpp_flags().has(CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING)
        && host.non_author_sheets().has_text_selectors.get()
    {
        take_in_pending_style_arrivals(main_thread, host, document, HiddenChildArrivals::TakeIn, read, true);
    }
    record_statistics(document, |statistics| {
        statistics.submission_microseconds += microseconds_since(submission_started_at);
    });
    // Settle the counter-style registry of each tree scope that may have moved before the engine answers any row: a
    // record naming a counter style names the registry it was computed against, and a shadow tree can define its own.
    settle_counter_style_scopes(main_thread, document, read);
    if core.has_completed_style_update() && !transaction::has_pending(document, read) {
        if !needs_animated_style_update(document) {
            return false;
        }
        sample_effects_needing_style_update(main_thread, document);
        return transaction::has_pending(document, read);
    }
    true
}

fn evaluate_media_rules_if_needed(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if document.document_core().needs_media_rule_evaluation() {
        evaluate_media_rules(main_thread, document);
    }
}

/// One element's computed style answers for another only while the inputs it was keyed on still mean what they meant. A
/// transaction boundary is exactly where they stop doing so: a declaration keyed on by identity may have been edited,
/// and a sheet may have come or gone. The engine resolves custom properties against the registrations in force, and an
/// @property rule registers through this cache. A registration change moves what every environment an element holds
/// hands down, which the engine is told again before the transaction derives records under them.
fn prepare_for_transaction(main_thread: &MainThread<'_>, document: NodeRef, read: &BegunRead) {
    update_custom_property_registry(document);
    republish_custom_property_environments_if_needed(main_thread, document, read);
    host_of(document)
        .engine_memo()
        .style_computer
        .sweep_custom_property_environments();
}

/// Runs the next transaction of a style update on the render state of `document`: the writes recorded since the last
/// one, or the update already computed beside the event loop where `flown`. The engine restyles what those writes can
/// reach.
pub(super) fn run_transaction(main_thread: &mut MainThread<'_>, document: NodeRef, read: &BegunRead, flown: bool) {
    let timings = if flown {
        transaction::drain_flown(main_thread, document, read)
    } else {
        let setup_started_at = Instant::now();
        prepare_for_transaction(main_thread, document, read);
        let setup_microseconds = microseconds_since(setup_started_at);
        record_statistics(document, |statistics| {
            statistics.transaction_setups += 1;
            statistics.transaction_setup_microseconds += setup_microseconds;
            statistics.submission_microseconds += setup_microseconds;
        });
        let Some(root) = document_element(document).and_then(NodeRef::style_node_id) else {
            transaction::flush(main_thread, document);
            return;
        };
        transaction::run(main_thread, document, read, root)
    };
    record_statistics(document, |statistics| {
        statistics.submission_microseconds += timings.submission_microseconds;
        statistics.bridge_microseconds += timings.bridge_microseconds;
    });
}

pub(super) fn has_pending_transaction(document: NodeRef, read: &BegunRead) -> bool {
    note_waiting_arrivals_if_keys_moved(host_of(document), document, read);
    transaction::has_pending(document, read)
}

fn self_check(document: NodeRef, read: &BegunRead) {
    let root = document_element(document).and_then(NodeRef::style_node_id);
    reaction_application::self_check(host_of(document), read, root);
}

/// An update behind one that flew and left nothing to do is the one that checks it.
fn self_check_flown_update(document: NodeRef, read: &BegunRead) {
    if host_of(document).engine_memo().flown_update_awaits_self_check.get() {
        self_check(document, read);
    }
}

/// The first transaction taken is the one that flew beside the event loop where `drains_flown_transaction`.
fn take_transactions(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
    drains_flown_transaction: bool,
) {
    let applied = reaction_application::update_style(main_thread, document, read, drains_flown_transaction);
    record_statistics(document, |statistics| {
        statistics.reaction_batch_runs += u64::from(applied.batch_runs);
        statistics.reaction_elements += u64::from(applied.reaction_elements);
        statistics.published_reactions += u64::from(applied.published_reactions);
        statistics.pass_guard_hits += u64::from(applied.pass_guard_hits);
        statistics.apply_microseconds += applied.apply_microseconds;
    });
    // NB: A control that makes its internal shadow tree as its style is installed, such as an input that got a box,
    //     joins a shadow root in the middle of the update. Its scope settles here, so that the update leaves a settled
    //     document behind it.
    settle_counter_style_scopes(main_thread, document, read);
    settle_animations_after_assigned_slot_changes(main_thread, document, read, drains_flown_transaction);
    if applied.had_reactions {
        document.document_core().set_has_completed_style_update();
        apply_document_style_invalidation(main_thread, document, applied.invalidation);
        sample_effects_needing_style_update(main_thread, document);
    }
    // NB: No element holds the style of its ::first-line, so a change to just the rules for it has no reactions.
    if let Some(host) = host_if_made(document) {
        render_state_refresh_line_and_letter_styles(host);
    }

    // NB: What was written beside a transaction that flew, such as the fonts that resolve differently since, reaches the
    //     engine only once its drain has ended, as the next update's input: that update checks. So does the one after an
    //     update that stopped at its limit of passes with what they fed back still pending. An update that stopped with
    //     nothing left has settled.
    if !drains_flown_transaction {
        if !applied.had_reactions {
            self_check_flown_update(document, read);
        } else if applied.pass_guard_hits == 0 || !transaction::has_pending(document, read) {
            self_check(document, read);
        }
    }

    // The end of the transaction releases the identities no reader can name any more, which are minted again first.
    style_job::end_style_update(host_of(document));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StyleUpdateKind {
    Document,
    ElementRead,
}

/// Runs one style update, which may stop at its limit of passes with what they fed back still pending.
fn update_style_once(main_thread: &mut MayRunScript<'_>, document: NodeRef, read: &BegunRead, kind: StyleUpdateKind) {
    measure_update(main_thread, document, |main_thread| {
        lay_out_container(main_thread, document);
        let core = document.document_core();
        if !core.has_browsing_context() && kind == StyleUpdateKind::Document {
            return;
        }

        // NOTE: If this is a document hosting <template> contents, style update is unnecessary.
        if core.created_for_appropriate_template_contents() {
            return;
        }

        // NB: A read of an element's style outside any transaction may have resolved fonts against an older table.
        transaction::take_in_fonts_resolved_against_older_tables(main_thread, document);

        // A document that has no style work returns before anything below begins. Where LIBWEB_STYLE_SELFCHECK is set, it
        // goes on, and the update must find that it has nothing to do: a source of style work that left no trace for the
        // check is a missing flag.
        let host = host_of(document);
        let refresh_inputs = kind == StyleUpdateKind::ElementRead && host.engine_memo().needs_pass_for_read.get();
        let has_no_style_work = !refresh_inputs && !has_style_work(main_thread, document, read);
        if has_no_style_work && !host.engine_memo().style_self_check.is_enabled() {
            return;
        }

        // What publishes by identity below (animations, the elements prepared for style) finds the nodes that connected
        // since the last update under the identities they take here.
        take_in_pending_style_arrivals(main_thread, host, document, HiddenChildArrivals::MayWait, read, true);
        update_styles_of_moved_highlights(main_thread, document);
        in_style_update(main_thread, document, |main_thread| {
            in_stabilization_epoch(main_thread, document, |main_thread| {
                if !begin_inputs(main_thread, document, read) && !refresh_inputs {
                    self_check_flown_update(document, read);
                    return;
                }
                assert!(
                    !has_no_style_work,
                    "Style update found work its document said it had none of"
                );

                // The animations the update ticked are sampled before the transaction is taken, as they are ahead of the
                // seal of one that flies: the records it computes inherit their values, and what they feed back joins
                // the transaction.
                sample_effects_needing_style_update(main_thread, document);
                take_transactions(main_thread, document, read, false);
            });
        });
    });
}

pub(crate) fn update_style(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::ObserveIntersectionsInLayoutInFlight,
    );
    let (_, read) = begin_layout_read(document);
    drain_flown_style_update(main_thread, document, read);
    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::NoteStyleReadBetweenRenderingUpdates,
    );
    let stopped_passes = || statistics(document).pass_guard_hits;
    let mut stopped_before = stopped_passes();
    update_style_once(main_thread, document, read, StyleUpdateKind::Document);
    if stopped_passes() == stopped_before {
        return;
    }

    // NB: A style update stops after a number of passes with what they fed back still pending, as a chain of custom
    //     property animations does that moves one level per pass. What reads the style next wants them all, such as a
    //     tree build demanding a record, which reads current input only.
    in_stabilization_epoch(main_thread, document, |main_thread| {
        stopped_before = stopped_passes();
        while transaction::has_pending(document, read) && !is_at_style_stabilization_bound(document, read) {
            update_style_once(main_thread, document, read, StyleUpdateKind::Document);
            if stopped_passes() == std::mem::replace(&mut stopped_before, stopped_passes()) {
                break;
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_update_style(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    update_style(&mut main_thread, document);
}

/// Joins the style update of `document` that flew beside the event loop, if any, and drains its reactions against the
/// inputs it was sealed with: what was written beside it is the next transaction's.
pub(crate) fn drain_flown_style_update(main_thread: &mut MayRunScript<'_>, document: NodeRef, read: &BegunRead) {
    let core = document.document_core();
    if !core.has_flown_style_update() {
        return;
    }
    // The animations dirtied beside the transaction are the next style update's, as are the writes made beside it: the
    // drain samples those its own reactions create.
    let beside_flown_update = begin_flown_style_drain(document);
    core.set_has_flown_style_update(false);
    measure_update(main_thread, document, |main_thread| {
        in_style_update(main_thread, document, |main_thread| {
            in_stabilization_epoch(main_thread, document, |main_thread| {
                update_viewport_rect(document);
                take_transactions(main_thread, document, read, true);
                transaction::end_flown_drain(main_thread, document);
            });
        });
    });
    end_flown_style_drain(document, beside_flown_update);
    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::DidDrainStyleUpdateBesideRenderingUpdate,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_drain_flown_style_update(document: EntryNode<'_>, read: &BegunRead) {
    let (mut main_thread, document) = document.enter_to_run_script();
    drain_flown_style_update(&mut main_thread, document, read);
}

/// Records what a style update of `document` records before it runs, and lets the update fly beside the event loop. The
/// next style update takes its reactions in, once it has landed. Answers whether the update flies.
pub(crate) fn let_style_update_fly(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    license: &FlightLicense,
) -> bool {
    let (_, read) = begin_layout_read(document);
    update_styles_of_moved_highlights(main_thread, document);
    let flies = try_to_let_style_update_fly(main_thread, document, read, license);
    document.document_core().set_has_flown_style_update(flies);
    flies
}

fn try_to_let_style_update_fly(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
    license: &FlightLicense,
) -> bool {
    let core = document.document_core();
    if !core.has_browsing_context() || core.created_for_appropriate_template_contents() {
        return false;
    }
    let Some(root) = document_element(document) else {
        return false;
    };
    let host = host_of(document);
    // NB: The elements of a document that was never styled wait to arrive in the style engine, its root among them.
    if root.style_node_id().is_none() {
        take_in_pending_style_arrivals(main_thread, host, document, HiddenChildArrivals::MayWait, read, true);
        update_styles_of_moved_highlights(main_thread, document);
        if root.style_node_id().is_none() {
            return false;
        }
    }
    lay_out_container(main_thread, document);
    let style_computer = &host.engine_memo().style_computer;
    style_computer.begin_style_update();
    let flies = seal_and_let_fly(main_thread, document, read, root, license);
    style_computer.end_style_update();
    flies
}

fn seal_and_let_fly(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
    root: NodeRef,
    license: &FlightLicense,
) -> bool {
    if !begin_inputs(main_thread, document, read) {
        return false;
    }
    // The animations the update ticked are sampled ahead of the seal, so that their values, and the inherited style
    // they feed back, fly with the transaction.
    sample_effects_needing_style_update(main_thread, document);
    if !transaction::has_pending(document, read) {
        return false;
    }
    prepare_for_transaction(main_thread, document, read);
    let root = root.style_node_id().expect("the document element has arrived");
    if !transaction::let_fly(main_thread, document, root, license) {
        return false;
    }
    note_style_update_flew_past_assigned_slot_changes(document);
    true
}

/// Whether a style update of `document` would do nothing.
pub(crate) fn can_keep_style_for_geometry_read(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
) -> bool {
    let core = document.document_core();
    if !core.has_browsing_context()
        || core.created_for_appropriate_template_contents()
        || !embedding_chain_is_settled(main_thread, document)
    {
        return false;
    }

    // NB: As in update_style_once(), account for fonts resolved against older tables before checking for style work.
    transaction::take_in_fonts_resolved_against_older_tables(main_thread, document);
    !has_style_work(main_thread, document, read) && !host_of(document).engine_memo().style_self_check.is_enabled()
}

/// Whether the style of `target`, or one it inherits from, depends on the size of a query container that layout or a
/// style update has yet to settle.
pub(crate) fn container_query_style_awaits_layout(main_thread: &mut MainThread<'_>, target: AbstractElement) -> bool {
    let depends_on_size_container_query = std::iter::successors(Some(target), |inheriting| {
        inheriting.element_to_inherit_style_from(main_thread)
    })
    .any(|target| style_depends_on_size_container_query(target.element));
    if !depends_on_size_container_query {
        return false;
    }
    let document = target.element.document();
    !layout_is_up_to_date(document) || has_style_work(main_thread, document, begin_layout_read(document).1)
}

/// Answers whether `target` has a style then.
pub(crate) fn update_style_for_element(
    main_thread: &mut MayRunScript<'_>,
    target: AbstractElement,
    mode: FfiStyleUpdateMode,
) -> bool {
    let document = target.element.document();
    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::ObserveIntersectionsInLayoutInFlight,
    );
    let (_, read) = begin_layout_read(document);
    drain_flown_style_update(main_thread, document, read);
    update_styles_of_moved_highlights(main_thread, document);
    flush_throttled_animation_style_update_for_node(main_thread, target.element);
    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::NoteStyleReadBetweenRenderingUpdates,
    );
    let has_style = update_style_for_read(main_thread, document, read, target, mode);
    // A face that the read wanted may be there by now.
    if (font_computer_hooks(main_thread)
        .request_wanted_pending_faces
        .get(main_thread))()
    {
        return update_style_for_read(main_thread, document, read, target, mode);
    }
    has_style
}

/// As [`update_style_for_element`] for a read of the style of `element` that a style update may have left stale, as it
/// does below display: none.
pub(crate) fn update_style_even_if_hidden(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let target = AbstractElement::of_element(element);
    update_style_for_element(main_thread, target, FfiStyleUpdateMode::OnlyIfNeeded);
    if target
        .installed_style(main_thread)
        .is_none_or(is_in_display_none_subtree)
    {
        update_style_for_element(main_thread, target, FfiStyleUpdateMode::Normal);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_update_style_even_if_hidden(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter_to_run_script();
    update_style_even_if_hidden(&mut main_thread, element);
}

fn has_style_after_read(main_thread: &MainThread<'_>, target: AbstractElement, answer: TargetedStyleAnswer) -> bool {
    match answer {
        TargetedStyleAnswer::Unstyled => false,
        TargetedStyleAnswer::Styled => true,
        TargetedStyleAnswer::HeldStyle => target.installed_style(main_thread).is_some(),
        TargetedStyleAnswer::NeedsStyleUpdate => unreachable!("the read ran the style update it needs"),
    }
}

/// Answers a read of the style of `target` from the styles its document holds while style work is pending in it that
/// cannot move them, or none where the read needs a style update.
// OPTIMIZATION: Even when another subtree in the document has pending arrivals or departures (for example, replacing
//               innerHTML of a list before calling getComputedStyle() or focus() on an element outside that list), a
//               targeted read can still be answered directly from the element's settled installed style when the document
//               has no `:has()` selectors, no global invalidators are pending, and no pending arrival or unpublished
//               write touches the element's ancestor chain or its children, nor moves whether a preceding sibling of the
//               chain that a selector read as :empty is empty.
// NB: A departure is an unpublished projection write of the departed element and of its sibling neighbors, so a
//     departure that could move a match in the chain is seen through its old parent or its neighbor there.
fn read_style_beside_pending_work(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
    target: AbstractElement,
    mode: FfiStyleUpdateMode,
) -> Option<bool> {
    let core = document.document_core();
    if !core.has_completed_style_update() || target.element.root().is_shadow_root() {
        return None;
    }
    let host = host_of(document);
    // A form or fieldset with deferred validity states holds no unpublished write yet for the check below to see.
    record_deferred_validity_states(main_thread, document);
    if has_dirty_style_attributes_to_report(main_thread, document)
        || has_unreported_style_attributes_to_report(main_thread, document)
        || has_noted_assigned_slot_changes(document)
        || needs_highlight_style_update(document)
        || core.needs_media_rule_evaluation()
        || needs_animated_style_update(document)
        || core.counter_style_scopes_need_update()
        || !styles_resolve_against_current_viewport(document)
        || !non_author_sheets_are_recorded(document)
        || core.has_flown_style_update()
        || !embedding_chain_is_settled(main_thread, document)
    {
        return None;
    }

    let mut chain = SmallVec::<[u32; 16]>::new();
    let mut target_is_display_none = false;
    let mut current = Some(target.element);
    while let Some(element) = current {
        let parent = element.parent().filter(|parent| parent.is_element());
        // NB: A child of a shadow host inherits through the slot it is assigned to in the host's shadow tree, which this
        //     walk of the light tree does not see, so its read takes the slow path.
        if parent.is_some_and(|parent| parent.shadow_root().is_some()) {
            return None;
        }
        let style_node = element.style_node_id()?;
        let style = as_element(main_thread, element)
            .installed_style()
            .filter(|style| !is_in_display_none_subtree(style))?;
        if ComputedValuesView::of(&style.payloads).display().is_none() {
            if element != target.element || target.pseudo_element.is_some() {
                return None;
            }
            target_is_display_none = true;
        }
        chain.push(style_node.raw());
        current = parent;
    }
    if unpublished_writes_may_affect_chain(host, read, &chain)
        || (document.cpp_flags().has(CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING)
            && !pending_arrivals_cannot_affect_chain(host, read, &chain))
    {
        return None;
    }
    Some(mode != FfiStyleUpdateMode::StopAtDisplayNone || !target_is_display_none)
}

fn update_style_for_read(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
    target: AbstractElement,
    mode: FfiStyleUpdateMode,
) -> bool {
    let element = target.element;
    if !element.is_connected() {
        return false;
    }
    track_document_tree(main_thread, document);

    if mode != FfiStyleUpdateMode::Normal
        && (target.pseudo_element.is_none() || target.is_synthetic_pseudo_element())
        && (!host_of(document).engine_memo().needs_pass_for_read.get() || is_running_update_layout(document))
    {
        // OPTIMIZATION: When nothing style-related is pending anywhere that could affect this document, nothing below
        //               runs a style update, and the scan of the inheritance chain answers the read directly where the
        //               chain has style throughout, or a display:none element stops the read above every element without.
        if element.style_node_id().is_some()
            && !has_style_work_a_read_waits_for(main_thread, document, read)
            && embedding_chain_is_settled(main_thread, document)
        {
            let answer = reaction_application::read_settled_inheritance_chain(
                main_thread,
                document,
                read,
                first_element_of_inheritance_chain(main_thread, target),
                mode,
            );
            if answer != TargetedStyleAnswer::NeedsStyleUpdate {
                return has_style_after_read(main_thread, target, answer);
            }
        }
        if let Some(has_style) = read_style_beside_pending_work(main_thread, document, read, target, mode) {
            return has_style;
        }
    }

    // A read of an element in a display:none subtree may be answered by the children waiting to arrive there.
    let hidden_child_arrivals = if document.cpp_flags().has(CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING)
        && has_inclusive_ancestor_hidden_by_display_none(main_thread, element)
    {
        HiddenChildArrivals::TakeIn
    } else {
        HiddenChildArrivals::MayWait
    };
    take_in_pending_style_arrivals(
        main_thread,
        host_of(document),
        document,
        hidden_child_arrivals,
        read,
        true,
    );
    update_styles_of_moved_highlights(main_thread, document);
    in_style_update(main_thread, document, |main_thread| {
        let embedding_layout_was_stale = update_embedding_document(main_thread, document);

        // NB: A document without a browsing context (for example, one from createHTMLDocument()) has no rendering
        //     opportunities to publish its elements to the style engine. A targeted read runs its transaction here, so
        //     the engine has the facts it matches the read element and its ancestors against.
        let core = document.document_core();
        if core.has_browsing_context() || !core.created_for_appropriate_template_contents() {
            in_stabilization_epoch(main_thread, document, |main_thread| {
                let ran_style_update = run_style_updates_of_read(main_thread, document, read);
                read_style(
                    main_thread,
                    document,
                    read,
                    target,
                    mode,
                    embedding_layout_was_stale,
                    ChainReadUpdates::Allowed { ran_style_update },
                )
            })
        } else {
            read_style(
                main_thread,
                document,
                read,
                target,
                mode,
                embedding_layout_was_stale,
                ChainReadUpdates::NotAllowed,
            )
        }
    })
}

/// Answers whether the layout of the document that holds the container of `document` was stale.
fn update_embedding_document(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> bool {
    // OPTIMIZATION: An embedding chain with no style or layout work anywhere has nothing to bring up to date, and a
    //               style and layout update of a settled document still publishes its whole environment to find that
    //               out. A page that focuses elements in a frame asks this once per focus.
    let Some(container) = embedding_container(document) else {
        return false;
    };
    if embedding_chain_is_settled(main_thread, document) {
        return false;
    }
    let embedding_document = container.document();
    // The container's style is the embedding document's own read, in which the style update that flew for the embedding
    // document lands first.
    let (_, read) = begin_layout_read(embedding_document);
    drain_flown_style_update(main_thread, embedding_document, read);
    update_style_for_read(
        main_thread,
        embedding_document,
        read,
        AbstractElement::of_element(container),
        FfiStyleUpdateMode::OnlyIfNeeded,
    );
    let layout_was_stale = !layout_is_up_to_date(embedding_document);
    update_layout(
        main_thread,
        embedding_document,
        UpdateLayoutReason::ChildDocumentStyleUpdate,
    );
    layout_was_stale
}

/// Answers whether any ran. A reentrant layout read leaves what is pending untouched.
fn run_style_updates_of_read(main_thread: &mut MayRunScript<'_>, document: NodeRef, read: &BegunRead) -> bool {
    update_viewport_rect(document);

    let core = document.document_core();
    if transaction::has_pending(document, read) || core.needs_media_rule_evaluation() {
        note_style_stabilization_has_style_reactions(document);
    }

    // Media query evaluation can enqueue normal style invalidations, so do it before deciding what pending invalidation
    // work needs to run.
    evaluate_media_rules_if_needed(main_thread, document);

    let is_running_update_layout = is_running_update_layout(document);
    let can_run_style_update =
        !is_running_update_layout && (!core.has_completed_style_update() || transaction::has_pending(document, read));
    if !can_run_style_update {
        sample_effects_needing_style_update(main_thread, document);
    }
    // NB: A style update stops after a number of passes with what they fed back still pending, as a chain of custom
    //     property animations does that moves one level per pass. The read wants them all.
    let stopped_passes = || statistics(document).pass_guard_hits;
    let mut stopped_before = stopped_passes();
    let mut update = can_run_style_update
        || (!is_running_update_layout
            && (transaction::has_pending(document, read) || host_of(document).engine_memo().needs_pass_for_read.get()));
    let ran_style_update = update;
    while update {
        update_style_once(main_thread, document, read, StyleUpdateKind::ElementRead);
        update = stopped_passes() != std::mem::replace(&mut stopped_before, stopped_passes())
            && transaction::has_pending(document, read)
            && !is_at_style_stabilization_bound(document, read);
    }
    ran_style_update
}

/// Whether a read of the style of an element can run style updates for what it finds pending.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChainReadUpdates {
    Allowed { ran_style_update: bool },
    NotAllowed,
}

/// Answers a read of the style of `target` once the style updates it waits for have run, from the chain of elements it
/// inherits through in the flat tree, re-cascading from the rootmost stale one on the path back down to it.
fn read_style(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
    target: AbstractElement,
    mode: FfiStyleUpdateMode,
    embedding_layout_was_stale: bool,
    updates: ChainReadUpdates,
) -> bool {
    // Element-backed pseudo-elements read their computed style from the element that backs them (for example,
    // ::details-content reads from the slot inside the details element's UA shadow tree). Close the originating element's
    // transaction before redirecting to the backing element, which can consume feedback from that transaction and is not
    // in the originating element's inheritance chain.
    if let Some(referenced) = target
        .pseudo_element
        .and_then(|pseudo_element| referenced_element(target.element, pseudo_element))
    {
        return update_style_for_read(
            main_thread,
            document,
            read,
            AbstractElement::of_element(referenced),
            mode,
        );
    }

    if updates == (ChainReadUpdates::Allowed { ran_style_update: true })
        && mode != FfiStyleUpdateMode::OnlyIfNeeded
        // NB: An element moved below a display:none element holds the record it had where it stood.
        && target
            .installed_style(main_thread)
            .is_some_and(|style| !is_in_display_none_subtree(style))
        && !has_inclusive_ancestor_hidden_by_display_none(main_thread, target.element)
    {
        return true;
    }

    let read_inheritance_chain = |main_thread: &mut MayRunScript<'_>| {
        let style_computer = &host_of(document).engine_memo().style_computer;
        style_computer.begin_inheritance_chain_read();
        let first = first_element_of_inheritance_chain(main_thread, target);
        let (answer, invalidation) = reaction_application::update_style_for_inheritance_chain(
            main_thread,
            document,
            read,
            first,
            mode,
            embedding_layout_was_stale,
        );
        apply_document_style_invalidation(main_thread, document, invalidation);
        style_computer.end_inheritance_chain_read();
        answer
    };
    let mut answer = read_inheritance_chain(main_thread);
    // NB: An element of the chain would read an input the next style update has yet to take: one recorded beside the last
    //     style update above, or as the style of an element above it on the chain was installed. A style update takes it,
    //     and the chain is read again. A read that cannot run one, or that still finds input pending after these rounds,
    //     answers what the element holds.
    const STYLE_UPDATE_ROUNDS_OF_A_CHAIN_READ: usize = 4;
    let mut round = 0;
    while answer == TargetedStyleAnswer::NeedsStyleUpdate {
        if round == STYLE_UPDATE_ROUNDS_OF_A_CHAIN_READ
            || updates == ChainReadUpdates::NotAllowed
            || is_running_update_layout(document)
            || is_at_style_stabilization_bound(document, read)
        {
            ak::dbgln!("Style read of an element answers the style it holds, with style input still pending");
            answer = TargetedStyleAnswer::HeldStyle;
            break;
        }
        update_style_once(main_thread, document, read, StyleUpdateKind::ElementRead);
        answer = read_inheritance_chain(main_thread);
        round += 1;
    }
    has_style_after_read(main_thread, target, answer)
}
