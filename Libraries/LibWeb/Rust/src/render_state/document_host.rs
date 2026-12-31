/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the host keeps of a document's render state, which the render owner holds: its name, the frame that may fly
//! beside the host, and what the host reads between the jobs it hands the owner.

use super::clock::{ClockPlan, ClockTicks, CommittedFrame};
use super::owner::{self, DocumentId, SharedWithHost, StateSeed};
use super::wait::{BegunRead, NodeRead};
use super::{
    ArenaChange, ArenaFacts, ChangeQueue, EngineFacts, ForcedRead, Landing, Moves, NoFrameInFlight, Owed, RenderState,
    RenderWait, RowWrite, StateFacts, on_render_side, post_to_render_side,
};
use crate::css::style::rule_writes::{PublishedRules, RuleWrite};
use crate::css::style::style_job::{SealedStyleInputs, StyleJobAnswer};
use crate::css::style::tree::StyleNodeID;
use crate::css::transition::HoverTransitions;
use crate::layout::row_reads::{MeasuredOverflow, RowIdentities, RowSnapshot, RowStyles};
use crate::layout::tree_update_marks::{LayoutTreeUpdateMarkWrite, LayoutTreeUpdateMarks};
use crate::layout::{FlownRound, HostTables, RowsVersion};
use crate::painting::paint_read::PaintSource;
use crate::painting::record::recorder_state::PageRectMemo;
use crate::painting::recording_slot::{RecordingAnswer, RecordingSlot};
use crate::painting::vector_image_cache::VectorImageKey;
use crate::painting::vector_image_records::VectorImageRecords;
use crate::painting::visual_animation::VisualAnimation;
use crate::render_state::TaskBoundary;
use crate::stage_thread::InFlight;
use libcompositing_rust::scrolling::ScrollStateSnapshot;
use libgfx_rust::FloatPoint;
use std::cell::{Cell, RefCell, RefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// The boundary events a hover a rendering update kept owes: where the pointer was, in the context's device pixels, or
/// none where it left the context, and the element the lane's hover put the hover on there, or nothing, where the lane
/// took that move.
#[derive(Clone, Copy)]
pub(super) struct HoverOwed {
    pub(super) pointer: Option<FloatPoint>,
    pub(super) target: Option<Option<StyleNodeID>>,
}

/// The host's side of one document's render state: the name the render owner holds the state by, the frame that may
/// fly beside the host, the host tables the host answers layout through, and what the document keeps of its display
/// list recordings, which are made on the host's thread from the frame the render state publishes. The host's document
/// owns it, and it lives on the host's thread.
///
/// The host's entries call into each other, so it is only ever shared: everything a call may change sits in a cell, and
/// the rows are handed out by reference count, so a call that publishes them again frees none an outer call still reads.
pub struct DocumentHost {
    /// The name the render owner holds the document's render state by.
    document: DocumentId,
    /// What the owner makes the state from, until the host's first job hands it over.
    seed: Cell<Option<StateSeed>>,
    /// The frame that flies beside the host, until the host takes it in.
    away: RefCell<Option<InFlight<Landing>>>,
    /// How deep the document's style tree may be once the frame in flight applied what it flies with, where the host
    /// takes the frame back to run it itself.
    away_tree_depth: Cell<u32>,
    /// Whether the host waits for the frame: it flies, or a layout round that flew with it is not paid yet. The host's
    /// scopes of a read and its document's layout read it where it is (see [`document_host_read_scope_view`]).
    waits_for_frame: Cell<bool>,
    host_tables: HostTables,
    recording: RefCell<RecordingSlot>,
    /// The rows the render state published last, which the host reads between its jobs.
    rows: RefCell<Option<Rc<RowSnapshot>>>,
    /// The reactions of the style update the host took last, which it reads until it ends the transaction.
    style_update: RefCell<Option<StyleJobAnswer>>,
    /// The step the host last read from the style update, by element, with the first sample of the transitions it
    /// starts, which the sample the host takes next reads.
    fresh_transition_sample: Cell<Option<(u32, std::sync::Arc<crate::css::transition::DecidedMove>)>>,
    /// The absolute rects the host's reads of the rows computed, kept for as long as the geometry they were computed
    /// from stays.
    page_rects: RefCell<PageRectMemo>,
    /// What the render state shares with the host.
    shared: SharedWithHost,
    /// The compositor animations the document's effects published in the current update pass, which the host hands
    /// the render state as the pass ends.
    compositor_animations: RefCell<Vec<VisualAnimation>>,
    /// Whether the visual context tree currently holds any published compositor animations.
    has_published_compositor_animations: Cell<bool>,
    /// Whether the host scrolled a box since the last layout update, in a document that may have boxes laid out with
    /// position options.
    scrolled_since_layout_update: Cell<bool>,
    /// Where the document's boxes are scrolled to, as the host refreshed it last: what its queries map through, and its
    /// frames take to the compositor. It is handed out by reference count, as the rows are.
    scroll_state: RefCell<Rc<ScrollStateSnapshot>>,
    /// The visual context trees the viewport mappings the host hands C++ map through.
    viewport_mapping_trees: RefCell<crate::painting::viewport_mapping::ViewportMappingTrees>,
    /// What the document shows where it is an SVG image's.
    vector_image: RefCell<Option<Arc<crate::painting::vector_image_cache::VectorImage>>>,
    /// The rendering of the SVG image the host draws, or drew last.
    held_vector_image: RefCell<Option<(VectorImageKey, Arc<VectorImageRecords>)>>,
    /// What the host's scopes of a read lend the entries they call.
    begun_read: BegunRead,
    /// The writes the host queued that the render state has not applied yet, in the order the host made them.
    changes: ChangeQueue,
    /// The style update that flew with the frame, from its landing until the host has drained its reactions.
    flown_style: RefCell<Option<FlownStyle>>,
    /// Whether a job applied writes of the host since the style update that flew landed, and before the host drained it.
    applied_writes_beside_flown_style: Cell<bool>,
    /// Whether the paint and hit testing properties the document prepared last were prepared from the render state as it
    /// is: nothing was written to it since, queued, in place or by a job. Preparing them again would find nothing
    /// to do.
    paint_preparation_is_current: Cell<bool>,
    /// What the next preparation of the paint and hit testing properties owes, and what the ones before left for the
    /// document's frames.
    paint_preparation: crate::painting::paint_passes::PaintPreparationNotes,
    /// The layout round that flew with the frame, from its landing until the host's next layout update pays it.
    flown_round: RefCell<Option<FlownRound>>,
    /// Whether a job of the host runs, whose host callbacks see rows it freed and the host has not heard of yet.
    in_job: Cell<bool>,
    /// Whether the host streamed writes to the render state since its last job or frame, which bring back what they owe
    /// the host and the marks they made.
    streamed: Cell<bool>,
    /// The streams of writes the host posted to the render state that it may still take back, in the order it posted
    /// them.
    streams: RefCell<Vec<crate::stage_thread::Reclaimable<StreamedWrites>>>,
    /// The document's layout tree update marks, which the host lends the render owner's jobs.
    marks: RefCell<HostMarks>,
    /// The rules the host published to each of its document's style sheets.
    published_rules: PublishedRules,
    /// The compiled programs the document's sheets share.
    shared_compiled_sheets: crate::css::style::shared_sheets::SharedCompiledSheets,
    non_author_sheets: crate::css::style::non_author_sheets::NonAuthorSheets,
    sheet_inputs: crate::css::style::sheet_input::SheetInputs,
    /// What the host learned of its document's style engine.
    engine_memo: crate::css::style::engine_calls::EngineMemo,
    /// The facts of the render state as the host's last job or frame left it, which a frame in flight forgets.
    facts: Cell<Option<StateFacts>>,
    /// The attribute names whose value text the engine's selectors read, as the host's last job or frame left them.
    selector_value_text_names: RefCell<crate::css::style::SelectorAttributeNames>,
    /// The attribute names the engine's selectors test in any way, as its last job left them.
    selector_tested_attribute_names: RefCell<crate::css::style::SelectorAttributeNames>,
    /// What an arrival has to carry to reach a `:has()` anchor, as its last job left it.
    relational_arrival_keys: RefCell<std::sync::Arc<crate::css::style::RelationalArrivalKeys>>,
    /// The ticks the render clock hands the lanes of the document's presented frames.
    ticks: Arc<ClockTicks>,
    /// The steps the hover of the lanes decided that the last rendering update took in, which the host runs as the lanes
    /// do from then.
    lane_transitions: RefCell<Vec<Arc<HoverTransitions>>>,
    /// Whether the host is taking over transitions the hover of the lane started, as it changes the animations it runs.
    adopts_lane_transitions: Cell<bool>,
    /// Whether the frame in flight waits for a test to release it.
    frame_held_for_testing: Cell<bool>,
    /// Whether a read that waits for the frame in flight has it run the layout round it has not begun.
    keeps_unbegun_round: Cell<bool>,
    /// Whether a box of the document other than its viewport was ever scrolled.
    may_have_scrolled_boxes: Cell<bool>,
    /// See [`Self::has_skipped_contents_laid_out`].
    has_skipped_contents_laid_out: Cell<bool>,
    /// See [`Self::elements_relevant_for_their_contents`].
    elements_relevant_for_their_contents: RefCell<Vec<StyleNodeID>>,
    /// The root and the sealed document computation inputs of the last style update the host took or let fly,
    /// which the hover of a lane takes its own transactions with.
    style_inputs: RefCell<Option<(StyleNodeID, Arc<SealedStyleInputs>)>>,
    /// The element the host asked the engine's hover to move to last: the one the events of the last mouse move it
    /// handled hovered, as the engine's hover follows it through tree changes.
    hover_target: Cell<Option<StyleNodeID>>,
    /// Where the compositor said the pointer went last as a rendering update took the lanes in, and the element a lane's
    /// hover put the hover on there, if one did: the boundary events of the move the host fires where it handles no
    /// mouse move first.
    hover_events_owed: Cell<Option<HoverOwed>>,
    /// The input event id of the newest pointer move the host knows of: the newest mouse event it handled, or the
    /// newest move the compositor told the render clock of as the host took in what the lanes did.
    newest_pointer_input_event: Cell<u64>,
    /// The last pointer move a tick of the lanes took that the last rendering update took in, which the mouse event of
    /// that move goes by: the host drops older moves' events.
    lane_move: Cell<Option<super::clock::LaneMove>>,
    /// The serial number of the last rendering update that took the lanes in, until it, or an update after it, seals its
    /// plan.
    lanes_taken_in: Cell<Option<u64>>,
    /// Whether the last plan the host sealed was one, which the lanes may still follow: with none, they do nothing.
    lanes_planned: Cell<bool>,
}

/// Writes the host streamed to the render state, with what the state is made from where they are the first.
struct StreamedWrites {
    changes: Vec<ArenaChange>,
    seed: Option<StateSeed>,
}

/// Pays what the writes a job applied owe the host, which only [`DocumentHost::pay`] makes.
pub(crate) struct OwedWorkPayment {
    _private: (),
}

const OWED_WORK_PAYMENT: OwedWorkPayment = OwedWorkPayment { _private: () };

/// The layout tree update marks of a host's document: here, between the render owner's jobs, or lent to a job.
struct HostMarks {
    /// The document's marks, unless a job or the frame in flight has them.
    here: Option<LayoutTreeUpdateMarks>,
    /// The marks the host made beside the frame in flight that has the document's, which answer the host's questions
    /// about marks meanwhile: a mark made before the frame flew reads as unset there, which at most makes a mark reach
    /// further than it had to.
    beside_flight: LayoutTreeUpdateMarks,
    /// The writes the host made beside the frame, which the document's marks take once it lands.
    written_beside_flight: Vec<LayoutTreeUpdateMarkWrite>,
    /// The marks as the style update that landed last left them, until the host drains it: a host that sets its writes
    /// aside goes on from them.
    as_style_flew: Option<MarksAsStyleFlew>,
    /// The writes of marks the host set aside with its other writes as it drained a style update.
    set_aside: Vec<LayoutTreeUpdateMarkWrite>,
}

struct MarksAsStyleFlew {
    marks: LayoutTreeUpdateMarks,
    /// The writes the host made to them since the update flew, in order.
    written_since: Vec<LayoutTreeUpdateMarkWrite>,
}

/// A style update that flew with the frame and has landed, or whose reactions the host drains. The style writes the
/// host queued beside it reach the render state only behind its drain.
enum FlownStyle {
    /// What the transaction answered.
    Landed(Box<StyleJobAnswer>),
    /// The host drains the transaction's reactions.
    Draining,
}

/// Whether a frame in flight that the host waits for skips the layout round it has not begun.
#[derive(Clone, Copy)]
enum SkipsUnbegunRound {
    Yes,
    No,
}

impl DocumentHost {
    fn new() -> Self {
        let shared = SharedWithHost::new();
        let document = DocumentId::mint();
        Self {
            document,
            seed: Cell::new(Some(StateSeed { shared: shared.clone() })),
            shared,
            away: RefCell::default(),
            away_tree_depth: Cell::new(0),
            waits_for_frame: Cell::new(false),
            host_tables: HostTables::default(),
            recording: RefCell::default(),
            rows: RefCell::default(),
            style_update: RefCell::default(),
            fresh_transition_sample: Cell::default(),
            page_rects: RefCell::default(),
            compositor_animations: RefCell::default(),
            has_published_compositor_animations: Cell::new(false),
            scrolled_since_layout_update: Cell::new(false),
            scroll_state: RefCell::default(),
            viewport_mapping_trees: RefCell::default(),
            vector_image: RefCell::default(),
            held_vector_image: RefCell::default(),
            begun_read: BegunRead::of_host(),
            changes: ChangeQueue::default(),
            flown_style: RefCell::default(),
            applied_writes_beside_flown_style: Cell::new(false),
            paint_preparation_is_current: Cell::new(false),
            paint_preparation: Default::default(),
            flown_round: RefCell::default(),
            in_job: Cell::new(false),
            streamed: Cell::new(false),
            streams: RefCell::default(),
            marks: RefCell::new(HostMarks {
                here: Some(LayoutTreeUpdateMarks::default()),
                beside_flight: LayoutTreeUpdateMarks::default(),
                written_beside_flight: Vec::new(),
                as_style_flew: None,
                set_aside: Vec::new(),
            }),
            published_rules: PublishedRules::default(),
            shared_compiled_sheets: Default::default(),
            non_author_sheets: Default::default(),
            sheet_inputs: Default::default(),
            engine_memo: Default::default(),
            facts: Cell::new(None),
            selector_value_text_names: RefCell::default(),
            selector_tested_attribute_names: RefCell::default(),
            relational_arrival_keys: RefCell::default(),
            ticks: ClockTicks::new(document),
            lane_transitions: RefCell::default(),
            adopts_lane_transitions: Cell::default(),
            frame_held_for_testing: Cell::default(),
            keeps_unbegun_round: Cell::default(),
            may_have_scrolled_boxes: Cell::default(),
            has_skipped_contents_laid_out: Cell::default(),
            elements_relevant_for_their_contents: RefCell::default(),
            style_inputs: RefCell::default(),
            hover_target: Cell::default(),
            hover_events_owed: Cell::default(),
            newest_pointer_input_event: Cell::default(),
            lane_move: Cell::default(),
            lanes_taken_in: Cell::default(),
            lanes_planned: Cell::default(),
        }
    }

    /// Queues the output of a recording that the host published or that presented itself for the render state.
    pub(crate) fn take_in_recording(
        &self,
        output: Arc<crate::painting::record::RecordingOutput>,
        publishes_recording: bool,
    ) {
        self.queue_change(ArenaChange::Paint(
            crate::painting::paint_changes::PaintChange::TakeInRecording {
                output,
                publishes_recording,
            },
        ));
    }

    /// A host with a render state, for a unit test.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new()
    }

    /// A read of the host's document the test begins, and never ends.
    #[cfg(test)]
    pub(crate) fn read_for_test(&self) -> &BegunRead {
        &self.begun_read
    }

    pub(crate) fn host_tables(&self) -> &HostTables {
        &self.host_tables
    }

    /// The rules the host published to each of its document's style sheets, which it reads in place of the engine's.
    pub(crate) fn published_rules(&self) -> &PublishedRules {
        &self.published_rules
    }

    pub(crate) fn shared_compiled_sheets(&self) -> &crate::css::style::shared_sheets::SharedCompiledSheets {
        &self.shared_compiled_sheets
    }

    pub(crate) fn non_author_sheets(&self) -> &crate::css::style::non_author_sheets::NonAuthorSheets {
        &self.non_author_sheets
    }

    pub(crate) fn sheet_inputs(&self) -> &crate::css::style::sheet_input::SheetInputs {
        &self.sheet_inputs
    }

    /// The style atoms of the process, which the host interns names in.
    pub(crate) fn style_atoms(&self) -> &std::sync::Arc<crate::css::style::ProcessAtoms> {
        &self.shared.style_atoms
    }

    /// What the host learned of its document's style engine.
    pub(crate) fn engine_memo(&self) -> &crate::css::style::engine_calls::EngineMemo {
        &self.engine_memo
    }

    /// Writes `change` to the document's render state, before anything that reads what it changes: the render owner
    /// applies it ahead of the host's next job. A write never reaches the render state as the host makes it.
    pub(crate) fn queue_change(&self, change: ArenaChange) {
        crate::css::style::host_atoms::note_attr_names_read_by_change(self, &change);
        if change.stales_paint_preparation() {
            self.note_render_state_write();
        }
        if let ArenaChange::Style(change) = &change
            && !change.only_keeps_records_alive()
        {
            self.engine_memo.follow(change);
        }
        self.changes
            .push(change, |queued| self.engine_memo.follow_queued(queued));
        self.stream_writes_if_due();
    }

    /// Publishes what the host wrote of its elements since its last barrier, where it wrote anything: the barrier the
    /// render state takes the host's projection rows at, behind the writes the host queued before. Each queued write the
    /// render state applies reads the rows as of the barrier before it.
    pub(crate) fn publish_element_writes(&self) {
        if let Some(publication) = self.engine_memo.take_publication() {
            self.queue_change(ArenaChange::Engine(
                crate::css::style::engine_calls::EngineWrite::Publish(Box::new(publication)),
            ));
        }
    }

    /// How many writes the host queues before it streams them to the render state.
    const STREAMED_WRITES: usize = 256;

    /// Streams the writes the host queued to the render state, once a batch of them is due, where nothing keeps them
    /// queued: the render owner applies them beside the host's task, behind the jobs and frames handed to it before,
    /// rather than in the host's next job. What they owe the host and the marks they make wait for that job.
    fn stream_writes_if_due(&self) {
        if self.changes.len() < Self::STREAMED_WRITES || !self.may_stream_writes() {
            return;
        }
        let changes = self.changes.take_for_stream();
        self.post_stream(changes);
    }

    /// Streams `changes`, taken from the queue, to the render state, which applies them beside the host's task unless
    /// the host takes them back first. The first writes the host streams make the render state, as a job would, so that
    /// the writes of a document's first task are applied beside it rather than all in its first job.
    fn post_stream(&self, changes: Vec<ArenaChange>) {
        self.streamed.set(true);
        let (document, seed) = (self.document, self.seed.take());
        if cfg!(test) {
            return post_to_render_side(move || {
                super::clock::note_host_write(document);
                owner::with_state(document, seed, |state| state.apply_streamed(changes));
            });
        }
        let stream = crate::stage_thread::render_thread().post_reclaimable(
            StreamedWrites { changes, seed },
            move |mut claim| {
                // NB: The stream claims its writes holding the slot, so a host that takes back the streams not claimed
                //     yet orders its job after every one that was.
                owner::hold(|| {
                    let Some(StreamedWrites { changes, seed }) = claim.claim() else {
                        return;
                    };
                    super::clock::note_host_write(document);
                    owner::with_state(document, seed, |state| state.apply_streamed(changes));
                });
            },
        );
        let mut streams = self.streams.borrow_mut();
        streams.retain(|stream| !stream.is_taken());
        streams.push(stream);
    }

    /// Takes back the writes of every stream the render state has not begun to apply, in front of the writes queued
    /// since: a job the host runs applies them itself, rather than waiting for the Render thread to wake for them.
    fn take_back_streams(&self) {
        // NB: The streams are taken back from the last one posted: the Render thread claims them first to last, so
        //     once one is claimed every one before it is, and a stream it claims meanwhile still comes before those
        //     taken back, which the job applies after it.
        let streams = std::mem::take(&mut *self.streams.borrow_mut());
        let mut taken_back = Vec::new();
        for stream in streams.iter().rev() {
            let Some(writes) = stream.reclaim() else {
                break;
            };
            taken_back.push(writes);
        }
        let mut changes = Vec::new();
        for StreamedWrites {
            changes: mut streamed,
            seed,
        } in taken_back.into_iter().rev()
        {
            if let Some(seed) = seed {
                self.seed.set(Some(seed));
            }
            changes.append(&mut streamed);
        }
        if !changes.is_empty() {
            self.changes.take_back_streamed(changes);
        }
    }

    /// Commits the rendering update's frame to the render owner, spending `read`, and goes on: the owner applies the
    /// writes the host queued, samples the frame as `commit` says, and hands it to the Paint thread, which records and
    /// presents it beside the host. Answers the flight the recording's answer lands in.
    pub(crate) fn commit_rendering_update(
        &self,
        read: &BegunRead,
        commit: CommittedFrame,
    ) -> InFlight<RecordingAnswer> {
        self.take_frame_in(read);
        self.publish_element_writes();
        // Writes the host may not stream beside its task the owner applies in a job first, which the frame reads as a
        // read would.
        let changes = match self.may_stream_writes() {
            true => self.changes.take_for_stream(),
            false => {
                self.run(read, false, |_| ());
                Vec::new()
            }
        };
        if !changes.is_empty() {
            self.streamed.set(true);
        }
        let (document, seed) = (self.document, self.seed.take());
        let ticks = Arc::clone(&self.ticks);
        crate::stage_thread::render_thread().submit_relayed(move |relay| {
            if !changes.is_empty() {
                super::clock::note_host_write(document);
            }
            owner::with_state(document, seed, |state| {
                if !changes.is_empty() {
                    state.apply_streamed(changes);
                }
                commit.sample(state, relay, &ticks);
            });
        })
    }

    /// Whether the render state may apply the writes the host queued now: no job runs, as a host callback of one does,
    /// no frame flies or waits to be taken in, and the host reads the state as of its writes.
    fn may_stream_writes(&self) -> bool {
        if self.in_job.get()
            || self.away.borrow().is_some()
            || self.waits_for_frame.get()
            || self.flown_style.borrow().is_some()
            || self.changes.sets_writes_aside()
        {
            return false;
        }
        cfg!(test) || !owner::is_held_here()
    }

    /// Streams the writes the host queued to the render state now, however few, where nothing keeps them queued, making
    /// the state where no job made it yet. The render owner applies them beside the host's task, so the host's next job
    /// finds them applied rather than waiting on them.
    pub(crate) fn stream_writes_now(&self) {
        if !self.may_stream_writes() {
            return;
        }
        self.publish_element_writes();
        let changes = self.changes.take_for_stream();
        if changes.is_empty() {
            return;
        }
        self.post_stream(changes);
    }

    /// Notes that the document's render state is written, which leaves the paint and hit testing properties prepared
    /// from it stale.
    pub(super) fn note_render_state_write(&self) {
        self.paint_preparation_is_current.set(false);
    }

    /// Writes `write` to the document's style sheets in its style engine, behind the writes queued before it.
    pub(crate) fn write_rules(&self, write: RuleWrite) {
        let may_move_selectors = !self.knows_selectors_ask_the_same_after(&write);
        self.queue_change(ArenaChange::Rule {
            write,
            may_move_selectors,
        });
    }

    /// Whether the host knows what the engine's selectors ask of it, and that they ask the same once the engine has
    /// applied `write`.
    ///
    /// OPTIMIZATION: Only the selector lists the engine publishes add to what its selectors ask, by what each asks. The
    ///               sheets of a component often ask nothing new, so the host that publishes them as the first instance
    ///               arrives still knows which attributes nothing reads for the instances that follow.
    fn knows_selectors_ask_the_same_after(&self, write: &RuleWrite) -> bool {
        let Some(facts) = self.facts_where(|moves| !moves.selectors) else {
            return false;
        };
        !write.may_ask_more_of_selectors_than(&crate::css::style::selector_analysis::KnownSelectorAsks {
            tested_attribute_names: &self.selector_tested_attribute_names.borrow(),
            attribute_value_text_names: &self.selector_value_text_names.borrow(),
            test_local_link: facts.selectors_test_local_link,
            test_validity: facts.selectors_test_validity,
            relational_arrival_keys: &self.relational_arrival_keys.borrow(),
        })
    }

    /// Takes the writes the host queued, for a frame that flies with them to the render owner. The style writes queued
    /// beside a frame that flies with a style update wait for its drain.
    pub(super) fn take_queued_changes_for_flight(&self, with_style: bool) -> Vec<ArenaChange> {
        debug_assert!(!self.has_flown_style(), "one frame of a document flies at a time");
        self.publish_element_writes();
        self.changes.take_for_flight(with_style)
    }

    /// Pays what the writes a job or a frame applied owe the host, now that the host has it back.
    fn pay(
        &self,
        Owed {
            work,
            deferred_inputs,
            released_style_nodes,
            facts,
            selector_value_text_names,
            selector_tested_attribute_names,
            relational_arrival_keys,
        }: Owed,
    ) {
        self.engine_memo.take_back_released_style_nodes(&released_style_nodes);
        self.facts.set(Some(facts));
        *self.selector_value_text_names.borrow_mut() = selector_value_text_names;
        let tested_attribute_names_moved = !std::sync::Arc::ptr_eq(
            &self.selector_tested_attribute_names.borrow(),
            &selector_tested_attribute_names,
        );
        *self.selector_tested_attribute_names.borrow_mut() = selector_tested_attribute_names;
        if tested_attribute_names_moved {
            crate::css::style::host_atoms::forget_attribute_names_known_unread(self);
        }
        *self.relational_arrival_keys.borrow_mut() = relational_arrival_keys;
        self.engine_memo
            .deferred
            .borrow_mut()
            .follow_job(deferred_inputs, !self.changes.is_empty());
        // SAFETY: The host has its job or frame back, on its document's thread, or on the render owner in a host
        // callback of a job the host waits for, as every host callback runs.
        let mut main_thread = unsafe { crate::stage::from_ffi_entry(&OWED_WORK_PAYMENT, self) };
        for work in work {
            work.pay(&mut main_thread);
        }
    }

    /// Notes how deep the document's style tree may be once the frame about to fly applied what it flies with.
    pub(super) fn note_flight_tree_depth(&self, tree_depth: u32) {
        self.away_tree_depth.set(tree_depth);
    }

    /// Lets the frame fly beside the host, in the job `flight` submits to the owner with the document's name, until the
    /// host drains the reactions of the style update it flies with. `flight` also answers whether a test holds it.
    pub(super) fn let_frame_fly(
        &self,
        flight: impl FnOnce(DocumentId, Option<StateSeed>, Option<LayoutTreeUpdateMarks>) -> (InFlight<Landing>, bool),
    ) {
        self.facts.set(None);
        self.streamed.set(false);
        let (flight, held_for_testing) = flight(self.document, self.seed.take(), self.lend_marks());
        self.frame_held_for_testing.set(held_for_testing);
        self.keeps_unbegun_round.set(false);
        let previous = self.away.borrow_mut().replace(flight);
        assert!(previous.is_none(), "one frame of a document flies at a time");
        self.note_frame_wait();
    }

    /// Takes the frame in flight in, where one flies, waiting for it to land, spending `read`: only a read waits for a
    /// frame.
    #[inline]
    fn take_frame_in(&self, read: impl RenderWait) {
        if self.away.borrow().is_some() {
            let skips_unbegun_round = if self.keeps_unbegun_round.get() {
                SkipsUnbegunRound::No
            } else {
                SkipsUnbegunRound::Yes
            };
            self.land(read.into_forced_read(), skips_unbegun_round);
        }
    }

    /// Takes the frame in flight in, where one flies, waiting for the whole of it, its layout round included.
    fn take_whole_frame_in(&self, read: impl RenderWait) {
        if self.away.borrow().is_some() {
            self.land(read.into_forced_read(), SkipsUnbegunRound::No);
        }
    }

    /// Hands `adopt` each of the transitions the hover of the lane leaves elements running that the host has yet to run
    /// as the lane does, which it runs from now on. What that changes of the host's animations is what the lane samples
    /// already, so the animations of its plan stand.
    pub(crate) fn adopt_lane_transitions(&self, mut adopt: impl FnMut(&HoverTransitions)) {
        self.adopts_lane_transitions.set(true);
        let lane_transitions = std::mem::take(&mut *self.lane_transitions.borrow_mut());
        for transitions in lane_transitions {
            adopt(&transitions);
        }
        self.adopts_lane_transitions.set(false);
    }

    /// Notes that script changed an animation of the document, or that its viewport changed: the animations of the
    /// plans sealed before no longer stand.
    pub(crate) fn note_animation_change(&self) {
        if !self.adopts_lane_transitions.get() {
            self.ticks.note_animation_change();
        }
    }

    /// Keeps the root and the sealed inputs of a style update the host takes or lets fly, for the hover of a lane
    /// to take its own with.
    pub(crate) fn keep_style_inputs(&self, root: StyleNodeID, inputs: Arc<SealedStyleInputs>) {
        *self.style_inputs.borrow_mut() = Some((root, inputs));
        self.engine_memo.needs_pass_for_read.set(false);
    }

    /// The root and the sealed inputs of the last style update the host took or let fly.
    pub(crate) fn style_inputs(&self) -> Option<(StyleNodeID, Arc<SealedStyleInputs>)> {
        self.style_inputs.borrow().clone()
    }

    /// Takes `target` as the element the hover targets, as the events of a mouse move hover it. Answers whether the
    /// host's next input transaction moves the engine's hover to it.
    pub(crate) fn request_hover(&self, target: Option<StyleNodeID>) -> bool {
        self.hover_events_owed.set(None);
        let moves = self.hover_target.get() != target;
        self.hover_target.set(target);
        moves
    }

    pub(super) fn clear_lane_hover_for_testing(&self) {
        self.hover_events_owed.set(None);
        self.lane_move.set(None);
        self.lane_transitions.borrow_mut().clear();
    }

    /// The element the lanes' hover put the hover on at the pointer move with the input event id `input_event_id`, or
    /// nothing, where a tick of theirs took that move and hovered it, as the last rendering update took them in.
    pub(crate) fn lane_hover_target_for(&self, input_event_id: u64) -> Option<Option<StyleNodeID>> {
        self.lane_move
            .get()
            .filter(|hover_move| input_event_id != 0 && hover_move.input_event_id == input_event_id)
            .and_then(|hover_move| hover_move.target)
    }

    /// Lets go of what the document keeps to present and read its frames: the lanes of its last frame, with the fork of
    /// the render state they tick on, the rows the host read, its last recording, and the changes to its visual contexts
    /// that its next frame would have shown. For a document whose layout tree was torn down as it was destroyed, or as
    /// it stays hidden: until it is collected or shown again, they would keep the whole layout and paint state its last
    /// frame had, and a note for every box its tear-down removed.
    pub(crate) fn release_frames(&self) {
        super::clock::retire_lanes(self.document);
        self.let_go_of_rows();
        self.recording().release_recordings();
        self.ask(ForcedRead::of_teardown(), |state| {
            let paint_state = state.arena_handle_mut().arena_mut().paint_state_mut();
            paint_state.last_recording = None;
            paint_state.window_of_published_recording = None;
            paint_state.visual_context.dirty_boxes = Default::default();
        });
    }

    /// Whether the lanes may hover or run transitions beside the tasks: the last plan the host sealed was one.
    pub(super) fn may_have_lanes(&self) -> bool {
        self.lanes_planned.get()
    }

    /// Whether a rendering update took the lanes in and has yet to seal its plan, until which they present nothing.
    pub(super) fn lanes_wait_for_the_update(&self) -> bool {
        self.lanes_taken_in.get().is_some()
    }

    /// Hands `plan` to the lane of the frame the host presented last, or none, for the tasks after the rendering update
    /// with the serial number `update`. The plan of an update that sealed after a later one took the lanes in leaves them
    /// waiting for that one's.
    pub(crate) fn seal_clock_plan(&self, plan: Option<ClockPlan>, update: u64) {
        if super::clock::hover::logs_hover() {
            ak::warnln!(
                "{} hover lane: host frame of the update hovers {:?}",
                super::clock::hover::log_time(),
                self.hover_target.get().map(StyleNodeID::raw)
            );
        }
        self.ticks
            .note_plan_animates(plan.as_ref().is_some_and(ClockPlan::animates));
        self.ticks.note_input_handled(self.newest_pointer_input_event.get());
        self.lanes_planned.set(plan.is_some());
        let plan = plan.map(|mut plan| {
            plan.animation_changes = self.ticks.animation_changes();
            plan
        });
        let document = self.document;
        self.lanes_taken_in
            .set(self.lanes_taken_in.get().filter(|taken_in| *taken_in > update));
        post_to_render_side(move || super::clock::seal_plan(document, plan, update));
    }

    /// Notes whether the event loop begins a task or goes idle: beside an idle event loop the lanes sample no animations.
    /// Answers whether a task begins whose lanes sample the animations of the last plan the host sealed.
    pub(super) fn note_event_loop_task(&self, runs_task: bool) -> bool {
        self.ticks.hold_animations(!runs_task);
        runs_task && self.ticks.plan_animates()
    }

    /// The ticks the render clock hands the lanes of the document's presented frames.
    pub(super) fn clock_ticks(&self) -> &Arc<ClockTicks> {
        &self.ticks
    }

    /// Takes the frame in flight in, where one flies, spending `read`.
    pub(crate) fn take_frame_in_with(&self, read: &BegunRead) {
        assert!(
            read.reaches(self),
            "a begun read reaches only the render state of its own document"
        );
        self.take_frame_in(read);
    }

    /// Lands the frame in flight, waiting for it, spending `read`: the style update that flew with it waits to be
    /// drained.
    fn land(&self, read: ForcedRead, skips_unbegun_round: SkipsUnbegunRound) {
        if let Some(flight) = self.away.take() {
            // A frame the Render thread has not begun the host takes back and runs itself, rather than waiting for
            // the thread to wake for it.
            let reclaimed = flight.reclaim();
            // A frame a test holds goes on as soon as the host waits for it.
            if self.frame_held_for_testing.take() {
                crate::painting::recording_slot::release_held_recording_for_testing();
            }
            let landing = match reclaimed {
                Some(job) => super::on_render_side(self.away_tree_depth.get(), move || {
                    job(&match skips_unbegun_round {
                        SkipsUnbegunRound::Yes => crate::stage_thread::StopWord::said(),
                        SkipsUnbegunRound::No => crate::stage_thread::StopWord::default(),
                    })
                }),
                None => match skips_unbegun_round {
                    SkipsUnbegunRound::Yes => flight.join(read),
                    SkipsUnbegunRound::No => flight.join_whole(read),
                },
            };
            self.landed(landing);
        }
    }

    fn landed(
        &self,
        Landing {
            style,
            round,
            changes,
            marks,
            owed,
        }: Landing,
    ) {
        self.changes.give_back(changes);
        let marks_written_beside_style = match style {
            Some(_) => std::mem::take(&mut self.marks.borrow_mut().written_beside_flight),
            None => Vec::new(),
        };
        self.take_marks_back(marks);
        if let Some((round, rows)) = round {
            // The layout round that flew with the frame wrote the render state the paint properties are prepared from.
            self.note_render_state_write();
            let untaken = self.flown_round.borrow_mut().replace(round);
            assert!(
                untaken.is_none(),
                "a layout round that flew is taken in before the next one flies"
            );
            // The frame's job ended with the rows, so they read as the arena unless the host wrote it since.
            *self.rows.borrow_mut() = Some(Rc::new(rows));
        }
        self.pay(owed);
        if let Some(style) = style {
            self.keep_marks_as_style_flew(marks_written_beside_style);
            self.applied_writes_beside_flown_style.set(false);
            let previous = self
                .flown_style
                .borrow_mut()
                .replace(FlownStyle::Landed(Box::new(style)));
            debug_assert!(previous.is_none(), "one style update of a document flies at a time");
        }
        self.note_frame_wait();
    }

    /// Whether a layout round that flew waits for the host to take it in.
    pub(crate) fn has_flown_round(&self) -> bool {
        self.flown_round.borrow().is_some()
    }

    /// Takes what the layout round that flew owes the host, for the layout update that pays it.
    pub(crate) fn take_flown_round(&self) -> Option<FlownRound> {
        let round = self.flown_round.borrow_mut().take();
        self.note_frame_wait();
        round
    }

    /// Answers `read` of the document's layout tree update marks, or of the marks the host made beside the frame in
    /// flight that has them.
    pub(crate) fn read_marks<R>(&self, read: impl FnOnce(&LayoutTreeUpdateMarks) -> R) -> R {
        let marks = self.marks.borrow();
        match &marks.here {
            Some(here) => read(here),
            None => read(&self.beside_flight(&marks).beside_flight),
        }
    }

    /// Makes `write` to the document's layout tree update marks, answering what it answers, or to the marks the host
    /// made beside the frame in flight that has them, for the document's to take once the frame lands.
    pub(crate) fn write_marks(&self, write: LayoutTreeUpdateMarkWrite) -> bool {
        let mut marks = self.marks.borrow_mut();
        let marks = &mut *marks;
        if let Some(here) = &mut marks.here {
            if let Some(as_style_flew) = &mut marks.as_style_flew {
                as_style_flew.written_since.push(write);
            }
            return write.apply(here);
        }
        self.beside_flight(marks);
        marks.written_beside_flight.push(write);
        write.apply(&mut marks.beside_flight)
    }

    /// `marks`, which the frame in flight has lent: only the frame holds the document's marks while the host runs.
    fn beside_flight<'a>(&self, marks: &'a HostMarks) -> &'a HostMarks {
        assert!(
            self.frame_flies(),
            "the host reaches its layout tree update marks only between the render owner's jobs"
        );
        marks
    }

    /// Lends the document's layout tree update marks to a job of the render owner, unless a job that runs has them.
    fn lend_marks(&self) -> Option<LayoutTreeUpdateMarks> {
        self.marks.borrow_mut().here.take()
    }

    /// Takes back the marks a job was lent, if it was, and makes the writes the host made beside it to them.
    fn take_marks_back(&self, lent: Option<LayoutTreeUpdateMarks>) {
        let Some(mut lent) = lent else {
            return;
        };
        let mut marks = self.marks.borrow_mut();
        for write in marks.written_beside_flight.drain(..) {
            write.apply(&mut lent);
        }
        marks.beside_flight = LayoutTreeUpdateMarks::default();
        marks.here = Some(lent);
    }

    /// Makes `written`, the writes the host made to the marks beside the style update that landed, and keeps the marks as
    /// they were before them until the host has drained the update.
    fn keep_marks_as_style_flew(&self, written: Vec<LayoutTreeUpdateMarkWrite>) {
        let mut marks = self.marks.borrow_mut();
        let marks = &mut *marks;
        let here = marks
            .here
            .as_mut()
            .expect("the frame that landed brought the marks back");
        // NB: A read that waited for the update may write marks before the host drains it, so they are kept where the host
        //     made none beside it, too.
        marks.as_style_flew = Some(MarksAsStyleFlew {
            marks: here.clone(),
            written_since: Vec::new(),
        });
        for &write in &written {
            write.apply(here);
        }
        marks.as_style_flew.as_mut().expect("kept above").written_since = written;
    }

    /// Proof that no frame flies, where the document's layout waits for none: neither a frame that flies nor a round
    /// that flew and is not paid yet. A read of the layout in place then takes no frame in, and needs no read the host
    /// began.
    pub(crate) fn layout_waits_for_no_frame(&self) -> Option<NoFrameInFlight> {
        (!self.waits_for_frame.get()).then_some(NoFrameInFlight(()))
    }

    /// The layout node C++ made for the row `id`, which the host reads without asking where it knows the row live: a
    /// row frees only in a job or a frame, whose freed rows the host destroys the layout nodes of once it has them back,
    /// and C++ makes a layout node only for a row the arena stamped. A queued identity write may free the row when
    /// the next read applies it, so it must be applied before handing out the layout node.
    pub(crate) fn held_shell(&self, id: crate::layout::node_data::NodeSlotId) -> Option<*mut std::ffi::c_void> {
        if self.in_job.get() || self.waits_for_frame.get() || self.changes.moves().rows == RowWrite::Identities {
            return None;
        }
        self.host_tables.shells.borrow().get(&id).map(|shell| shell.as_ptr())
    }

    /// The facts of the render state as the host's last job or frame left it, where no job runs and no write the host
    /// queued since may have moved what `holds` says they read.
    fn facts_where(&self, holds: impl FnOnce(Moves) -> bool) -> Option<StateFacts> {
        let facts = self.facts.get()?;
        (!self.in_job.get() && holds(self.changes.moves())).then_some(facts)
    }

    /// The facts of the style engine, where the host knows them: it wrote nothing that may move them since its last job
    /// or frame left them, and none runs. A write to the layout boxes alone leaves them known.
    pub(crate) fn known_engine_facts(&self) -> Option<EngineFacts> {
        // Unpublished element writes can change the engine's facts, but not the selectors, layout or row identities.
        self.known_engine_facts_ignoring_unpublished_writes()
            .filter(|_| !self.engine_memo.has_unpublished_writes())
    }

    /// The facts of the style engine as the host's last job or frame left it, ignoring unpublished writes in
    /// `engine_memo` (which the caller inspects separately).
    pub(crate) fn known_engine_facts_ignoring_unpublished_writes(&self) -> Option<EngineFacts> {
        self.facts_where(|moves| !moves.engine_facts).map(|facts| facts.engine)
    }

    /// Consumes any style input still deferred for an element whose identity is retiring.
    pub(crate) fn consume_element_style_input(&self, node: StyleNodeID) {
        use crate::css::style::boundary::StyleChange;

        // Unpublished element writes cannot defer an input ahead of this write. A held write,
        // however, may join the queue after one the host has not seen applied yet.
        if !self.changes.holds_style.get()
            && !self.changes.sets_writes_aside()
            && self
                .facts_where(|moves| !moves.deferred_element_style_inputs)
                .is_some_and(|facts| !facts.engine.has_deferred_element_style_inputs)
        {
            return;
        }
        self.queue_change(ArenaChange::Style(StyleChange::ConsumeElementStyleInput { node }));
    }

    /// The facts of the arena, where the host knows them: it wrote nothing that may move them since its last job or
    /// frame left them, and none runs.
    pub(crate) fn known_arena_facts(&self) -> Option<ArenaFacts> {
        self.facts_where(|moves| !moves.arena_facts).map(|facts| facts.arena)
    }

    /// Whether the document's layout is up to date as of every write the host made, unless its layout tree update marks
    /// ask for a build of it, where the host knows: a write only ever leaves layout staler, and only a layout round, or
    /// a frame's, lays it out, so stale layout stays stale until one runs, and fresh layout stays fresh until the host
    /// writes the rows with a write that may move the arena's facts. Writes of the paint state alone leave it fresh, as
    /// the commit of a layout makes them.
    pub(crate) fn known_layout_up_to_date_unless_built(&self) -> Option<bool> {
        let facts = self.facts_where(|_| true)?;
        let up_to_date = facts.arena.layout_is_up_to_date_unless_built;
        let moves = self.changes.moves();
        (!up_to_date || moves.rows == RowWrite::None || !moves.arena_facts).then_some(up_to_date)
    }

    /// Where the engine's selectors' requirements of attribute value text are, where the host knows: none runs, and it
    /// queued no rule since its last job or frame whose selectors may ask more than those before it.
    pub(crate) fn known_selector_attribute_value_text_requirements_version(&self) -> Option<u64> {
        self.facts_where(|moves| !moves.selectors)
            .map(|facts| facts.selector_attribute_value_text_requirements_version)
    }

    /// What an arrival has to carry to reach a `:has()` anchor, with where it is, where the host knows: none runs, and it
    /// queued no rule since its last job or frame whose selectors may ask more than those before it.
    pub(crate) fn known_relational_arrival_keys(
        &self,
    ) -> Option<(u64, std::sync::Arc<crate::css::style::RelationalArrivalKeys>)> {
        let version = self
            .facts_where(|moves| !moves.selectors)?
            .relational_arrival_keys_version;
        Some((version, std::sync::Arc::clone(&self.relational_arrival_keys.borrow())))
    }

    /// Whether the engine's selectors read the value text of an attribute that answers to any of `keys`, where the host
    /// knows: as it knows where their requirements are.
    pub(crate) fn known_selectors_read_value_text_of(
        &self,
        keys: &[crate::css::style::index::StyleAtomID],
    ) -> Option<bool> {
        self.known_selector_attribute_value_text_requirements_version()?;
        let names = self.selector_value_text_names.borrow();
        Some(keys.iter().any(|key| names.contains(key)))
    }

    /// Whether the engine's selectors test `:local-link`, where the host knows: as it knows where their requirements are.
    pub(crate) fn known_selectors_test_local_link(&self) -> Option<bool> {
        self.facts_where(|moves| !moves.selectors)
            .map(|facts| facts.selectors_test_local_link)
    }

    /// Whether the engine's selectors test a control's validity, where the host knows: as it knows where their
    /// requirements are.
    pub(crate) fn known_selectors_test_validity(&self) -> Option<bool> {
        self.facts_where(|moves| !moves.selectors)
            .map(|facts| facts.selectors_test_validity)
    }

    /// Whether the engine's selectors test an attribute that answers to any of `keys`, where the host knows: as it knows
    /// where their requirements are.
    pub(crate) fn known_selectors_test_attribute(
        &self,
        keys: &[crate::css::style::index::StyleAtomID],
    ) -> Option<bool> {
        self.known_selector_attribute_value_text_requirements_version()?;
        let names = self.selector_tested_attribute_names.borrow();
        Some(keys.iter().any(|key| names.contains(key)))
    }

    /// Whether the host knows what its engine holds as of the writes it queued: no job of the engine runs, as a host
    /// callback of one does, and no frame flies.
    pub(crate) fn knows_engine_between_jobs(&self) -> bool {
        !self.in_job.get() && !self.frame_flies()
    }

    fn frame_flies(&self) -> bool {
        self.away.borrow().is_some()
    }

    fn note_frame_wait(&self) {
        self.waits_for_frame
            .set(self.frame_flies() || self.flown_round.borrow().is_some());
    }

    /// Takes in what the lanes did, as a rendering update begins, and answers whether a tick of a lane presented a frame
    /// since the host last took in what they did, which the screen shows in place of the host's. The update keeps what
    /// the screen shows: it hovers where the compositor said the pointer went last, as the lanes did, which owes the
    /// boundary events of the move until the host handles a mouse move.
    pub(super) fn take_clock_lanes_in(&self, update: u64, outer_input_event: u64) -> bool {
        // The lanes present nothing from now until the update's frame: a pointer move that waits for a tick is the
        // update's to hover, as the newest the compositor told of. The owner takes them in between ticks, so no tick
        // presents a frame the report leaves out.
        let ticks = Arc::clone(&self.ticks);
        let report = match self.lanes_taken_in.replace(Some(update)) {
            // An earlier update took the lanes in and has yet to seal its plan: they did nothing since, and wait for
            // this update's plan from now on, which the owner hears of behind what it runs for the earlier update.
            Some(_) => {
                post_to_render_side(move || {
                    let _ = super::clock::take_lanes_in(&ticks, update);
                });
                None
            }
            None => Some(on_render_side(0, move || super::clock::take_lanes_in(&ticks, update))),
        };
        self.keep_what_lanes_did(report, outer_input_event)
    }

    /// Takes in what the lanes did, as a task between two rendering updates handles a press, and answers whether a tick
    /// of a lane presented a frame since the host last took in what they did. The host hovers as
    /// [`Self::take_clock_lanes_in`] has it, but no frame of the host's follows yet, so the lanes tick on from their
    /// fork beside the task and the tasks after it.
    pub(super) fn take_in_what_clock_lanes_did(&self, outer_input_event: u64) -> bool {
        // NB: Lanes an update took in did nothing since, and wait for its plan.
        let report = (!self.lanes_wait_for_the_update()).then(|| {
            let ticks = Arc::clone(&self.ticks);
            on_render_side(0, move || super::clock::take_lane_report(&ticks))
        });
        self.keep_what_lanes_did(report, outer_input_event)
    }

    /// Keeps `report` of what the lanes did, if any, and has the host hover where the compositor said the pointer went
    /// last. Answers whether a tick of a lane presented a frame the report tells of.
    fn keep_what_lanes_did(&self, report: Option<super::clock::LaneReport>, outer_input_event: u64) -> bool {
        // A same-process iframe's lanes hear of the pointer from the lanes of the document around it, which handed them
        // nothing of a newer move the compositor told that document of: the pointer may have gone elsewhere, and the
        // host hovers nothing of the older move, nor does the next lane. It hovers where the pointer went as it handles
        // the newer move. The transitions that hover started ran on screen all the same, which the host runs on from
        // where they are, and decides over as it hovers.
        let stale = self.ticks.forget_pointer_older_than(outer_input_event);
        let mut presented = false;
        if let Some(report) = report {
            presented = report.presented;
            self.lane_move.set(report.last_move.filter(|_| !stale));
            *self.lane_transitions.borrow_mut() = report.transitions;
        } else if stale {
            self.lane_move.set(None);
        }
        if super::clock::hover::logs_hover() {
            ak::warnln!(
                "{} hover lane: host takes in what the lanes did: moved {}, presented {presented}, {} steps to adopt, newest pointer {:?}",
                super::clock::hover::log_time(),
                self.lane_move.get().is_some(),
                self.lane_transitions.borrow().len(),
                self.ticks
                    .newest_pointer()
                    .map(|pointer| (pointer.position, pointer.input_event_id))
            );
        }
        // The host hovers where the compositor said the pointer went last, which is newer than the mouse events the host
        // queued before it, and than the moves the lanes' hover took, if any: the hover never moves back to where an
        // older event says the pointer was, and the newest move's own event follows.
        // Where a tick took that move last, the host hovers the element the lane hovered, which is what the screen
        // shows: a hit test of its own, in a layout that has not moved with the lane's hover, could find another.
        // A move older than a mouse event the host handled owes nothing, nor does one the lanes handed to a same-process
        // iframe, whose lanes hovered it: the host hands the iframe the move's mouse event as it handles it, and the
        // hover of this document stays where it is.
        let lane_move = self.lane_move.get();
        let handled = self.newest_pointer_input_event.get();
        let (newest, took_pending_move) = self.ticks.take_pointer_for_host();
        if let Some(newest) = newest
            && (newest.input_event_id == 0 || newest.input_event_id >= handled)
            && (newest.input_event_id > handled || took_pending_move || lane_move.is_some())
        {
            self.newest_pointer_input_event.set(handled.max(newest.input_event_id));
            let lane_move = lane_move.filter(|last| last.input_event_id == newest.input_event_id && !took_pending_move);
            if lane_move.is_some_and(|last| last.handed) {
                return presented;
            }
            self.hover_events_owed.set(Some(HoverOwed {
                pointer: newest.position,
                target: lane_move.and_then(|last| last.target),
            }));
        }
        presented
    }

    /// The input event id of the newest pointer move the host knows of, or the compositor told the render clock of.
    pub(super) fn newest_pointer_input_event(&self) -> u64 {
        self.ticks
            .newest_pointer()
            .map_or(0, |pointer| pointer.input_event_id)
            .max(self.newest_pointer_input_event.get())
    }

    /// Whether the mouse event with the input event id `input_event_id` is older than the newest pointer move the host
    /// knows of, and notes the id of one that is not, which the host handles: the hover and the pointer never move back
    /// to where an older event says the pointer was. An event with id 0 matches no UI event, and is never outdated.
    pub(super) fn mouse_event_is_outdated(&self, input_event_id: u64, is_wheel_event: bool) -> bool {
        if input_event_id == 0 {
            return false;
        }
        if input_event_id < self.newest_pointer_input_event.get() {
            return true;
        }
        if input_event_id > self.newest_pointer_input_event.get() {
            // A wheel event doesn't dispatch the boundary events of the move, and a canceled wheel may never scroll.
            if !is_wheel_event {
                self.hover_events_owed.set(None);
            }
            self.newest_pointer_input_event.set(input_event_id);
        }
        // NB: Lanes may tick beside a task that handles a press, and no tick hovers a move older than this event.
        self.ticks.note_input_handled(input_event_id);
        false
    }

    /// The last pointer input the host took in, excluding moves only the render clock has heard of.
    pub(crate) fn last_handled_pointer_input_event(&self) -> u64 {
        self.newest_pointer_input_event.get()
    }

    /// Takes the boundary events a hover a rendering update kept owes, where the host handled no mouse move since: where
    /// the pointer was, in the context's device pixels, or none where it left the context, and the element a lane's hover
    /// put the hover on there, if one did.
    pub(super) fn take_hover_events_owed(&self) -> Option<HoverOwed> {
        self.hover_events_owed.take()
    }

    /// Whether the document's frame still flies, where it has not landed: one that has is taken in. The event loop asks
    /// between two tasks, so this never waits.
    pub(crate) fn frame_still_flies(&self, boundary: &TaskBoundary) -> bool {
        let Some(flight) = self.away.take() else {
            return false;
        };
        match flight.try_take(boundary) {
            Ok(landing) => {
                self.landed(landing);
                false
            }
            Err(flight) => {
                *self.away.borrow_mut() = Some(flight);
                true
            }
        }
    }

    /// Whether the host let a style update fly whose reactions it has not begun to drain.
    #[inline]
    pub(crate) fn has_flown_style(&self) -> bool {
        self.frame_flies() || matches!(*self.flown_style.borrow(), Some(FlownStyle::Landed(..)))
    }

    /// Takes what the style update that flew answered, for the host to drain its reactions, once `read` took the
    /// frame in. The writes the host queued beside the transaction wait for the drain to end.
    pub(crate) fn begin_style_drain(&self, read: impl RenderWait) -> StyleJobAnswer {
        self.take_frame_in(read);
        let mut flown = self.flown_style.borrow_mut();
        let Some(FlownStyle::Landed(answer)) = flown.take() else {
            panic!("the host drains a style update that flew and has landed");
        };
        *flown = Some(FlownStyle::Draining);
        self.changes.stop_holding_style();
        // NB: The marks the drain makes are the update's own.
        let mut marks = self.marks.borrow_mut();
        if let Some(as_style_flew) = marks.as_style_flew.take()
            && self.changes.sets_writes_aside()
        {
            marks.here = Some(as_style_flew.marks);
            marks.set_aside = as_style_flew.written_since;
        }
        *answer
    }

    /// Whether a job applied writes the host made beside the style update that flew, which has landed and waits for the
    /// host to drain it.
    pub(crate) fn applied_writes_beside_flown_style(&self) -> bool {
        matches!(*self.flown_style.borrow(), Some(FlownStyle::Landed(..)))
            && self.applied_writes_beside_flown_style.get()
    }

    /// Whether the host published as it drained the style update that flew, and holds the publication until the drain
    /// ends.
    pub(crate) fn holds_publication_of_style_drain(&self) -> bool {
        self.changes.holds_publication_of_drain()
    }

    /// Whether the render state installed `style_record`, the record of the element `style_node` names, in its box ahead
    /// of the host, and marked the relayout the move asks for: the render side installed it with the style update
    /// the host took last.
    pub(crate) fn render_state_installed(&self, style_node: StyleNodeID, style_record: u64) -> bool {
        self.style_update
            .borrow()
            .as_ref()
            .is_some_and(|answer| answer.render_state_installed(style_node, style_record))
    }

    /// The style record the render side installed in the box `slot` with the style update the host took last,
    /// which the host adopts without publishing it again, if it installed one.
    pub(crate) fn render_state_installed_box_record(&self, slot: crate::layout::node_data::NodeSlotId) -> Option<u64> {
        self.style_update.borrow().as_ref()?.render_state_installed_box(slot)
    }

    /// Sets the writes the host queued aside, for it to read its render state as a frame that flew left it, until
    /// queue_writes_set_aside().
    pub(crate) fn set_writes_aside(&self) {
        self.changes.set_aside();
    }

    /// Queues the writes the host set aside behind those it queued meanwhile. Returns whether any of them stales the
    /// paint and hit testing properties.
    pub(crate) fn queue_writes_set_aside(&self) -> bool {
        // The paint and hit testing properties prepared while they were set aside read the render state as it was
        // before them.
        let stales_paint_preparation = self.changes.queue_set_aside();
        let marks_set_aside = std::mem::take(&mut self.marks.borrow_mut().set_aside);
        for write in marks_set_aside {
            self.write_marks(write);
        }
        if stales_paint_preparation {
            self.note_render_state_write();
        }
        // NB: The style writes held beside a style update that was drained meanwhile come behind the others, as they do
        //     where the drain itself queues them. Those held beside a style update that has not landed wait for it.
        if !self.changes.holds_style.get() {
            self.queue_held_style();
        }
        stales_paint_preparation
    }

    /// Ends the drain of the style update that flew: the writes the host queued beside it are queued again, behind
    /// what the drain wrote. Where the host set its writes aside, they stay held until it queues those again. Returns
    /// whether they are queued.
    pub(crate) fn end_style_drain(&self) -> bool {
        let Some(FlownStyle::Draining) = self.flown_style.borrow_mut().take() else {
            panic!("the host ends the drain it began");
        };
        if self.changes.sets_writes_aside() {
            return false;
        }
        self.queue_held_style();
        true
    }

    fn queue_held_style(&self) {
        self.changes
            .queue_held_style(|queued| self.engine_memo.follow_queued(queued));
    }

    /// What the host's scopes of a read lend the entries they call.
    pub(super) fn begun_read(&self) -> &BegunRead {
        &self.begun_read
    }

    /// The read of a layout node the host holds, as the read the host began, for the entries the host calls about the
    /// node's document: the node was reached in a read, which took the frame in (see [`NodeRead`]).
    pub(crate) fn begun_read_of_held_node(&self, _: NodeRead) -> &BegunRead {
        assert!(
            !self.frame_flies(),
            "a layout node the host holds finds its document's frame taken in"
        );
        &self.begun_read
    }

    /// The read the host began, which a script call that needs a current answer spends as C++'s scope of a forced read
    /// does, for the entries it calls about its document.
    pub(crate) fn begun_read_of_script_call(&self, _: super::ScriptForcedRead) -> &BegunRead {
        &self.begun_read
    }

    /// A fresh identity for an element-sourced declaration block's contents.
    pub(crate) fn next_declaration_block_version(&self) -> u32 {
        crate::css::style::next_declaration_block_version(&self.shared.declaration_block_versions)
    }

    /// Whether the document's style engine may keep a row's container effects for the host to take, where the host
    /// knows it without asking: no frame flies, whose style may note some beside the host. What a frame noted has
    /// reached the host once it is back.
    pub(crate) fn container_effects_may_be_held(&self) -> bool {
        self.away.borrow().is_some() || self.shared.container_effects_held.load(Ordering::Relaxed)
    }

    /// Whether some row may have enrolled an SVG paint resource, which only then has to be synced again.
    pub(crate) fn svg_paint_resources_may_be_enrolled(&self) -> bool {
        self.shared.svg_paint_resources_enrolled.load(Ordering::Relaxed)
    }

    pub(crate) fn line_and_letter_styles_may_be_derived(&self) -> bool {
        self.shared.line_and_letter_styles_derived.load(Ordering::Relaxed)
    }

    /// Whether some text row may wait for paint timing to look at it, where no frame flies whose layout may give a row
    /// new rendered text.
    pub(crate) fn text_rows_may_await_first_paint(&self) -> bool {
        self.layout_waits_for_no_frame().is_none()
            || self.shared.text_rows_noted_for_first_paint.load(Ordering::Relaxed)
    }

    /// Whether some element may have random base values to keep, which only then is worth asking the render state.
    pub(crate) fn element_random_base_values_may_exist(&self) -> bool {
        self.shared.element_random_base_values_exist.load(Ordering::Relaxed)
    }

    /// Whether a job of the host made the document's render state, for a unit test.
    #[cfg(test)]
    pub(crate) fn has_made_state(&self) -> bool {
        let seed = self.seed.take();
        let made = seed.is_none();
        self.seed.set(seed);
        made
    }

    /// Runs `job` on the arena of the document's render state, for a unit test that writes it directly, whose render
    /// owner is the test's own thread. The host knows nothing of what the test writes.
    #[cfg(test)]
    pub(crate) fn with_arena_for_test<R>(&self, job: impl FnOnce(&mut crate::layout::LayoutNodeArena) -> R) -> R {
        self.facts.set(None);
        owner::with_state(self.document, self.seed.take(), |state| job(state.arena.arena_mut()))
    }

    /// [`Self::with_arena_for_test`] for a test that writes the arena without the host learning of it, which keeps the
    /// facts it had.
    #[cfg(test)]
    pub(crate) fn with_arena_untold_for_test<R>(
        &self,
        job: impl FnOnce(&mut crate::layout::LayoutNodeArena) -> R,
    ) -> R {
        owner::with_state(self.document, self.seed.take(), |state| job(state.arena.arena_mut()))
    }

    /// Runs `job` on the document's render state on the render owner, after the writes the host queued, and waits for
    /// it, taking the frame in flight in first with `wait`. A job that `writes` leaves the paint and hit testing
    /// properties prepared from the state stale. Nothing the job calls runs another job on the same state.
    pub(crate) fn run<R>(&self, wait: impl RenderWait, writes: bool, job: impl FnOnce(&mut RenderState) -> R) -> R {
        assert!(
            wait.reaches(self),
            "a begun read reaches only the render state of its own document"
        );
        if writes {
            self.note_render_state_write();
        }
        self.take_frame_in(wait);
        let (mut job, mut answer) = (Some(job), None);
        self.run_after_queued_writes(writes, &mut |state| {
            answer = job.take().map(|job| job(state));
        });
        answer.expect("the render owner runs a job once")
    }

    /// The steps of [`Self::run`] after the frame in flight, which do not depend on what `job` is.
    fn run_after_queued_writes(&self, writes: bool, job: &mut dyn FnMut(&mut RenderState)) {
        self.publish_element_writes();
        self.take_back_streams();
        // A write of what a row is, or of the row a node is bound to, leaves no read of the rows the host holds, so the
        // host lets go of them before the job applies it, which then writes the chunks in place rather than copying
        // them for rows nobody reads again.
        if self.changes.moves().rows == RowWrite::Identities {
            self.let_go_of_rows();
        }
        if (writes || !self.changes.is_empty()) && matches!(*self.flown_style.borrow(), Some(FlownStyle::Landed(..))) {
            self.applied_writes_beside_flown_style.set(true);
        }
        let job = Waited(job);
        let (owed, marks) = self.changes.drain(|changes| {
            let (document, seed, marks) = (self.document, self.seed.take(), self.lend_marks());
            let in_job = self.in_job.replace(true);
            // A job that writes the state moves it on from the frame the host presented last, which a lane no longer forks.
            let moves_state = writes
                || changes
                    .as_slice()
                    .iter()
                    .any(|change| !change.keeps_the_presented_frame());
            let tree_depth = self.tree_depth_bound(changes.as_slice());
            let owed = on_render_side(tree_depth, move || {
                if moves_state {
                    super::clock::note_host_write(document);
                }
                owner::with_state(document, seed, |state| {
                    state.with_marks(marks, |state| {
                        state.apply(changes);
                        job.into_inner()(state);
                        Waited(state.take_owed())
                    })
                })
            });
            self.in_job.set(in_job);
            owed
        });
        // A job lent the marks folded in those the streamed writes made, and brought back what they owe.
        if marks.is_some() {
            self.streamed.set(false);
        }
        self.take_marks_back(marks);
        // A write a host callback of the job queued comes after the facts the job left, which the host's reads of them
        // learn from the queue.
        self.pay(owed.into_inner());
    }

    /// How deep the document's style tree may be once a job applies `changes`: as deep as its deepest element ever was,
    /// and a level deeper for each element whose links the engine wrote since it last released a transaction, and for
    /// each tree delta of `changes`.
    pub(super) fn tree_depth_bound(&self, changes: &[ArenaChange]) -> u32 {
        let queued_tree_deltas = changes
            .iter()
            .map(|change| match change {
                ArenaChange::Engine(crate::css::style::engine_calls::EngineWrite::Publish(publication)) => {
                    publication.link_rows_written()
                }
                _ => 0,
            })
            .sum::<usize>();
        self.shared
            .deepest_element
            .load(Ordering::Relaxed)
            .saturating_add(self.shared.link_rows_written.load(Ordering::Relaxed))
            .saturating_add(u32::try_from(queued_tree_deltas).unwrap_or(u32::MAX))
    }

    /// Answers `read` of the document's render state, spending `wait`, as of every write the host queued. A read leaves
    /// the paint and hit testing properties prepared from the state current: what it brings up to date first, a
    /// preparation leaves up to date, or only a layout round reads, but for overflow it measures first, which can
    /// change what the preparation answers, and so writes the render state.
    pub(crate) fn ask<R>(&self, wait: impl RenderWait, read: impl FnOnce(&mut RenderState) -> R) -> R {
        let (answer, measured_for_preparation) = self.run(wait, false, |state| {
            let awaited = state.arena_mut().scrollable_overflow.change_awaits_preparation();
            let answer = read(state);
            let awaits = state.arena_mut().scrollable_overflow.change_awaits_preparation();
            (answer, !awaited && awaits)
        });
        if measured_for_preparation {
            self.note_render_state_write();
        }
        answer
    }

    /// The rows the render state published last, unless the host wrote them since, or none were published yet.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> Option<Rc<RowSnapshot>> {
        let rows = self.rows.borrow().clone()?;
        let version = self.ask(super::ScriptForcedRead::for_test(), |state| state.rows_version());
        rows.reads_as(version).then_some(rows)
    }

    /// Whether `rows` read as the arena does as of every write the host made, which the host knows without asking only
    /// where it wrote nothing since its last job that may have moved the rows on.
    fn knows_rows_read_as_arena(&self, rows: &RowSnapshot) -> bool {
        self.changes.moves().rows == RowWrite::None
            && self.facts.get().is_some_and(|facts| rows.reads_as(facts.rows_version))
    }

    /// The rows the host has, where `reads_as` says they read as the arena does as of every write the host made, which
    /// most writes leave as they are, as far as `moved` does not reach: the host knows it without asking only where no
    /// job runs.
    fn known_rows(
        &self,
        moved: RowWrite,
        reads_as: impl FnOnce(&RowSnapshot, RowsVersion) -> bool,
    ) -> Option<Rc<RowSnapshot>> {
        let facts = self.facts_where(|moves| moves.rows < moved)?;
        self.rows
            .borrow()
            .as_ref()
            .filter(|rows| reads_as(rows, facts.rows_version))
            .cloned()
    }

    /// The rows as of every change the host queued, which the render state publishes again first where the ones the
    /// host has may be stale, spending `wait`.
    pub(crate) fn fresh_rows(&self, wait: impl RenderWait) -> Rc<RowSnapshot> {
        self.rows_as_of_writes(wait, MeasuredOverflow::None)
    }

    /// What each row is and the row each node is bound to, as of every change the host queued. The host reads them from
    /// the rows it has where no write since changed them, as installing a style does not, and otherwise from rows the
    /// render state publishes again first, spending `wait`.
    pub(crate) fn row_identities(&self, wait: impl RenderWait) -> RowIdentities {
        self.known_row_identities()
            .unwrap_or_else(|| RowIdentities::of(self.rows_as_of_writes(wait, MeasuredOverflow::None)))
    }

    /// The style record each row has, and what each row is, as of every change the host queued, for a read of the row
    /// `id`. The host reads them from the rows it has where no write since changed the style of `id`, as a write of
    /// what a row holds but its style does not, nor a write of another row's style, and otherwise from rows the render
    /// state publishes again first, spending `wait`.
    pub(crate) fn row_styles_of(&self, id: crate::layout::node_data::NodeSlotId, wait: impl RenderWait) -> RowStyles {
        RowStyles::of(
            self.known_rows(RowWrite::Styles, |rows, version| {
                rows.reads_styles_as(version) && !self.changes.may_write_style_of(id, rows)
            })
            .unwrap_or_else(|| self.rows_as_of_writes(wait, MeasuredOverflow::None)),
        )
    }

    /// Whether the row in `slot` is populated, as of every change the host queued, where the host knows it without
    /// asking: only a layout round or a paint pass populates a row, and only a write of what a row is resets one.
    pub(crate) fn known_paintable_row_is_populated(&self, slot: crate::layout::node_data::NodeSlotId) -> Option<bool> {
        let rows = self.known_rows(RowWrite::Identities, |rows, version| rows.reads_population_as(version))?;
        Some(rows.paintable.paintable_row_is_populated(slot))
    }

    /// What each row is and the row each node is bound to, as of every change the host queued, where the host knows
    /// them without asking.
    pub(crate) fn known_row_identities(&self) -> Option<RowIdentities> {
        let rows = self.known_rows(RowWrite::Identities, |rows, version| {
            rows.reads_identity_as(version.identity())
        })?;
        Some(RowIdentities::of(rows))
    }

    /// Answers `read` from the rows as of every write the host made, with every row's scrollable overflow and ink
    /// overflow measured, as a hit test needs.
    pub(crate) fn read_rows_measured_for_hit_testing<R>(
        &self,
        wait: impl RenderWait,
        read: impl FnOnce(&RowSnapshot, &PaintSource<'_>) -> R,
    ) -> R {
        let rows = self.rows_as_of_writes(wait, MeasuredOverflow::ScrollableAndInk);
        read(&rows, &PaintSource::over_rows(&rows.paintable, &self.page_rects))
    }

    /// Answers `read` from the rows as of every write the host made, through the paint side's reads, and the row the
    /// document's paint order starts at, spending `wait` where the rows have to be published again.
    pub(crate) fn read_rows_from_viewport<R>(
        &self,
        wait: impl RenderWait,
        read: impl FnOnce(&RowSnapshot, &PaintSource<'_>, crate::layout::node_data::NodeSlotId) -> R,
    ) -> R {
        let rows = self.rows_as_of_writes(wait, MeasuredOverflow::None);
        read(
            &rows,
            &PaintSource::over_rows(&rows.paintable, &self.page_rects),
            rows.viewport,
        )
    }

    /// Answers `read` from the rows as of every write the host made, through the paint side's reads, spending `wait`
    /// where the rows have to be published again, with every row's scrollable overflow settled where
    /// `settle_overflow`.
    pub(crate) fn read_rows<R>(
        &self,
        wait: impl RenderWait,
        settle_overflow: bool,
        read: impl FnOnce(&PaintSource<'_>) -> R,
    ) -> R {
        let overflow_to_measure = if settle_overflow {
            MeasuredOverflow::Scrollable
        } else {
            MeasuredOverflow::None
        };
        let rows = self.rows_as_of_writes(wait, overflow_to_measure);
        read(&PaintSource::over_rows(&rows.paintable, &self.page_rects))
    }

    /// Like [`Self::read_rows`], without measuring overflow, where no job runs: the arena a job writes moves on from the
    /// rows the host has, and a host callback of the job reads the arena.
    pub(crate) fn read_rows_between_jobs<R>(
        &self,
        wait: impl RenderWait,
        read: impl FnOnce(&PaintSource<'_>) -> R,
    ) -> Option<R> {
        (!self.in_job.get()).then(|| self.read_rows(wait, false, read))
    }

    /// Answers `read` from the rows the host has, where it knows they read as the arena does as of every write it made,
    /// through the paint side's reads.
    pub(crate) fn read_known_rows<R>(&self, read: impl FnOnce(&RowSnapshot, &PaintSource<'_>) -> R) -> Option<R> {
        let rows = self.known_rows(RowWrite::Rows, |rows, version| rows.reads_as(version))?;
        Some(read(&rows, &PaintSource::over_rows(&rows.paintable, &self.page_rects)))
    }

    /// Reads the snapshot and its paint data as of every write the host made, without measuring overflow.
    pub(crate) fn read_rows_with_snapshot<R>(
        &self,
        wait: impl RenderWait,
        read: impl FnOnce(&RowSnapshot, &PaintSource<'_>) -> R,
    ) -> R {
        let rows = self.rows_as_of_writes(wait, MeasuredOverflow::None);
        read(&rows, &PaintSource::over_rows(&rows.paintable, &self.page_rects))
    }

    /// The rows as of every write the host made: the ones the host has where it knows they still read as the arena,
    /// and otherwise those the render state answers, spending `wait`, which are the ones the host has where they still
    /// read as the arena once the owner has applied the host's writes.
    fn rows_as_of_writes(&self, wait: impl RenderWait, overflow_to_measure: MeasuredOverflow) -> Rc<RowSnapshot> {
        // NB: The host lets go of the rows it holds before it applies a write of what a row is, see `run`, and the
        //     rows are published again after that write.
        let held = (self.changes.moves().rows != RowWrite::Identities)
            .then(|| self.rows.borrow().clone())
            .flatten()
            .filter(|rows| rows.measured_overflow() >= overflow_to_measure);
        if let Some(rows) = held.as_ref().filter(|rows| self.knows_rows_read_as_arena(rows)) {
            return Rc::clone(rows);
        }
        // Where the owner publishes rows anew for certain, the host lets go of the ones it has first, so that the
        // owner writes the chunks nothing else holds in place rather than copying them. Rows an outer call still
        // reads stay with it.
        let held = held.filter(|rows| {
            !self
                .facts
                .get()
                .is_some_and(|facts| facts.rows_version.is_past(rows.version()))
        });
        if held.is_none() {
            self.let_go_of_rows();
        }
        let held_version = held.as_ref().map(|rows| rows.version());
        let published = self.ask(wait, |state| {
            let arena = state.arena_mut();
            (held_version != Some(arena.rows_version())).then(|| arena.publish_row_snapshot(overflow_to_measure))
        });
        match published {
            Some(rows) => {
                let rows = Rc::new(rows);
                *self.rows.borrow_mut() = Some(Rc::clone(&rows));
                rows
            }
            None => {
                let rows = held.expect("the owner keeps only rows the host holds");
                *self.rows.borrow_mut() = Some(Rc::clone(&rows));
                rows
            }
        }
    }

    /// Keeps `rows`, which the render state published as a job of the host's ended, as the rows it holds.
    pub(crate) fn keep_rows(&self, rows: RowSnapshot) {
        *self.rows.borrow_mut() = Some(Rc::new(rows));
    }

    /// Lets go of the rows the render state published last, before a job the host waits for writes them. The host
    /// reads none while the job runs, and those it reads after the job are published after it, so the job writes the
    /// chunks nothing else holds in place rather than copying them for rows nobody reads again. Rows an outer call
    /// still reads stay with it.
    pub(crate) fn let_go_of_rows(&self) {
        self.rows.borrow_mut().take();
    }

    /// Keeps what the style update the host took answered, until the host ends the transaction.
    pub(crate) fn keep_style_update(&self, answer: StyleJobAnswer) -> std::cell::Ref<'_, StyleJobAnswer> {
        // The atoms the host interned forget the ones the engine reclaimed, before the host interns a name again, and
        // so do the catalogs its projection rows are spelled with.
        self.engine_memo.forget_reclaimed_atoms(answer.reclaimed_style_atoms());
        let previous = self.style_update.borrow_mut().replace(answer);
        debug_assert!(
            previous.is_none_or(|mut previous| previous.take_pinned_records().is_empty()),
            "the host ends a transaction the render side pinned records for"
        );
        std::cell::Ref::map(self.style_update.borrow(), |answer| {
            answer.as_ref().expect("the answer was kept above")
        })
    }

    /// Takes the records the render side pinned for the host as it installed the style update the host took last,
    /// for the host to unpin once it installed the transaction.
    pub(crate) fn take_style_update_pinned_records(&self) -> Vec<u64> {
        self.style_update
            .borrow_mut()
            .as_mut()
            .map(crate::css::style::style_job::StyleJobAnswer::take_pinned_records)
            .unwrap_or_default()
    }

    /// Takes what the main thread does to take the style installation of the style update the host took last.
    pub(crate) fn take_transaction_installation(
        &self,
    ) -> Option<crate::css::style::pipeline::install::StyleInstallation> {
        self.style_update
            .borrow_mut()
            .as_mut()
            .map(crate::css::style::style_job::StyleJobAnswer::take_installation)
    }

    /// Hands `hand_over` the actions of the transition step `decision` asks of a target with the `existing` transitions,
    /// where the style update the host took last decided it beside the row of the step's element, `node`, over the
    /// same inputs. Answers whether it did. The transitions such a step starts are what the host samples next, which
    /// reads the transaction's first sample of them.
    pub(crate) fn answer_decided_transition_step(
        &self,
        node: u32,
        decision: &crate::css::transition::TransitionDecision,
        existing: &[crate::css::transition::FfiExistingTransition],
        hand_over: impl FnOnce(&[crate::css::transition::FfiTransitionAction]),
    ) -> bool {
        let transaction = self.style_update.borrow();
        let decided = transaction
            .as_ref()
            .and_then(|answer| answer.decided_transition_step(node))
            .and_then(|step| step.answer(decision, existing));
        self.fresh_transition_sample
            .set(decided.map(|decided| (node, decided.clone())));
        let Some(decided) = decided else {
            return false;
        };
        hand_over(decided.actions());
        true
    }

    /// Answers the sample `input` from the transaction's first sample of the transitions the step the host read last
    /// started, where it is the host's sample of them, and has the engine keep the timing each was sampled with.
    pub(crate) fn answer_fresh_transition_sample(
        &self,
        input: &crate::css::style_compute::AnimationSampleInput,
        host: &mut dyn crate::css::style_compute::AnimationSampleHost,
    ) -> Option<crate::css::style_compute::HostAnimationSampleResult> {
        let (node, decided) = self.fresh_transition_sample.take()?;
        if node != input.style_node || input.pseudo_kind != crate::css::cascaded_properties::NO_PSEUDO_ELEMENT {
            return None;
        }
        let (result, timings) = decided.fresh_sample()?.answer(input, host)?;
        self.queue_change(ArenaChange::Engine(
            crate::css::style::engine_calls::EngineWrite::AnimationEffectTimings {
                node: crate::css::style::tree::StyleNodeID::from_raw(node)?,
                timings,
            },
        ));
        Some(result)
    }

    /// Lets go of what the style update the host took last answered, answering the records the render side pinned
    /// for the host as it installed the transaction, which the host unpins.
    #[must_use = "the records the render side pinned for the host are unpinned"]
    pub(crate) fn end_style_update(&self) -> Vec<u64> {
        self.fresh_transition_sample.take();
        self.style_update
            .borrow_mut()
            .take()
            .map(|mut answer| answer.take_pinned_records())
            .unwrap_or_default()
    }

    /// Starts an update pass of the document's compositor animations, with none published.
    pub(crate) fn begin_compositor_animation_update(&self) {
        self.compositor_animations.borrow_mut().clear();
    }

    /// Adds what an effect published to the compositor animations of the current update pass.
    pub(crate) fn publish_compositor_animations(&self, animations: impl IntoIterator<Item = VisualAnimation>) {
        self.compositor_animations.borrow_mut().extend(animations);
    }

    /// Ends the current update pass of the document's compositor animations, answering what its effects published.
    pub(crate) fn take_compositor_animations(&self) -> Vec<VisualAnimation> {
        self.compositor_animations.take()
    }

    /// Whether a script had skipped contents laid out since a layout last discarded such layout.
    pub(crate) fn has_skipped_contents_laid_out(&self) -> &Cell<bool> {
        &self.has_skipped_contents_laid_out
    }

    /// The elements with content-visibility: auto that are relevant to the user only for what is in them, such as the
    /// focus or the selection, rather than for being close to the viewport.
    pub(crate) fn elements_relevant_for_their_contents(&self) -> &RefCell<Vec<StyleNodeID>> {
        &self.elements_relevant_for_their_contents
    }

    pub(crate) fn note_scrolled_box(&self) {
        self.may_have_scrolled_boxes.set(true);
    }

    pub(crate) fn keep_unbegun_round(&self) {
        self.keeps_unbegun_round.set(true);
    }

    pub(crate) fn note_scrolled_since_layout_update(&self) {
        if self
            .known_arena_facts()
            .is_some_and(|facts| !facts.may_have_position_options)
        {
            return;
        }
        self.scrolled_since_layout_update.set(true);
    }

    pub(crate) fn take_scrolled_since_layout_update(&self) -> bool {
        self.scrolled_since_layout_update.take()
    }

    pub(crate) fn has_published_compositor_animations(&self) -> bool {
        self.has_published_compositor_animations.get()
    }

    pub(crate) fn set_has_published_compositor_animations(&self, value: bool) {
        self.has_published_compositor_animations.set(value);
    }

    /// What the document keeps of its recordings.
    pub(crate) fn recording(&self) -> RefMut<'_, RecordingSlot> {
        self.recording.borrow_mut()
    }

    /// Where the document's boxes are scrolled to, as the host refreshed it last.
    pub(crate) fn scroll_state(&self) -> Rc<ScrollStateSnapshot> {
        self.scroll_state.borrow().clone()
    }

    /// The visual context trees the viewport mappings the host hands C++ map through.
    pub(crate) fn viewport_mapping_trees(&self) -> RefMut<'_, crate::painting::viewport_mapping::ViewportMappingTrees> {
        self.viewport_mapping_trees.borrow_mut()
    }

    /// What the document shows as an SVG image, with the records it was rendered as.
    pub(crate) fn shown_vector_image(&self) -> Arc<crate::painting::vector_image_cache::VectorImage> {
        let mut vector_image = self.vector_image.borrow_mut();
        Arc::clone(vector_image.get_or_insert_with(crate::painting::vector_image_cache::VectorImage::new))
    }

    pub(crate) fn shown_vector_image_if_any(&self) -> Option<Arc<crate::painting::vector_image_cache::VectorImage>> {
        self.vector_image.borrow().clone()
    }

    /// Notes that the document shows something else as an SVG image from now on.
    pub(crate) fn forget_shown_vector_image(&self) {
        self.vector_image.take();
        self.held_vector_image.take();
    }

    pub(crate) fn held_vector_image(&self, key: &VectorImageKey) -> Option<Arc<VectorImageRecords>> {
        let held = self.held_vector_image.borrow();
        held.as_ref()
            .and_then(|(held_key, vector_image)| (held_key == key).then(|| vector_image.clone()))
    }

    pub(crate) fn hold_vector_image(&self, key: VectorImageKey, vector_image: Arc<VectorImageRecords>) {
        self.held_vector_image.replace(Some((key, vector_image)));
    }

    /// Takes `device_offsets`, the offsets the render state refreshed, as the document's scroll state.
    pub(crate) fn refresh_scroll_state(&self, device_offsets: Vec<FloatPoint>) {
        self.scroll_state
            .replace(Rc::new(ScrollStateSnapshot::from_device_offsets(device_offsets)));
    }

    /// Forgets where the document's boxes were scrolled to: nothing is scrolled until the next refresh.
    pub(crate) fn forget_scroll_state(&self) {
        self.scroll_state.take();
    }

    /// Whether the paint and hit testing properties of the document were prepared from its render state as it is, so
    /// that preparing them again would find nothing to do: they were noted current as their preparation began, and
    /// nothing was written to the render state since, queued, in place or by a job.
    pub(crate) fn paint_preparation_is_current(&self) -> bool {
        self.paint_preparation_is_current.get()
    }

    /// Notes that the paint and hit testing properties of the document are current, as their preparation begins: they
    /// stay current until something writes to the render state.
    pub(crate) fn note_paint_preparation_is_current(&self) {
        self.paint_preparation_is_current.set(true);
    }

    /// What the next preparation of the paint and hit testing properties owes, and what the ones before left for the
    /// document's frames.
    pub(crate) fn paint_preparation(&self) -> &crate::painting::paint_passes::PaintPreparationNotes {
        &self.paint_preparation
    }
}

/// Creates the host of a new document.
/// The render owner makes the state with the host's first job, which waits for nothing more than the job does, and
/// which a document nothing renders may never send.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_create() -> *mut DocumentHost {
    Box::into_raw(Box::new(DocumentHost::new()))
}

/// What a job the host waits for carries to the render owner and back.
struct Waited<T>(T);

// SAFETY: The host waits for the job, so what the job borrows of the host's stays live and unwritten until the render
// owner has answered, and the host reads what the answer names of the render state's before its next job, which is
// what may write it. The host callbacks a job makes run on the owner while the host waits, as a style update's do.
unsafe impl<T> Send for Waited<T> {}

impl<T> Waited<T> {
    fn into_inner(self) -> T {
        self.0
    }
}

/// A document host with a render state, for a unit test, which destroys both when it is dropped.
#[cfg(test)]
pub(crate) struct TestHost(Option<Box<DocumentHost>>);

#[cfg(test)]
impl TestHost {
    pub(crate) fn new() -> Self {
        Self(Some(Box::new(DocumentHost::new())))
    }

    pub(crate) fn host(&self) -> &DocumentHost {
        self.0
            .as_ref()
            .expect("the test host holds its host until it is dropped")
    }

    /// The style engine of the host's document, as of every write the host queued, which the test reaches between the
    /// host's calls.
    pub(crate) fn engine(&self) -> crate::css::style::StyleEngineHandle {
        self.host()
            .ask(super::ScriptForcedRead::for_test(), |state| state.engine)
    }
}

#[cfg(test)]
impl Drop for TestHost {
    fn drop(&mut self) {
        if let Some(host) = self.0.take() {
            host.destroy();
        }
    }
}

/// What a scope of a read of a document's render state reads of the document's host: whether the host waits for the
/// frame, which it keeps up to date, and the read the scope lends.
#[repr(C)]
pub struct FfiReadScopeView {
    pub waits_for_frame: *const bool,
    pub read: *const BegunRead,
}

/// What a scope of a read of the render state of `host`'s document reads of `host`, which stays where it is for as long
/// as `host` lives.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_read_scope_view(host: &DocumentHost) -> FfiReadScopeView {
    FfiReadScopeView {
        waits_for_frame: host.waits_for_frame.as_ptr(),
        read: std::ptr::from_ref(&host.begun_read),
    }
}

/// Whether the frame of `host`'s document flies, where the host has not taken it in yet, whether or not it landed.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_frame_flies(host: &DocumentHost) -> bool {
    host.frame_flies()
}

/// Whether a box of `host`'s document other than its viewport was ever scrolled.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_may_have_scrolled_boxes(host: &DocumentHost) -> bool {
    host.may_have_scrolled_boxes.get()
}

/// Whether `host` wrote anything since its last job or frame that may have style to update.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_wrote_style(host: &DocumentHost) -> bool {
    host.engine_memo().has_unpublished_writes() || host.changes.has_style_writes()
}

/// Whether a write `host` queued since its last job or frame may leave the layout of its document out of date.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_queued_writes_may_stale_layout(host: &DocumentHost) -> bool {
    host.changes.moves().arena_facts
}

/// Has every read that waits for the frame of `host`'s document in flight run the layout round it has not begun.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_keep_unbegun_round(host: &DocumentHost) {
    host.keep_unbegun_round();
}

/// Takes the frame of `host`'s document in flight in, where one flies, once the whole of it has run: a read that waits
/// for it otherwise has it skip the layout round it has not begun.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_take_whole_frame_in(host: &DocumentHost, read: &BegunRead) {
    assert!(
        read.reaches(host),
        "a begun read reaches only the render state of its own document"
    );
    host.take_whole_frame_in(read);
}

/// Sets the writes `host` queued aside, for the host to read its document's render state as the frame that flew last
/// left it, until document_host_queue_writes_set_aside() queues them behind the writes it queued meanwhile.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_set_writes_aside(host: &DocumentHost) {
    host.set_writes_aside();
}

/// Queues the writes `host` set aside behind the writes it queued meanwhile. Returns whether any of them stales the
/// paint and hit testing properties, which a recording made while they were set aside did not see.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_queue_writes_set_aside(host: &DocumentHost) -> bool {
    host.queue_writes_set_aside()
}

/// Whether a job applied writes `host` made beside the style update of its document that flew, ahead of its drain.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_applied_writes_beside_flown_style(host: &DocumentHost) -> bool {
    host.applied_writes_beside_flown_style()
}

/// Whether the drain of the style update of `host`'s document published, and the publication waits behind one the host
/// made beside that update.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_holds_publication_of_style_drain(host: &DocumentHost) -> bool {
    host.holds_publication_of_style_drain()
}

/// Destroys `host`, and has the render owner drop the render state of its document, where a job made one, without
/// waiting for it.
///
/// # Safety
///
/// `host` must come from [`document_host_create`], be destroyed once, and no entry may reach the arena of its render
/// state any more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn document_host_destroy(host: *mut DocumentHost) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Box::from_raw(host) }.destroy();
}

impl DocumentHost {
    /// Destroys the host, and has the render owner drop the render state of its document, where a job made one,
    /// without waiting for it. No entry may reach the arena of its render state any more.
    fn destroy(self: Box<Self>) {
        // The document's teardown is the host's own read: a frame in flight lands first, and what it brought back for
        // the host goes unpaid, as the host made nothing of it yet.
        self.take_frame_in(ForcedRead::of_teardown());
        // What writes the host streamed since its last job owe it, it pays as it would after a job.
        if self.streamed.get() {
            self.ask(ForcedRead::of_teardown(), |_| ());
        }
        let DocumentHost {
            document,
            seed,
            host_tables,
            ..
        } = *self;
        assert_eq!(
            host_tables.shells.borrow().len(),
            0,
            "document host destroyed with layout nodes"
        );
        // A state no job made has nothing to drop, and the writes still queued for it go with the host.
        if seed.into_inner().is_none() {
            post_to_render_side(move || owner::retire(document));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style::boundary::StyleChange;
    use crate::css::style::engine_calls::EngineWrite;
    use crate::css::style::input_types::STYLE_REACTION_PSEUDO_INPUTS_MAY_HAVE_CHANGED;
    use crate::render_state::ScriptForcedRead;

    const INHERITED_STYLE_GROUPS: u8 = 0b0010;

    fn style_nodes<const COUNT: usize>(host: &DocumentHost) -> [StyleNodeID; COUNT] {
        let raw = host.ask(ScriptForcedRead::for_test(), |state| {
            let mut raw = [0; COUNT];
            state.engine_mut().allocate_style_nodes(&mut raw);
            raw
        });
        raw.map(|raw| StyleNodeID::from_raw(raw).unwrap())
    }

    fn record_input(host: &DocumentHost, node: StyleNodeID) {
        host.queue_change(ArenaChange::Style(StyleChange::RecordDerivedElementStyleInput {
            node,
            reaction: STYLE_REACTION_PSEUDO_INPUTS_MAY_HAVE_CHANGED,
            inherited_style_groups: INHERITED_STYLE_GROUPS,
        }));
    }

    fn begin_drain(host: &DocumentHost) {
        *host.flown_style.borrow_mut() = Some(FlownStyle::Draining);
        host.changes.stop_holding_style();
    }

    /// How many rows the engine's table of text nodes grows by: it only notices a gap that reaches past them.
    const TEXT_ROWS_PER_GROWTH: u32 = 64;

    fn queue_text_arrival(host: &DocumentHost, index: u32) {
        host.queue_change(ArenaChange::Engine(
            crate::css::style::engine_calls::EngineWrite::text_arrival_for_test(StyleNodeID::text(index)),
        ));
    }

    #[test]
    fn text_nodes_take_their_identities_in_order_beside_a_style_update_that_flew() {
        let host = TestHost::new();
        let host = host.host();
        host.changes.take_for_flight(true);
        (1..=TEXT_ROWS_PER_GROWTH).for_each(|index| queue_text_arrival(host, index));
        begin_drain(host);
        queue_text_arrival(host, TEXT_ROWS_PER_GROWTH + 1);
        host.ask(ScriptForcedRead::for_test(), |_| ());
        host.end_style_drain();
        host.ask(ScriptForcedRead::for_test(), |_| ());
    }

    #[test]
    fn text_nodes_take_their_identities_in_order_as_writes_are_set_aside() {
        let host = TestHost::new();
        let host = host.host();
        (1..=TEXT_ROWS_PER_GROWTH).for_each(|index| queue_text_arrival(host, index));
        host.set_writes_aside();
        queue_text_arrival(host, TEXT_ROWS_PER_GROWTH + 1);
        host.ask(ScriptForcedRead::for_test(), |_| ());
        host.queue_writes_set_aside();
        host.ask(ScriptForcedRead::for_test(), |_| ());
    }

    #[test]
    fn a_click_supersedes_a_lane_hover_before_boundary_dispatch() {
        let host = TestHost::new();
        let host = host.host();
        let _ = host.ticks.pointer_moved(super::super::clock::PendingPointer {
            position: Some(FloatPoint { x: 20.0, y: 20.0 }),
            buttons: 0,
            scrolled_since_frame: false,
            input_event_id: 1,
        });
        host.take_clock_lanes_in(1, 1);
        assert!(host.hover_events_owed.get().is_some());

        assert!(!host.mouse_event_is_outdated(2, false));
        assert!(!host.mouse_event_is_outdated(3, false));
        assert!(host.take_hover_events_owed().is_none());
    }

    #[test]
    fn test_reset_forgets_hover_already_owed_to_the_host() {
        use super::super::clock::{LaneMove, LaneReport, PendingPointer, document_host_forget_pointer_for_testing};

        let host = TestHost::new();
        let host = host.host();
        let [target] = style_nodes(host);
        let _ = host.ticks.pointer_moved(PendingPointer {
            position: Some(FloatPoint { x: 50.0, y: 50.0 }),
            buttons: 0,
            scrolled_since_frame: false,
            input_event_id: 1,
        });
        host.keep_what_lanes_did(
            Some(LaneReport {
                last_move: Some(LaneMove {
                    input_event_id: 1,
                    target: Some(Some(target)),
                    handed: false,
                }),
                ..Default::default()
            }),
            0,
        );
        assert!(host.hover_events_owed.get().is_some());
        assert!(host.lane_hover_target_for(1).is_some());

        document_host_forget_pointer_for_testing(host);

        assert!(host.take_hover_events_owed().is_none());
        assert!(host.lane_hover_target_for(1).is_none());
        assert!(host.ticks.newest_pointer().is_none());
        assert!(!host.ticks.pointer_waits());
        host.take_in_what_clock_lanes_did(0);
        assert!(host.take_hover_events_owed().is_none());
    }

    #[test]
    fn the_plan_of_an_earlier_update_leaves_a_later_take_in_standing() {
        let host = TestHost::new();
        let host = host.host();
        host.take_clock_lanes_in(1, 0);
        // The update before ends as the next one runs, after the next one took the lanes in.
        host.take_clock_lanes_in(2, 0);
        host.seal_clock_plan(None, 1);
        assert!(
            host.lanes_wait_for_the_update(),
            "the lanes wait for the plan of the update that took them in last"
        );
        host.seal_clock_plan(None, 2);
        assert!(!host.lanes_wait_for_the_update());
    }

    fn render_state_has_deferred_inputs(host: &DocumentHost, nodes: &[StyleNodeID]) -> bool {
        owner::with_state(host.document, None, |state| {
            nodes
                .iter()
                .all(|&node| state.engine_mut().has_deferred_element_style_input(node))
        })
    }

    #[test]
    fn a_batch_of_writes_streams_to_the_render_state_before_any_job() {
        let host = DocumentHost::for_test();
        let nodes: [StyleNodeID; DocumentHost::STREAMED_WRITES] = style_nodes(&host);
        for &node in &nodes[..DocumentHost::STREAMED_WRITES - 1] {
            record_input(&host, node);
        }
        assert!(
            !render_state_has_deferred_inputs(&host, &nodes[..1]),
            "a batch is not due yet"
        );
        record_input(&host, nodes[DocumentHost::STREAMED_WRITES - 1]);
        assert!(host.changes.is_empty());
        assert!(render_state_has_deferred_inputs(&host, &nodes));
        assert!(host.streamed.get());
        host.ask(ScriptForcedRead::for_test(), |_| ());
        assert!(
            !host.streamed.get(),
            "the next job brings back what the streamed writes owe"
        );
    }

    /// A host whose last job left the document's layout up to date.
    fn host_with_fresh_layout() -> (DocumentHost, crate::layout::node_data::NodeSlotId) {
        let host = DocumentHost::for_test();
        let viewport = host.with_arena_for_test(|arena| {
            let viewport = arena.allocate_unbound();
            arena.set_layout_root(viewport);
            arena.reset_layout_update_flags_in_subtree(viewport);
            viewport
        });
        host.ask(ScriptForcedRead::for_test(), |_| ());
        assert_eq!(host.known_layout_up_to_date_unless_built(), Some(true));
        (host, viewport)
    }

    #[test]
    fn writes_of_the_paint_state_alone_leave_fresh_layout_known() {
        use crate::layout::layout_changes::LayoutChange;
        use crate::painting::paint_changes::PaintChange;
        let (host, viewport) = host_with_fresh_layout();
        host.queue_change(ArenaChange::Layout(LayoutChange::InvalidateSearchableText));
        host.queue_change(ArenaChange::Paint(PaintChange::NoteVisualContextBoxDirty {
            node: viewport,
            kind: crate::painting::visual_context::dirty::VisualContextBoxDirtyKind::StyleValueChange,
        }));
        assert_eq!(host.known_layout_up_to_date_unless_built(), Some(true));
        assert_eq!(host.changes.moves().rows, RowWrite::None);

        host.queue_change(ArenaChange::Layout(LayoutChange::SetNeedsLayoutUpdate {
            node: viewport,
        }));
        assert_eq!(host.known_layout_up_to_date_unless_built(), None);
    }

    #[test]
    fn clearing_paint_facts_the_rows_never_held_queues_nothing() {
        let (host, viewport) = host_with_fresh_layout();
        crate::painting::paint_changes::set_layer_image_paint_facts(&host, viewport, Vec::new());
        crate::painting::paint_changes::clear_search_text(&host);
        assert!(host.changes.is_empty());
        assert_eq!(host.known_layout_up_to_date_unless_built(), Some(true));
    }

    #[test]
    fn only_consume_an_input_that_may_have_been_deferred() {
        let host = DocumentHost::for_test();
        let [node] = style_nodes(&host);
        host.queue_change(ArenaChange::Style(StyleChange::UnlinkStyleNodeFromDomOrder {
            node,
            parent: None,
        }));
        let queued = host.changes.len();
        host.consume_element_style_input(node);
        assert_eq!(host.changes.len(), queued);

        record_input(&host, node);
        host.consume_element_style_input(node);
        host.ask(ScriptForcedRead::for_test(), |state| {
            assert!(!state.engine_mut().has_deferred_element_style_input(node));
        });

        record_input(&host, node);
        host.ask(ScriptForcedRead::for_test(), |state| {
            assert!(state.engine_mut().has_deferred_element_style_input(node));
        });
        host.consume_element_style_input(node);
        host.ask(ScriptForcedRead::for_test(), |state| {
            assert!(!state.engine_mut().has_deferred_element_style_input(node));
        });
    }

    #[test]
    fn a_held_style_write_can_defer_an_input_before_it_is_consumed() {
        let host = DocumentHost::for_test();
        let [node] = style_nodes(&host);
        assert!(host.take_queued_changes_for_flight(true).is_empty());
        record_input(&host, node);
        host.consume_element_style_input(node);
        begin_drain(&host);
        host.end_style_drain();
        host.ask(ScriptForcedRead::for_test(), |state| {
            assert!(!state.engine_mut().has_deferred_element_style_input(node));
        });
    }

    /// Writes a row of the host's and publishes it.
    fn publish_a_row(host: &DocumentHost) {
        crate::css::style::engine_calls::mint_style_nodes(host, 1);
        host.publish_element_writes();
    }

    #[test]
    fn a_publication_of_a_style_drain_stays_behind_those_made_beside_the_update() {
        let host = TestHost::new();
        let host = host.host();
        host.changes.take_for_flight(true);
        publish_a_row(host);
        begin_drain(host);
        assert!(!host.holds_publication_of_style_drain());
        host.ask(ScriptForcedRead::for_test(), |_| ());
        publish_a_row(host);
        assert!(host.holds_publication_of_style_drain());
        host.queue_change(ArenaChange::Engine(EngineWrite::SlotAssignedNodes));
        assert_eq!(host.changes.held_style.borrow().len(), 3);
        assert!(matches!(
            host.changes.held_style.borrow().last(),
            Some(ArenaChange::Engine(EngineWrite::SlotAssignedNodes))
        ));
        host.end_style_drain();
        assert!(!host.holds_publication_of_style_drain());
        assert!(host.changes.held_style.borrow().is_empty());
        host.ask(ScriptForcedRead::for_test(), |_| ());
    }

    #[test]
    fn a_publication_of_a_style_drain_waits_for_no_other() {
        let host = TestHost::new();
        let host = host.host();
        host.changes.take_for_flight(true);
        begin_drain(host);
        publish_a_row(host);
        assert!(!host.holds_publication_of_style_drain());
        assert!(host.changes.held_style.borrow().is_empty());
        host.end_style_drain();
    }

    #[test]
    fn writes_beside_a_style_drain_stay_queued() {
        let host = DocumentHost::for_test();
        let nodes: [StyleNodeID; DocumentHost::STREAMED_WRITES] = style_nodes(&host);
        begin_drain(&host);
        for node in nodes {
            record_input(&host, node);
        }
        assert_eq!(host.changes.len(), DocumentHost::STREAMED_WRITES);
        assert!(!host.streamed.get());
        host.end_style_drain();
    }
}
