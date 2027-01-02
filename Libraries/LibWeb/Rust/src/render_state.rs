/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Each document's render state, which the Render thread owns.
//!
//! A document's [`RenderState`] is what its style, layout and paint preparation compute over: its layout arena and
//! what lives beside it. It lives on the Render thread, the render owner, which makes it the first time a job of
//! the document reaches it and drops it there (see [`owner`]). The [`DocumentHost`] names it, and reaches it only with
//! a job it hands the owner: a job it runs there and waits for, the writes it queued, which go first or are posted
//! ahead, or a frame that flies beside the host until the host takes it in. Nothing on the host's thread can name the state, so nothing there reaches it.

use crate::css::style::StyleEngineHandle;
use crate::layout::ArenaHandle;
use std::cell::{Cell, RefCell};

mod clock;
pub(crate) mod devtools;
mod document_host;
mod owner;
pub(crate) mod vector_image_fork;
pub(crate) use owner::{process_style, release_unused_memory_of_style_layout_threads};
mod wait;

pub(crate) use clock::hover::{EffectTimings, HoverPlan, resolve_predefined_cursor, standard_cursor_for_css_cursor};
pub use clock::hover::{FfiHoverPlanInputs, FfiPageCursor, SelectionDragForLanes, StandardCursor};
pub(crate) use clock::hover::{
    inject_pointer_for_testing, inject_pointer_left_for_testing, inject_pointer_rest_for_testing,
    move_pointer_for_testing,
};
pub(crate) use clock::{ClockPlan, CommittedContent, CommittedFrame, LaneDelivery, SampledFrame};
pub(crate) use clock::{
    FfiClockLaneState, FfiScrollOffset, clock_lane_is_coming_for_testing, clock_lane_state_for_testing,
    inject_clock_tick_for_testing, mouse_event_is_outdated, presented_border_box_for_testing,
    presented_color_for_testing, presented_compositor_animation_properties_for_testing, presented_opacity_for_testing,
    presented_scroll_offset_for_testing, selection_for_testing,
};
pub use document_host::DocumentHost;
pub(crate) use document_host::OwedWorkPayment;
#[cfg(test)]
pub(crate) use document_host::TestHost;
pub use wait::BegunRead;
pub(crate) use wait::held_node_entries;
pub(crate) use wait::{ForcedRead, LockstepProof, NodeRead, RenderWait, ScriptForcedRead, TaskBoundary};

/// One document's render state, on the render owner.
pub(crate) struct RenderState {
    /// The layout arena. It links the style engine below, which outlives it.
    arena: Box<ArenaHandle>,
    /// The document's style engine, which the state owns through the handle the arena links. Every borrow of the
    /// engine comes from this one pointer, and a borrow of the state borrows it mutably only where it reaches the
    /// engine alone.
    engine: StyleEngineHandle,
    /// What the writes the state applied since the host's last job ended owe the host, which the host pays once it has
    /// the job back.
    owed: Vec<crate::layout::tree_mutation::HostWorkDue>,
    /// The layout tree update marks the writes the host streamed since its last job made, apart from the marks the host
    /// holds, which the host's next job folds into those it is lent.
    streamed_marks: Option<crate::layout::tree_update_marks::LayoutTreeUpdateMarks>,
    /// The times the document's frames are sampled at.
    sample_clock: clock::SampleClock,
}

impl RenderState {
    /// Makes the state `seed` describes, whose style engine shares `process_style` with the other documents', and whose
    /// style passes run on `style_layout_pool`.
    fn new(
        seed: owner::StateSeed,
        process_style: &std::sync::Arc<crate::css::style::ProcessStyle>,
        style_layout_pool: &std::sync::Arc<crate::style_layout_pool::StyleLayoutPool>,
    ) -> Self {
        let owner::StateSeed { shared } = seed;
        let mut arena = Box::new(ArenaHandle::new());
        let mut engine = Box::new(crate::css::style::StyleEngine::with_process_style(process_style));
        engine.share_style_layout_pool(style_layout_pool.clone());
        engine.share_random_base_values_have_been_drawn(shared.random_base_values_have_been_drawn);
        engine.share_declaration_block_versions(shared.declaration_block_versions);
        engine.share_container_effects_held(shared.container_effects_held);
        engine.share_tree_depth(shared.deepest_element, shared.link_rows_written);
        let engine = StyleEngineHandle::create(engine);
        arena
            .arena_mut()
            .share_svg_paint_resources_enrolled(shared.svg_paint_resources_enrolled);
        arena
            .arena_mut()
            .share_line_and_letter_styles_derived(shared.line_and_letter_styles_derived);
        arena
            .arena_mut()
            .share_text_rows_noted_for_first_paint(shared.text_rows_noted_for_first_paint);
        arena.arena_mut().set_style_engine(engine);
        Self {
            arena,
            engine,
            owed: Vec::new(),
            streamed_marks: None,
            sample_clock: clock::SampleClock::default(),
        }
    }

    /// Runs `job` on the state with `marks`, the layout tree update marks the document's host lends it, if it lends
    /// them, and answers them back, with the marks the writes it streamed made since folded in.
    fn with_marks<R>(
        &mut self,
        marks: Option<crate::layout::tree_update_marks::LayoutTreeUpdateMarks>,
        job: impl FnOnce(&mut Self) -> R,
    ) -> (R, Option<crate::layout::tree_update_marks::LayoutTreeUpdateMarks>) {
        let Some(mut marks) = marks else {
            return (job(self), None);
        };
        if let Some(streamed) = self.streamed_marks.take() {
            marks.fold(streamed);
        }
        *self.arena.arena_mut().layout_tree_update_marks_mut() = marks;
        let answer = job(self);
        (
            answer,
            Some(std::mem::take(self.arena.arena_mut().layout_tree_update_marks_mut())),
        )
    }

    /// Applies `changes`, writes the host streamed to the state beside its task, into marks of their own, which the
    /// host's next job folds into the marks it is lent: the host keeps its marks, and reads them as it reads them while
    /// its writes wait in its queue.
    fn apply_streamed(&mut self, changes: Vec<ArenaChange>) {
        let streamed = self.streamed_marks.take().unwrap_or_default();
        *self.arena.arena_mut().layout_tree_update_marks_mut() = streamed;
        self.apply(changes);
        self.streamed_marks = Some(std::mem::take(self.arena.arena_mut().layout_tree_update_marks_mut()));
    }

    /// A fork of the state, as it is now: a copy of it that the render clock may write and present from while the host
    /// goes on writing the state, which neither sees the other's writes. See [`crate::fork`].
    pub(crate) fn fork(&self) -> RenderFork {
        let mut engine = Box::new(self.engine_ref().clone());
        engine.detach_host_flags_for_fork();
        engine.detach_tree_depth_for_fork();
        let engine = StyleEngineHandle::create(engine);
        let arena = Box::new(self.arena.fork(engine));
        RenderFork(std::mem::ManuallyDrop::new(Self {
            arena,
            engine,
            owed: Vec::new(),
            streamed_marks: None,
            sample_clock: self.sample_clock.clone(),
        }))
    }

    /// A fork of the state that shares no row with it, for a thread that does not hold the render owner's slot to lay out
    /// and record: a [`RenderFork`] reads rows the host writes, which only holding the slot keeps apart. It copies every
    /// row, so it costs more than a [`RenderFork`]. It is made on the owner, as any fork is.
    pub(crate) fn detached_fork(&self) -> DetachedFork {
        let fork = self.fork();
        let mut engine = Box::new(fork.engine_ref().clone());
        engine.detach_host_flags_for_fork();
        engine.detach_tree_depth_for_fork();
        let engine = StyleEngineHandle::create(engine);
        let arena = Box::new(fork.arena.detached_fork(engine));
        DetachedFork(RenderFork(std::mem::ManuallyDrop::new(Self {
            arena,
            engine,
            owed: Vec::new(),
            streamed_marks: None,
            sample_clock: self.sample_clock.clone(),
        })))
    }

    /// Drops the state, which must hold no layout node any more.
    fn retire(self) {
        let Self {
            arena, engine, owed, ..
        } = self;
        assert!(owed.is_empty(), "every job's host pays what its writes owe it");
        assert_eq!(
            arena.arena().live_slot_count(),
            0,
            "layout node arena destroyed with live slots"
        );
        drop(arena);
        // SAFETY: The state made the handle, and the arena that linked it is gone.
        drop(unsafe { engine.destroy() });
    }

    /// How far the arena's rows have been written, which the host keeps to know whether the rows it holds still read
    /// as the arena.
    pub(crate) fn rows_version(&self) -> crate::layout::RowsVersion {
        self.arena.arena().rows_version()
    }

    /// Applies `changes`, writes the host queued, in the order the host made them.
    fn apply(&mut self, changes: impl IntoIterator<Item = ArenaChange>) {
        for change in changes {
            change.apply(self);
        }
    }

    /// Takes what the writes the state applied owe the host, for the host to pay once it has the job back, what the
    /// host learns of the engine's deferred element style inputs, where they moved, and the facts of the state as the
    /// job leaves it.
    fn take_owed(&mut self) -> Owed {
        for work in &mut self.owed {
            work.follow_rows(self.arena.arena());
        }
        self.engine_mut().resolve_relational_arrival_keys();
        let engine = self.engine_ref();
        let arena = self.arena.arena();
        let facts = StateFacts {
            rows_version: self.rows_version(),
            engine: EngineFacts {
                has_pending_style_update: engine.has_pending_transaction(),
                has_deferred_element_style_inputs: engine.has_deferred_element_style_inputs(),
                has_size_containers_needing_evaluation_after_layout: engine
                    .has_size_containers_needing_evaluation_after_layout(),
                may_have_styles_decided_by_size_containers: engine.may_have_styles_decided_by_size_containers(),
                may_have_elements_remembering_size: engine.may_have_elements_remembering_size(),
            },
            arena: ArenaFacts {
                layout_is_up_to_date_unless_built: arena.layout_is_up_to_date(false),
                rendering_preparation_pending: crate::painting::paint_passes::is_rendering_preparation_pending(arena),
                may_have_auto_content_visibility: arena.may_have_auto_content_visibility(),
                may_skip_contents: arena.may_skip_contents(),
                may_have_position_options: arena.may_have_position_options(),
                may_lay_out_boxes_by_scrolled_anchors: arena.may_lay_out_boxes_by_scrolled_anchors(),
                may_have_default_scroll_shift_anchor: arena.has_default_scroll_shift_anchor(),
            },
            selector_attribute_value_text_requirements_version: engine
                .selector_attribute_value_text_requirements_version(),
            relational_arrival_keys_version: engine.relational_arrival_keys_version(),
            selectors_test_local_link: engine.selectors_test_local_link(),
            selectors_test_validity: engine.selectors_test_validity(),
        };
        let selector_value_text_names = std::sync::Arc::clone(engine.selector_attribute_value_text_names());
        let selector_tested_attribute_names = std::sync::Arc::clone(engine.selector_tested_attribute_names());
        let relational_arrival_keys = std::sync::Arc::clone(engine.relational_arrival_keys());
        Owed {
            work: std::mem::take(&mut self.owed),
            deferred_inputs: self.engine_mut().take_moved_deferred_element_style_inputs(),
            released_style_nodes: self.engine_mut().take_released_style_nodes(),
            facts,
            selector_value_text_names,
            selector_tested_attribute_names,
            relational_arrival_keys,
        }
    }

    /// The style engine, to read.
    pub(crate) fn engine_ref(&self) -> &crate::css::style::StyleEngine {
        // SAFETY: The engine lives as long as the state, and is borrowed mutably only through a mutable borrow of it.
        unsafe { self.engine.get() }
    }

    /// The style engine, borrowed for as long as the state is.
    pub(crate) fn engine_mut(&mut self) -> &mut crate::css::style::StyleEngine {
        // SAFETY: As for a change.
        unsafe { self.engine.get_mut() }
    }

    /// Install the style update in the boxes the render side styles. Mark the effects
    /// that still need the host to style the boxes and return what was installed.
    pub(crate) fn install_styles(
        &mut self,
        rows: &[crate::css::style::bridge::FfiStyleDelta],
        effects: &mut [crate::css::style::pipeline::main_effects::InstalledElementEffects],
    ) -> crate::layout::StyledRows {
        use crate::layout::tree_mutation::{HostCalls, OwedHostWork};
        self.engine_mut().begin_reinheriting_for_install();
        let arena = self.arena.arena_mut();
        let work = OwedHostWork::default();
        arena.queue_box_presence();
        let styled = arena.install_styles(HostCalls(&work), rows, effects);
        let host_work = work.resolve(arena);
        self.engine_mut().end_reinheriting_for_install();
        if !host_work.is_empty() {
            self.owed.push(host_work);
        }
        styled
    }

    /// The style engine, and the layout arena beside it.
    pub(crate) fn engine_and_arena(
        &mut self,
    ) -> (&mut crate::css::style::StyleEngine, &crate::layout::LayoutNodeArena) {
        // SAFETY: As for a change. The arena only links the engine.
        (unsafe { self.engine.get_mut() }, self.arena.arena())
    }

    /// The style engine to read, beside the layout arena to write.
    pub(crate) fn engine_ref_and_arena_mut(
        &mut self,
    ) -> (&crate::css::style::StyleEngine, &mut crate::layout::LayoutNodeArena) {
        // SAFETY: As for a change. The arena only links the engine, and its caller changes the engine through neither.
        (unsafe { self.engine.get() }, self.arena.arena_mut())
    }

    /// The layout arena.
    pub(crate) fn arena_mut(&mut self) -> &mut crate::layout::LayoutNodeArena {
        self.arena.arena_mut()
    }

    /// The handle of the layout arena, which a layout round runs over.
    pub(crate) fn arena_handle_mut(&mut self) -> &mut ArenaHandle {
        &mut self.arena
    }

    /// Runs `round` in a frame. Answers what the round owes with the rows it published after it, where it laid anything
    /// out.
    fn run_round(
        &mut self,
        round: crate::layout::SealedRound,
        stop: &crate::stage_thread::StopWord,
    ) -> Option<(crate::layout::FlownRound, crate::layout::row_reads::RowSnapshot)> {
        let mut round = round.run(&mut self.arena, stop)?;
        let row_style_changes = round.take_row_style_changes();
        if !row_style_changes.is_empty() {
            self.owed.push(row_style_changes);
        }
        let rows = self
            .arena
            .arena_mut()
            .publish_row_snapshot(crate::layout::row_reads::MeasuredOverflow::None);
        Some((round, rows))
    }
}

/// What a frame that flew brings its host back: what its style update answered, where it flew with one, what its
/// layout round owes with the rows it published after it, where it ran one, and the emptied buffer of the writes it
/// took, which the host's queue keeps.
pub(crate) struct Landing {
    style: Option<crate::css::style::style_job::StyleJobAnswer>,
    round: Option<(crate::layout::FlownRound, crate::layout::row_reads::RowSnapshot)>,
    changes: Vec<ArenaChange>,
    /// The layout tree update marks the host lent the frame.
    marks: Option<crate::layout::tree_update_marks::LayoutTreeUpdateMarks>,
    /// What the writes the frame applied owe the host.
    owed: Owed,
}

/// What a job or a frame leaves its host to take back: what the writes it applied owe the host, and the element style
/// inputs the engine defers as it ended, where they moved.
pub(crate) struct Owed {
    work: Vec<crate::layout::tree_mutation::HostWorkDue>,
    deferred_inputs: Option<Vec<crate::css::style::engine_calls::DeferredInput>>,
    /// The style node identities the end of a transaction released, for the host to mint again.
    released_style_nodes: Vec<u32>,
    facts: StateFacts,
    /// The attribute names whose value text the engine's selectors read, as of `facts`.
    selector_value_text_names: crate::css::style::SelectorAttributeNames,
    /// The attribute names the engine's selectors test in any way, as the job left them.
    selector_tested_attribute_names: crate::css::style::SelectorAttributeNames,
    /// What an arrival has to carry to reach a `:has()` anchor, as the job left it.
    relational_arrival_keys: std::sync::Arc<crate::css::style::RelationalArrivalKeys>,
}

/// What a document's render state answers of itself as a job or a frame leaves it, which the host reads in place for as
/// long as it writes nothing that moves it: only the host's jobs and frames write the state.
#[derive(Clone, Copy)]
pub(crate) struct StateFacts {
    /// How far the arena's rows had been written.
    pub(crate) rows_version: crate::layout::RowsVersion,
    pub(crate) engine: EngineFacts,
    pub(crate) arena: ArenaFacts,
    /// Where the engine's selectors' requirements of attribute value text are.
    pub(crate) selector_attribute_value_text_requirements_version: u64,
    /// Where what an arrival has to carry to reach a `:has()` anchor is.
    pub(crate) relational_arrival_keys_version: u64,
    /// Whether the engine's selectors test `:local-link`.
    pub(crate) selectors_test_local_link: bool,
    pub(crate) selectors_test_validity: bool,
}

/// What the style engine answers of itself as a job or a frame leaves it, which only a write to the engine moves (see
/// [`ArenaChange::moves`]).
#[derive(Clone, Copy)]
pub(crate) struct EngineFacts {
    pub(crate) has_pending_style_update: bool,
    pub(crate) has_deferred_element_style_inputs: bool,
    pub(crate) has_size_containers_needing_evaluation_after_layout: bool,
    pub(crate) may_have_styles_decided_by_size_containers: bool,
    pub(crate) may_have_elements_remembering_size: bool,
}

/// What the arena answers of itself as a job or a frame leaves it, which a write to the engine or the arena may move (see
/// [`ArenaChange::moves`]).
#[derive(Clone, Copy)]
pub(crate) struct ArenaFacts {
    /// Whether the layout is up to date, unless the document's layout tree update marks ask for a build of it.
    pub(crate) layout_is_up_to_date_unless_built: bool,
    /// Whether preparing the document for rendering has something to do.
    pub(crate) rendering_preparation_pending: bool,
    /// Whether a row has ever been given a style with `content-visibility: auto`.
    pub(crate) may_have_auto_content_visibility: bool,
    /// Whether a row has ever been given a style with a `content-visibility` other than `visible`.
    pub(crate) may_skip_contents: bool,
    /// Whether a box was laid out with position options, or has a last successful position option.
    pub(crate) may_have_position_options: bool,
    pub(crate) may_lay_out_boxes_by_scrolled_anchors: bool,
    /// Whether a box was ever laid out with a default anchor box.
    pub(crate) may_have_default_scroll_shift_anchor: bool,
}

// Every write the host makes is moved through its queue and into the render state, so a variant that carries a large
// payload inline instead of behind a pointer makes every write slower.
const _: () = assert!(std::mem::size_of::<ArenaChange>() <= 72);

/// A write the host makes to a document's render state, as owned data the state applies in the order the host made
/// it, before anything that reads what it changes.
pub(crate) enum ArenaChange {
    /// A write to the document's layout marks or layout facts.
    Layout(crate::layout::layout_changes::LayoutChange),
    /// A write to the document's paint state.
    Paint(crate::painting::paint_changes::PaintChange),
    /// A write to the document's style engine.
    Style(crate::css::style::boundary::StyleChange),
    /// A hand-written write to the document's style engine.
    Engine(crate::css::style::engine_calls::EngineWrite),
    /// What is left of the boxes of the nodes the identities name is detached as the nodes leave the document (see
    /// [`crate::layout::tree_builder::detach_remaining_rows_for_removal`]), which owes the host what it pays once the
    /// job that applies it is done.
    DetachForRemoval(Box<[u32]>),
    /// The anonymous rows below the row inherit its style again (see
    /// [`crate::layout::LayoutNodeArena::reinherit_anonymous_descendants`]), which owes their layout
    /// nodes the records they take, paid once the job that applies it is done.
    ReinheritAnonymousDescendants(crate::layout::node_data::NodeSlotId),
    /// The anonymous boxes that give the text of a `display: contents` element its style take it again.
    ReinheritDisplayContentsText(crate::css::style::tree::StyleNodeID),
    /// The `::first-letter` boxes whose element containing the letter took another style, and the content of the lines
    /// that rules for `::first-line` apply to, take their style again.
    RefreshLineAndLetterStyles,
    /// A write to the document's style sheets, with whether the engine's selectors may ask more of the host once the
    /// engine has applied it than the host knew them to ask as it queued the write.
    Rule {
        write: crate::css::style::rule_writes::RuleWrite,
        may_move_selectors: bool,
    },
}

impl ArenaChange {
    /// Whether the change writes what the paint and hit testing properties are prepared from: all but a style write that
    /// only keeps the engine from reclaiming records do.
    pub(crate) fn stales_paint_preparation(&self) -> bool {
        !matches!(self, Self::Style(change) if change.only_keeps_records_alive())
    }

    /// Whether the change leaves the render state showing what the frame sampled last showed: it takes in the recording
    /// of that frame, which a lane's fork takes in too, or only keeps the engine from reclaiming records.
    pub(crate) fn keeps_the_presented_frame(&self) -> bool {
        match self {
            Self::Paint(crate::painting::paint_changes::PaintChange::TakeInRecording { .. }) => true,
            Self::Style(change) => change.only_keeps_records_alive(),
            _ => false,
        }
    }
}

impl ArenaChange {
    /// Applies the change to `state`. A style change reaches the engine only through the state's own borrow of it.
    fn apply(self, state: &mut RenderState) {
        let arena = state.arena.arena_mut();
        let owed = &mut state.owed;
        match self {
            Self::Layout(change) => {
                let host_work = change.apply_owing(arena);
                if !host_work.is_empty() {
                    owed.push(host_work);
                }
            }
            Self::DetachForRemoval(nodes) => owed.push(
                crate::layout::layout_changes::LayoutWrite::DetachRemainingRowsForRemoval(&nodes)
                    .apply(arena)
                    .host_work,
            ),
            // A job or frame the host has not had back yet may have freed the row since.
            Self::ReinheritAnonymousDescendants(node) => {
                if arena.slot_is_live(node) {
                    owed.push(
                        crate::layout::layout_changes::LayoutWrite::ReinheritAnonymousDescendants { node }
                            .apply(arena)
                            .host_work,
                    );
                }
            }
            Self::ReinheritDisplayContentsText(element) => owed.push(
                crate::layout::layout_changes::LayoutWrite::ReinheritDisplayContentsText { element }
                    .apply(arena)
                    .host_work,
            ),
            Self::RefreshLineAndLetterStyles => owed.push(
                crate::layout::layout_changes::LayoutWrite::RefreshLineAndLetterStyles
                    .apply(arena)
                    .host_work,
            ),
            Self::Paint(change) => change.apply(arena),
            Self::Style(change) => change.apply(state.engine_mut()),
            Self::Engine(write) => write.apply(state.engine_mut()),
            Self::Rule { write, .. } => write.apply(state.engine_mut()),
        }
    }

    /// Whether the change publishes what the host wrote of its elements since its last barrier.
    fn is_publication(&self) -> bool {
        matches!(
            self,
            Self::Engine(crate::css::style::engine_calls::EngineWrite::Publish(_))
        )
    }

    fn is_mint(&self) -> bool {
        use crate::css::style::engine_calls::EngineWrite;
        matches!(
            self,
            Self::Engine(EngineWrite::MintStyleNodes(_) | EngineWrite::TextArrivals(_))
        )
    }

    /// Whether the change writes what the document's style engine computes from. A mint of style node identities does
    /// not: it makes them live in the engine's tree, in the order the host minted them, so it need not wait for the
    /// drain of a transaction that flew.
    fn writes_style(&self) -> bool {
        match self {
            Self::Style(_) => true,
            Self::Engine(_) if self.is_mint() => false,
            Self::Engine(_) => true,
            Self::Rule { .. } => true,
            Self::Layout(_)
            | Self::Paint(_)
            | Self::DetachForRemoval(_)
            | Self::ReinheritAnonymousDescendants(_)
            | Self::ReinheritDisplayContentsText(_)
            | Self::RefreshLineAndLetterStyles => false,
        }
    }

    /// What the change may move of what the host knows of the render state (see [`StateFacts`]): a write to the paint
    /// state moves no fact, nor do some style and layout writes, and a write to the layout boxes alone never moves what
    /// the engine answers.
    fn moves(&self) -> Moves {
        let (engine_facts, arena_facts) = match self {
            Self::Paint(_) => (false, false),
            Self::Layout(change) => (false, change.may_move_facts()),
            Self::Style(change) => (change.may_move_facts(), change.may_move_facts()),
            Self::Engine(write) => (write.may_move_facts(), write.may_move_facts()),
            // Detaching boxes may pin or release style records but stages no style input.
            Self::DetachForRemoval(_) => (false, true),
            Self::ReinheritAnonymousDescendants(_)
            | Self::ReinheritDisplayContentsText(_)
            | Self::RefreshLineAndLetterStyles
            | Self::Rule { .. } => (true, true),
        };
        Moves {
            rows: self.row_write(),
            engine_facts,
            deferred_element_style_inputs: engine_facts && !self.never_defers_element_style_input(),
            arena_facts,
            selectors: matches!(
                self,
                Self::Rule {
                    may_move_selectors: true,
                    ..
                }
            ),
        }
    }

    /// Whether the change is one of the writes a node makes as it leaves the document which may move another fact of
    /// the engine, but never defer the style input of an element.
    fn never_defers_element_style_input(&self) -> bool {
        use crate::css::style::boundary::StyleChange;
        use crate::css::style::engine_calls::EngineWrite;
        matches!(
            self,
            Self::Style(StyleChange::ConsumeElementStyleInput { .. }) | Self::Engine(EngineWrite::RetireTexts(_))
        )
    }

    /// How far the change may write the rows.
    fn row_write(&self) -> RowWrite {
        match self {
            Self::Layout(change) => change.row_write(),
            Self::Paint(change) => change.row_write(),
            Self::DetachForRemoval(_) => RowWrite::Identities,
            Self::ReinheritAnonymousDescendants(_)
            | Self::ReinheritDisplayContentsText(_)
            | Self::RefreshLineAndLetterStyles => RowWrite::NamedStyles,
            Self::Style(_) | Self::Engine(_) | Self::Rule { .. } => RowWrite::None,
        }
    }
}

/// How far a change may write a document's rows.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum RowWrite {
    #[default]
    None,
    /// What a row holds, but neither its style record, what it is, nor the row a node is bound to (see
    /// [`crate::layout::LayoutNodeArena::rows_identity_version`]).
    Rows,
    /// The style record of the rows the writes name, the other rows built for their nodes, or anonymous rows, too (see
    /// [`ChangeQueue::may_write_style_of`]).
    NamedStyles,
    /// Any row's style record too.
    Styles,
    /// What a row is, or the row a node is bound to, too.
    Identities,
}

/// Proof that the host's document has no frame in flight: the host has taken it in, or let none fly. Only
/// DocumentHost::layout_waits_for_no_frame() mints it.
pub(crate) struct NoFrameInFlight(());

/// The writes a host queued for its document's render state, in the order the host made them, in two buffers the queue
/// keeps: the writes are applied out of one as the host queues more into the other, so queueing a write allocates only
/// where a buffer grows past what it held before.
#[derive(Default)]
struct ChangeQueue {
    queued: RefCell<Vec<ArenaChange>>,
    /// The empty buffer the host queues into while the writes queued before are applied.
    spare: Cell<Vec<ArenaChange>>,
    /// What the writes queued may move of what the host knows of the render state.
    moves: Cell<Moves>,
    /// The style writes queued beside a style update that flew, which wait to be queued behind the drain of its
    /// reactions, whose next transaction's input they are.
    held_style: RefCell<Vec<ArenaChange>>,
    /// Whether a style write queued now is held: a style update flew, whose reactions the host has not begun to
    /// drain.
    holds_style: Cell<bool>,
    /// Whether a publication queued now, and an engine write that goes with one, is held: the host published as it
    /// drained the reactions of a style update, with a publication made beside the update still held.
    holds_publications: Cell<bool>,
    /// The rows whose style record the writes queued set by name, where they write no other row's but anonymous rows'.
    styled_rows: RefCell<crate::css::style::fast_hash::FastSet<crate::layout::node_data::NodeSlotId>>,
    /// Whether the writes queued give anonymous rows their parent's style again.
    restyles_anonymous_rows: Cell<bool>,
    replaced_paint_facts_positions: RefCell<
        crate::css::style::fast_hash::FastMap<
            (
                crate::layout::tree_update_marks::MarkedBox,
                std::mem::Discriminant<crate::painting::replaced_paint_facts::ReplacedPaintFacts>,
            ),
            usize,
        >,
    >,
    /// The writes set aside while the host reads the render state as it was before them.
    set_aside: RefCell<Vec<ArenaChange>>,
    /// Whether the host reads the render state as it was before the writes set aside.
    sets_writes_aside: Cell<bool>,
}

/// A style write as it joins the writes the render state applies next, in the order it applies them: one the host
/// queues beside a style update that flew joins them only behind the drain of its reactions. Only the change queue
/// makes one, so what follows the engine as it applies the host's writes cannot follow them as the host makes them.
pub(crate) struct QueuedStyleChange<'a>(&'a crate::css::style::boundary::StyleChange);

impl QueuedStyleChange<'_> {
    pub(crate) fn change(&self) -> &crate::css::style::boundary::StyleChange {
        self.0
    }
}

/// What writes may move of what the host knows of the render state (see [`StateFacts`]).
#[derive(Clone, Copy, Default)]
struct Moves {
    /// How far they may write the rows (see [`ArenaChange::row_write`]).
    rows: RowWrite,
    /// A fact of the engine (see [`EngineFacts`]).
    engine_facts: bool,
    /// Whether the engine defers style inputs of elements, by adding one.
    deferred_element_style_inputs: bool,
    /// A fact of the arena (see [`ArenaFacts`]).
    arena_facts: bool,
    /// What the engine's selectors ask of the host, which only a rule write that publishes selectors adds to.
    selectors: bool,
}

impl ChangeQueue {
    /// Whether no write waits, queued or set aside, not counting the held style writes.
    fn is_empty(&self) -> bool {
        self.queued.borrow().is_empty() && self.set_aside.borrow().is_empty()
    }

    /// Whether a write that may move the facts of the engine waits, queued or held.
    fn has_style_writes(&self) -> bool {
        self.moves().engine_facts
            || self
                .held_style
                .borrow()
                .iter()
                .any(|change| change.moves().engine_facts)
    }

    /// How many writes are queued, not counting those held or set aside.
    fn len(&self) -> usize {
        self.queued.borrow().len()
    }

    /// Whether the host reads the render state as it was before the writes it set aside.
    fn sets_writes_aside(&self) -> bool {
        self.sets_writes_aside.get()
    }

    fn moves(&self) -> Moves {
        self.moves.get()
    }

    /// Whether a write set aside marks the box of the row `row`, or the box `marked_box`, for layout.
    fn sets_aside_layout_of(
        &self,
        row: crate::layout::node_data::NodeSlotId,
        marked_box: crate::layout::tree_update_marks::MarkedBox,
    ) -> bool {
        use crate::layout::layout_changes::LayoutChange;
        use crate::layout::tree_update_marks::MarkedBox;
        self.set_aside.borrow().iter().any(|change| match change {
            ArenaChange::Layout(LayoutChange::SetNeedsLayoutUpdate { node }) => *node == row,
            ArenaChange::Layout(LayoutChange::MarkBox { target, marks }) => {
                marks.layout_update && (*target == marked_box || *target == MarkedBox::Row(row))
            }
            _ => false,
        })
    }

    /// Notes what `change`, a write queued, may move.
    fn note(&self, change: &ArenaChange) {
        match change {
            ArenaChange::Layout(crate::layout::layout_changes::LayoutChange::SetNodeStyle { node, .. }) => {
                self.styled_rows.borrow_mut().insert(*node);
            }
            ArenaChange::ReinheritAnonymousDescendants(_)
            | ArenaChange::ReinheritDisplayContentsText(_)
            | ArenaChange::RefreshLineAndLetterStyles => {
                self.restyles_anonymous_rows.set(true);
            }
            _ => {}
        }
        let (moves, change) = (self.moves.get(), change.moves());
        // A write that may rebind a box ends the run of replaced paint facts we can coalesce for it.
        if change.rows == RowWrite::Identities {
            self.replaced_paint_facts_positions.borrow_mut().clear();
        }
        self.moves.set(Moves {
            rows: moves.rows.max(change.rows),
            engine_facts: moves.engine_facts || change.engine_facts,
            deferred_element_style_inputs: moves.deferred_element_style_inputs || change.deferred_element_style_inputs,
            arena_facts: moves.arena_facts || change.arena_facts,
            selectors: moves.selectors || change.selectors,
        });
    }

    /// Notes `change` as it joins the writes the render state applies next, handing a style write to `follow`.
    fn enqueue(&self, change: &ArenaChange, follow: impl FnOnce(QueuedStyleChange<'_>)) {
        self.note(change);
        if let ArenaChange::Style(change) = change {
            follow(QueuedStyleChange(change));
        }
    }

    /// Whether `change`, queued now, is held behind the drain of the reactions of the style update that flew.
    fn holds(&self, change: &ArenaChange) -> bool {
        (self.holds_style.get() && change.writes_style())
            || (self.holds_publications.get()
                && matches!(change, ArenaChange::Engine(write) if write.goes_with_publications()))
    }

    /// Whether the host published as it drained the reactions of a style update, and the publication is held.
    fn holds_publication_of_drain(&self) -> bool {
        self.holds_publications.get()
    }

    fn push(&self, change: ArenaChange, follow: impl FnOnce(QueuedStyleChange<'_>)) {
        use crate::css::style::boundary::StyleChange;
        use crate::css::style::engine_calls::EngineWrite;
        use crate::layout::layout_changes::LayoutChange;
        use crate::painting::paint_changes::PaintChange;
        let mut held = self.holds(&change);
        // NB: A publication holds the rows the host has written so far, and says which it wrote since the one before:
        //     the publications held or set aside before it, whose rows it holds, go ahead of it, with the style writes
        //     they come with, or the engine reads their rows and hears of them only later. So one made while a style
        //     update is drained waits behind those held beside the update, whose rows are the next update's input.
        if !held && change.is_publication() {
            held = self.held_style.borrow().iter().any(ArenaChange::is_publication);
            self.holds_publications.set(held);
            self.queue_style_set_aside_with_a_publication();
        }
        let mut queued = if held {
            self.held_style.borrow_mut()
        } else {
            self.enqueue(&change, follow);
            self.queued.borrow_mut()
        };
        // An epoch of style record views that ends before anything else is queued or applied in it views nothing.
        if matches!(change, ArenaChange::Style(StyleChange::EndStyleRecordViewEpoch))
            && matches!(
                queued.last(),
                Some(ArenaChange::Style(StyleChange::BeginStyleRecordViewEpoch))
            )
        {
            queued.pop();
            return;
        }
        // OPTIMIZATION: Merge marks on the same box across a text write. The write neither reads nor changes
        //               the box, and the marks do not read the characters.
        if let ArenaChange::Layout(LayoutChange::MarkBox { target, marks }) = &change {
            let previous = match &mut queued[..] {
                [.., previous, ArenaChange::Engine(EngineWrite::TextData(..))] if marks.text_data_changed => {
                    Some(previous)
                }
                changes => changes.last_mut(),
            };
            if let Some(ArenaChange::Layout(LayoutChange::MarkBox {
                target: last_target,
                marks: last_marks,
            })) = previous
                && last_target == target
            {
                last_marks.merge(*marks);
                return;
            }
        }
        // Each text write replaces both the characters and the white space facts of the node.
        if let ArenaChange::Engine(EngineWrite::TextData(node, ..)) = &change
            && let Some(ArenaChange::Engine(EngineWrite::TextData(previous, ..))) = queued.last()
            && node == previous
        {
            queued.pop();
        }
        // Replaced content facts replace those of the same kind queued for the same box since the last write that may
        // rebind it. The earlier entry becomes a no-op rather than taking the new facts, as facts queued between them
        // may name the same box another way.
        if let ArenaChange::Paint(PaintChange::SetReplacedPaintFacts { target, facts }) = &change {
            let mut positions = self.replaced_paint_facts_positions.borrow_mut();
            let key = (*target, std::mem::discriminant(facts));
            if let Some(earlier) = positions.remove(&key) {
                debug_assert!(
                    matches!(
                        &queued[earlier],
                        ArenaChange::Paint(PaintChange::SetReplacedPaintFacts { target: earlier_target, .. })
                            if earlier_target == target
                    ),
                    "the queue knows where the facts it queued for a box sit"
                );
                if earlier + 1 == queued.len() {
                    queued.pop();
                } else {
                    queued[earlier] = ArenaChange::Paint(PaintChange::SupersededReplacedPaintFacts);
                }
            }
            positions.insert(key, queued.len());
        }
        queued.push(change);
    }

    /// Whether the writes queued may write the style record of the row `id`, which `rows`, published before them, has.
    fn may_write_style_of(
        &self,
        id: crate::layout::node_data::NodeSlotId,
        rows: &crate::layout::row_reads::RowSnapshot,
    ) -> bool {
        use crate::layout::node_data::NodeFlag;
        match self.moves.get().rows {
            RowWrite::None | RowWrite::Rows => false,
            RowWrite::NamedStyles => {
                let styled_rows = self.styled_rows.borrow();
                // A style write to the row bound to a node writes the other rows built for the node too.
                styled_rows.contains(&id)
                    || (rows.generated_for(id) == 0
                        && rows
                            .style_node(id)
                            .and_then(|node| rows.bound_row(node))
                            .is_some_and(|bound| styled_rows.contains(&bound)))
                    || (self.restyles_anonymous_rows.get() && rows.flags(id) & NodeFlag::Anonymous as u32 != 0)
            }
            RowWrite::Styles | RowWrite::Identities => true,
        }
    }

    /// Forgets what the writes queued may move, as they are applied.
    fn forget_moves(&self) {
        // Only a write of a style names a row.
        if self.moves.take().rows >= RowWrite::NamedStyles {
            self.styled_rows.borrow_mut().clear();
            self.restyles_anonymous_rows.set(false);
        }
        self.replaced_paint_facts_positions.borrow_mut().clear();
    }

    /// Lends the queued writes to `apply`, which applies them, and keeps their emptied buffer as the spare. A write the
    /// host queues meanwhile, as the writes are applied or the render side works, waits for the next application.
    fn drain<R>(&self, apply: impl FnOnce(std::vec::Drain<'_, ArenaChange>) -> R) -> R {
        let mut queued = self.queued.replace(self.spare.take());
        self.forget_moves();
        let answer = apply(queued.drain(..));
        self.spare.set(queued);
        answer
    }

    /// Takes the queued writes, for a frame that flies with them, and holds the style writes queued after, until
    /// stop_holding_style(), where the frame flies `with_style`. Their buffer comes back with give_back().
    fn take_for_flight(&self, with_style: bool) -> Vec<ArenaChange> {
        self.forget_moves();
        self.holds_style.set(with_style);
        self.queued.replace(self.spare.take())
    }

    /// Queues the style writes queued from here on, as the host begins to drain the reactions of the transaction that
    /// flew.
    fn stop_holding_style(&self) {
        self.holds_style.set(false);
    }

    /// Queues the style writes held beside the transaction that flew behind the writes queued meanwhile.
    fn queue_held_style(&self, mut follow: impl FnMut(QueuedStyleChange<'_>)) {
        self.holds_publications.set(false);
        let mut held = self.held_style.borrow_mut();
        held.iter().for_each(|change| self.enqueue(change, &mut follow));
        self.queued.borrow_mut().append(&mut held);
    }

    /// Takes the queued writes, for the host to stream them to the render state, leaving room for as many again. What
    /// they may move stays noted: the host learns what they moved only from its next job.
    fn take_for_stream(&self) -> Vec<ArenaChange> {
        self.replaced_paint_facts_positions.borrow_mut().clear();
        let capacity = self.len();
        self.queued.replace(Vec::with_capacity(capacity))
    }

    /// Puts `streamed`, writes taken for a stream the render state has not begun to apply, back in front of the writes
    /// queued since, in the order the host made them. What they may move is still noted.
    fn take_back_streamed(&self, mut streamed: Vec<ArenaChange>) {
        self.replaced_paint_facts_positions.borrow_mut().clear();
        let mut queued = self.queued.borrow_mut();
        streamed.append(&mut queued);
        *queued = streamed;
    }

    /// Sets the queued writes aside, until queue_set_aside(): the render state reads as it was before them meanwhile.
    fn set_aside(&self) {
        debug_assert!(
            self.set_aside.borrow().is_empty(),
            "one set of writes is set aside at a time"
        );
        self.forget_moves();
        self.sets_writes_aside.set(true);
        let mut set_aside = self.queued.take();
        // NB: A mint moves nothing the render state reads, and the writes about what it makes live may be queued ahead
        //     of those set aside, so it stays queued.
        let mints: Vec<ArenaChange> = set_aside.extract_if(.., |change| change.is_mint()).collect();
        mints.iter().for_each(|change| self.note(change));
        *self.queued.borrow_mut() = mints;
        *self.set_aside.borrow_mut() = set_aside;
    }

    /// Queues the style writes set aside where a publication is among them: the render state's layout goes on reading as
    /// it was before the writes that stay set aside.
    fn queue_style_set_aside_with_a_publication(&self) {
        let mut set_aside = self.set_aside.borrow_mut();
        if !set_aside.iter().any(ArenaChange::is_publication) {
            return;
        }
        let mut queued = self.queued.borrow_mut();
        let (style, others): (Vec<_>, Vec<_>) = std::mem::take(&mut *set_aside)
            .into_iter()
            .partition(ArenaChange::writes_style);
        style.iter().for_each(|change| self.note(change));
        queued.extend(style);
        *set_aside = others;
    }

    /// Queues the writes set aside behind the writes queued meanwhile, and answers whether any of them stales the paint
    /// and hit testing properties.
    fn queue_set_aside(&self) -> bool {
        self.sets_writes_aside.set(false);
        let mut set_aside = self.set_aside.take();
        set_aside.iter().for_each(|change| self.note(change));
        let stales_paint_preparation = set_aside.iter().any(ArenaChange::stales_paint_preparation);
        self.queued.borrow_mut().append(&mut set_aside);
        stales_paint_preparation
    }

    /// Keeps `buffer`, emptied by the render side, as the spare.
    fn give_back(&self, buffer: Vec<ArenaChange>) {
        debug_assert!(buffer.is_empty(), "the render side gives back an emptied buffer");
        self.spare.set(buffer);
    }
}

/// Runs `job` on the render owner and waits for it, so it may borrow from the calling frame. A job handed from the
/// owner itself, as a host callback's while the owner runs another job, runs right there, and a unit test's jobs run on
/// the test's own thread.
///
/// The calling thread becomes the owner for the job where it waits for nothing the Render thread runs: that thread
/// has run every job the calling thread made for it, so the job comes after them as it would there, and the calling
/// thread's stack has room for the job to recurse through a tree `tree_depth` levels deep. Otherwise the Render
/// thread runs it.
fn on_render_side<R: Send>(tree_depth: u32, job: impl FnOnce() -> R + Send) -> R {
    if cfg!(test) {
        return job();
    }
    let thread = crate::stage_thread::render_thread();
    if thread.is_current() || owner::is_held_here() {
        return job();
    }
    // OPTIMIZATION: A host waits for a job it hands the Render thread anyway, so running it right here saves both
    //               threads a hand-off, which costs more than a small job such as a forced layout read takes.
    // A job claimed by the Render thread holds the slot as it runs, so the slot orders this one after it.
    if (thread.ran_every_job_handed_from_here() || thread.only_claimed_jobs_unfinished_from_here())
        && stack_has_room_for_render_job(tree_depth)
    {
        return owner::hold(job);
    }
    thread.run(job)
}

/// Waits until the Render thread has run the jobs handed to it before. A thread that holds the render owner's slot
/// waits for nothing: no job on the render states runs elsewhere meanwhile, and one waiting for the slot waits for it.
fn wait_for_render_side() {
    if cfg!(test) || owner::is_held_here() {
        return;
    }
    crate::stage_thread::render_thread().run(|| ());
}

/// Whether the calling thread's stack has room for a job on a render state that recurses through a tree `tree_depth`
/// levels deep. Only the Render thread's stack is large enough for any tree.
#[cfg(not(test))]
pub(crate) fn stack_has_room_for_render_job(tree_depth: u32) -> bool {
    /// The stack a job on a render state takes at most per level of the tree it recurses through, as it builds and
    /// lays out boxes, with room to spare for the boxes a level adds: release builds took about 1.5 KiB per element,
    /// and debug builds about 2 KiB.
    const STACK_PER_TREE_LEVEL: usize = 16 * 1024;
    /// The stack a job on a render state takes beside its recursion through the tree, with room to spare.
    const STACK_BESIDE_RECURSION: usize = 1024 * 1024;
    // NB: Where the lowest address of the stack cannot be told, the job goes to the Render thread.
    let Some(base) = ak::stack::lowest_address_of_this_thread() else {
        return false;
    };
    let here = 0u8;
    let free = std::ptr::from_ref(&here).addr().saturating_sub(base);
    usize::try_from(tree_depth)
        .ok()
        .and_then(|depth| depth.checked_mul(STACK_PER_TREE_LEVEL))
        .and_then(|recursion| recursion.checked_add(STACK_BESIDE_RECURSION))
        .is_some_and(|needed| free > needed)
}

#[cfg(test)]
pub(crate) fn stack_has_room_for_render_job(_: u32) -> bool {
    false
}

/// Posts `job` to the render owner, which runs it after the jobs handed to it before, and goes on. A unit test's job
/// runs right here.
fn post_to_render_side(job: impl FnOnce() + Send + 'static) {
    if cfg!(test) {
        return job();
    }
    crate::stage_thread::render_thread().post(job);
}

/// What a frame flies with: a style update of the host's document, or the first layout round of a rendering update
/// whose style is up to date.
pub(crate) enum FrameJob {
    Style(crate::css::style::style_job::StyleJob),
    Round(crate::layout::SealedRound),
}

/// Submits `job` of `host`'s document to the render owner, with the writes the host queued, and goes on: the frame flies
/// beside the host until the host takes it in and drains the style update's reactions, or pays the round. Only a
/// frame that `_license` lets fly is submitted.
pub(crate) fn fly(host: &DocumentHost, job: FrameJob, _license: &crate::painting::recording_slot::FlightLicense) {
    let with_style = matches!(job, FrameJob::Style(_));
    let mut changes = host.take_queued_changes_for_flight(with_style);
    // The round writes the rows the host has, which it copies rather than writes in place while the host holds them.
    if !with_style {
        host.let_go_of_rows();
    }
    #[cfg(not(test))]
    let lays_out_alone = !with_style || crate::painting::recording_slot::take_style_flight_hold_for_testing();
    #[cfg(not(test))]
    let claim_held = !lays_out_alone && crate::painting::recording_slot::take_style_flight_claim_hold_for_testing();
    host.note_flight_tree_depth(host.tree_depth_bound(&changes));
    host.let_frame_fly(|document, seed, marks| {
        // A host that waits for the frame says the stop word, and the frame comes back without running its round.
        let run = move |stop: &crate::stage_thread::StopWord| {
            clock::note_host_write(document);
            owner::with_state(document, seed, |state| {
                let ((style, round), marks) = state.with_marks(marks, |state| {
                    state.apply(changes.drain(..));
                    match job {
                        FrameJob::Style(job) => (Some(job.run(state)), None),
                        FrameJob::Round(round) if !stop.is_said() => (None, state.run_round(round, stop)),
                        FrameJob::Round(_) => (None, None),
                    }
                });
                let owed = state.take_owed();
                Landing {
                    style,
                    round,
                    changes,
                    marks,
                    owed,
                }
            })
        };
        #[cfg(test)]
        return (
            crate::stage_thread::InFlight::landed(run(&crate::stage_thread::StopWord::default())),
            false,
        );
        // A test may hold a frame that lays out alone before it reads anything, as it holds a recording.
        #[cfg(not(test))]
        // NB: A host that comes to wait for a frame the Render thread has not begun takes it back and runs it
        //     itself, holding the owner's slot, as the thread would. A frame that lays out alone then only applies what
        //     it flies with, as the stop word the waiting host says has it do on the thread.
        if lays_out_alone {
            crate::painting::recording_slot::submit_layout(run, |job| owner::hold(job))
        } else if claim_held {
            let flight = crate::stage_thread::render_thread().submit_reclaimable(run, |job| {
                if crate::painting::recording_slot::wait_while_claim_is_held_for_testing() {
                    owner::hold(job);
                }
            });
            (flight, true)
        } else {
            let flight = crate::stage_thread::render_thread().submit_reclaimable(run, |job| owner::hold(job));
            (flight, false)
        }
    });
}

// A render state lives on the render owner, where nothing of the host may follow it: the callbacks into the host's
// DOM are main-thread objects because of what they do, and stay with the host. The state, what a
// frame brings back, and every write the host sends it may cross, which the compiler checks here.
const _: () = {
    const fn assert_send<T: Send + ?Sized>() {}
    assert_send::<RenderState>();
    assert_send::<Landing>();
    assert_send::<ArenaChange>();
};

// A shared borrow of the layout arena changes nothing in it: every field is plain, written only through `&mut`, and the
// style engine it links is reached through a shared borrow only as the engine's retained state. So the layout passes of a
// stage may share the arena across threads, which the compiler checks here.
const _: () = {
    const fn assert_sync<T: Sync + ?Sized>() {}
    assert_sync::<crate::layout::LayoutNodeArena>();
};

// Only a forced read waits for a frame in flight.
impl crate::stage_thread::Flown for Landing {
    type JoinRight = ForcedRead;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn a_render_state_is_made_by_the_first_job_of_its_host() {
        let host = DocumentHost::for_test();
        host.queue_change(ArenaChange::Layout(
            crate::layout::layout_changes::LayoutChange::RecordPartialRelayoutEscape,
        ));
        assert!(!host.has_made_state(), "a queued write waits for the host's first job");
        host.fresh_rows(ScriptForcedRead::for_test());
        assert!(host.has_made_state());
    }

    #[test]
    fn a_mint_stays_ahead_of_what_is_written_of_its_nodes_as_writes_are_set_aside() {
        use crate::css::style::engine_calls::EngineWrite;
        use crate::css::style::tree::StyleNodeID;
        let mint = || ArenaChange::Engine(EngineWrite::mint_element_for_test());
        let write = || {
            ArenaChange::Engine(EngineWrite::ElementUniqueNodeIds(Box::new([(
                StyleNodeID::element(1),
                42,
            )])))
        };
        let is_mint = |changes: Vec<ArenaChange>| changes.iter().map(ArenaChange::is_mint).collect::<Vec<_>>();
        let drained = |queue: &ChangeQueue| queue.drain(|changes| changes.collect::<Vec<_>>());

        // The write about the node leaves first where it is queued while the mint would be set aside.
        let queue = ChangeQueue::default();
        queue.push(mint(), |_| {});
        queue.set_aside();
        queue.push(write(), |_| {});
        assert_eq!(is_mint(drained(&queue)), [true, false]);
        assert!(!queue.queue_set_aside());
        assert!(queue.queued.borrow().is_empty());

        // Nor does the mint wait with the writes set aside, which a publication can take ahead of those that stay.
        let queue = ChangeQueue::default();
        queue.push(mint(), |_| {});
        queue.push(write(), |_| {});
        queue.set_aside();
        let aside: Vec<_> = queue.set_aside.borrow().iter().map(ArenaChange::is_mint).collect();
        assert_eq!(aside, [false]);
        assert_eq!(is_mint(drained(&queue)), [true]);
    }

    #[test]
    fn a_text_node_given_its_identity_and_retired_before_writes_are_set_aside_retires_in_that_order() {
        use crate::css::style::engine_calls::EngineWrite;
        use crate::css::style::tree::StyleNodeID;
        let test_host = TestHost::new();
        let host = test_host.host();
        let text = StyleNodeID::text(1);
        let publish = || {
            host.engine_memo().note_backing_element(StyleNodeID::element(1));
            host.publish_element_writes();
        };
        host.queue_change(ArenaChange::Engine(EngineWrite::text_arrival_for_test(text)));
        host.queue_change(ArenaChange::Engine(EngineWrite::RetireTexts(Box::new([text]))));
        publish();
        host.set_writes_aside();
        // NB: The next publication takes the style writes set aside ahead of it, for the render state to apply first.
        publish();
        host.ask(ScriptForcedRead::for_test(), |_| ());
        host.queue_writes_set_aside();
        host.ask(ScriptForcedRead::for_test(), |_| ());
    }

    #[test]
    fn applying_queued_changes_keeps_the_queues_buffers() {
        use crate::layout::layout_changes::LayoutChange;
        let queue = ChangeQueue::default();
        let write = || ArenaChange::Layout(LayoutChange::RecordPartialRelayoutEscape);
        let mut buffers = [std::ptr::null(); 4];
        for buffer in &mut buffers {
            for _ in 0..8 {
                queue.push(write(), |_| {});
            }
            *buffer = queue.queued.borrow().as_ptr();
            queue.drain(|changes| assert_eq!(changes.count(), 8));
        }
        assert_eq!(buffers[0], buffers[2]);
        assert_eq!(buffers[1], buffers[3]);
        queue.push(write(), |_| {});
        queue.drain(|changes| {
            assert_eq!(changes.count(), 1);
            queue.push(write(), |_| {});
        });
        assert_eq!(
            queue.queued.borrow().len(),
            1,
            "a write queued meanwhile waits for the next application"
        );
    }

    #[test]
    fn consecutive_text_edits_keep_one_layout_mark_and_the_last_text() {
        use crate::css::style::engine_calls::EngineWrite;
        use crate::css::style::tree::StyleNodeID;
        use crate::layout::layout_changes::LayoutChange;
        use crate::layout::tree_update_marks::{FfiBoxMarks, MarkedBox};

        let queue = ChangeQueue::default();
        let text = StyleNodeID::text(1);
        let mark = |node, repaint| {
            ArenaChange::Layout(LayoutChange::MarkBox {
                target: MarkedBox::Node(Some(node)),
                marks: FfiBoxMarks {
                    text_data_changed: true,
                    repaint,
                    ..Default::default()
                },
            })
        };
        let write = |node: StyleNodeID, data: &str| {
            ArenaChange::Engine(EngineWrite::TextData(
                node.raw(),
                ak::Utf16String::from_ascii(data.as_bytes()),
                false,
            ))
        };
        for data in ["first", "second", " "] {
            queue.push(mark(text, false), |_| {});
            queue.push(write(text, data), |_| {});
        }
        queue.push(mark(text, true), |_| {});
        queue.push(write(text, "third"), |_| {});
        let other = StyleNodeID::text(2);
        queue.push(write(other, "x"), |_| {});
        queue.push(mark(other, false), |_| {});
        let queued = queue.queued.borrow();
        assert_eq!(queued.len(), 4);
        assert!(
            matches!(&queued[0], ArenaChange::Layout(LayoutChange::MarkBox { marks, .. }) if marks.text_data_changed && marks.repaint)
        );
        assert!(matches!(&queued[1], ArenaChange::Engine(EngineWrite::TextData(_, data, _)) if *data == "third"));
        assert!(matches!(&queued[2], ArenaChange::Engine(EngineWrite::TextData(node, ..)) if *node == other.raw()));
        assert!(
            matches!(&queued[3], ArenaChange::Layout(LayoutChange::MarkBox { marks, .. }) if marks.text_data_changed)
        );
    }

    #[test]
    fn replaced_paint_facts_replace_the_facts_queued_for_their_box() {
        use crate::css::style::tree::StyleNodeID;
        use crate::layout::node_data::NodeSlotId;
        use crate::layout::tree_update_marks::MarkedBox;
        use crate::painting::host::FfiCanvasPaintFacts;
        use crate::painting::paint_changes::PaintChange;
        use crate::painting::replaced_paint_facts::ReplacedPaintFacts;
        let element = MarkedBox::Node(StyleNodeID::from_raw(1));
        let row = MarkedBox::Row(NodeSlotId::new(1, 1));
        let canvas = |canvas_id| {
            ReplacedPaintFacts::Canvas(FfiCanvasPaintFacts {
                canvas_id,
                ..Default::default()
            })
        };
        let form_control = || ReplacedPaintFacts::FormControl(Default::default());
        let queue = ChangeQueue::default();
        let push = |target, facts| {
            queue.push(
                ArenaChange::Paint(PaintChange::SetReplacedPaintFacts { target, facts }),
                |_| {},
            )
        };
        let queued_facts = || -> Vec<ReplacedPaintFacts> {
            queue
                .queued
                .borrow()
                .iter()
                .filter_map(|change| match change {
                    ArenaChange::Paint(PaintChange::SetReplacedPaintFacts { facts, .. }) => Some(facts.clone()),
                    _ => None,
                })
                .collect()
        };

        push(element, canvas(1));
        push(element, form_control());
        push(row, canvas(2));
        push(element, canvas(3));
        assert_eq!(
            queued_facts(),
            [form_control(), canvas(2), canvas(3)],
            "facts replace the earlier facts of their kind for their box"
        );
        queue.drain(|_| {});
        push(element, canvas(4));
        assert_eq!(queued_facts(), [canvas(4)], "facts applied before are not replaced");
        queue.push(ArenaChange::DetachForRemoval(Box::new([1])), |_| {});
        push(element, canvas(5));
        assert_eq!(
            queued_facts(),
            [canvas(4), canvas(5)],
            "a write that may rebind the box keeps the facts before it"
        );

        queue.drain(|_| {});
        queue.push(ArenaChange::DetachForRemoval(Box::new([1])), |_| {});
        queue.set_aside();
        push(element, canvas(6));
        queue.queue_set_aside();
        push(element, canvas(7));
        assert_eq!(
            queued_facts(),
            [canvas(6), canvas(7)],
            "a write put back after the first facts can also rebind the box"
        );
    }

    #[test]
    fn only_a_change_that_writes_the_rows_makes_the_host_read_them_again() {
        use crate::layout::layout_changes::LayoutChange;
        use crate::layout::node_data::{NodeFlag, NodeSlotId};
        let test_host = TestHost::new();
        let host = test_host.host();
        let row = host.with_arena_for_test(|arena| arena.allocate_for_test().slot);
        host.fresh_rows(ScriptForcedRead::for_test());
        host.queue_change(ArenaChange::Layout(LayoutChange::SetNeedsFullLayoutTreeUpdate));
        assert!(host.rows().is_some(), "a layout mark leaves the rows as they are");
        host.queue_change(ArenaChange::Layout(LayoutChange::MarkBox {
            target: crate::layout::tree_update_marks::MarkedBox::Row(NodeSlotId::INVALID),
            marks: crate::layout::tree_update_marks::FfiBoxMarks {
                repaint: true,
                ..Default::default()
            },
        }));
        assert!(host.rows().is_some(), "a change of a row that is gone writes nothing");
        host.queue_change(ArenaChange::Layout(LayoutChange::SetNodeFlag {
            node: row,
            flag: NodeFlag::IsEditingHost,
            value: true,
        }));
        assert!(host.rows().is_none());
        assert_ne!(
            host.fresh_rows(ScriptForcedRead::for_test()).flags(row) & NodeFlag::IsEditingHost as u32,
            0
        );
        host.with_arena_for_test(|arena| {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        });
    }

    #[test]
    fn a_host_that_lets_go_of_its_rows_reads_them_again() {
        let test_host = TestHost::new();
        let host = test_host.host();
        let rows = host.fresh_rows(ScriptForcedRead::for_test());
        host.let_go_of_rows();
        assert!(host.rows().is_none());
        assert!(!Rc::ptr_eq(&rows, &host.fresh_rows(ScriptForcedRead::for_test())));
    }

    #[test]
    fn a_write_through_the_arena_makes_the_host_read_the_rows_again() {
        let test_host = TestHost::new();
        let host = test_host.host();
        host.fresh_rows(ScriptForcedRead::for_test());
        assert!(host.rows().is_some());
        let row = host.with_arena_for_test(|arena| arena.allocate_for_test().slot);
        assert!(host.rows().is_none());
        assert!(host.fresh_rows(ScriptForcedRead::for_test()).node(row).is_some());
        host.with_arena_for_test(|arena| {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        });
        assert!(host.rows().is_none());
    }

    #[test]
    fn a_write_is_answered_with_what_it_owes_the_host() {
        use crate::layout::layout_changes::{LayoutWrite, write};
        let test_host = TestHost::new();
        let host = test_host.host();
        let parent = host.with_arena_for_test(|arena| {
            let parent = arena.allocate_for_test().slot;
            let child = arena.allocate_for_test().slot;
            arena.insert_child(parent, child, crate::layout::node_data::NodeSlotId::INVALID);
            parent
        });
        let written = write(
            ScriptForcedRead::for_test(),
            host,
            LayoutWrite::DropSubtree { root: parent },
        );
        assert!(!written.was_attached);
        written.host_work.pay(&mut crate::stage::MainThread::for_test());
        assert_eq!(host.with_arena_for_test(|arena| arena.live_slot_count()), 0);
    }

    #[test]
    fn a_read_that_first_settles_a_scrollability_flip_leaves_the_paint_preparation_stale() {
        use crate::layout::node_data::NodeKind;
        let test_host = TestHost::new();
        let host = test_host.host();
        let viewport = host.with_arena_for_test(|arena| {
            let viewport = arena.allocate_for_test().slot;
            arena.write_shape(viewport).set_kind(NodeKind::Viewport);
            arena.populate_paintable_row(viewport);
            // The viewport's fragment holds scrollable overflow it no longer has, and a read settles it first since.
            let mut link = crate::layout::fragment_tree::FragmentLink::for_test(viewport);
            let fragment = std::sync::Arc::get_mut(&mut link.fragment).unwrap();
            fragment.sides.content_size.width = crate::css::css_pixels::CssPixels::from_integer(100);
            fragment.sides.content_size.height = crate::css::css_pixels::CssPixels::from_integer(100);
            fragment.scrollable_overflow.has_scrollable_overflow = true;
            arena.set_committed_fragment_link(viewport, link, None);
            arena.request_fragment_overflow_recalculation(viewport);
            viewport
        });
        let measure = || {
            host.ask(ScriptForcedRead::for_test(), |state| {
                state.arena_mut().settle_scrollable_overflow();
            });
        };

        host.note_paint_preparation_is_current();
        measure();
        assert!(!host.paint_preparation_is_current());
        assert!(host.with_arena_for_test(|arena| arena.scrollable_overflow.needs_visual_context_update));

        // A read that settles nothing leaves the preparation as it is.
        host.note_paint_preparation_is_current();
        measure();
        assert!(host.paint_preparation_is_current());

        host.with_arena_for_test(|arena| {
            arena
                .free_subtree(viewport)
                .tell_host(&crate::stage::MainThread::for_test());
        });
    }

    #[test]
    fn a_mark_that_asks_nothing_of_the_box_leaves_the_paint_preparation_current() {
        use crate::layout::tree_update_marks::{FfiBoxMarks, render_state_mark_node_box};
        let test_host = TestHost::new();
        let host = test_host.host();
        host.note_paint_preparation_is_current();
        render_state_mark_node_box(host, 1, FfiBoxMarks::default());
        assert!(host.paint_preparation_is_current());
    }

    #[test]
    fn a_write_set_aside_leaves_the_paint_preparation_stale_once_queued_again() {
        let test_host = TestHost::new();
        let host = test_host.host();
        crate::painting::paint_changes::set_viewport_scroll_offset(
            host,
            crate::css::css_pixels::CssPixelPoint::new(
                crate::css::css_pixels::CssPixels::from_raw(0),
                crate::css::css_pixels::CssPixels::from_raw(640),
            ),
        );
        host.set_writes_aside();
        // The properties prepared meanwhile read the render state as it was before the write.
        host.note_paint_preparation_is_current();
        host.queue_writes_set_aside();
        assert!(!host.paint_preparation_is_current());
    }

    #[test]
    fn a_style_write_leaves_what_the_rows_are_to_read_from_the_rows_the_host_has() {
        use crate::layout::node_data::{LayoutStyleRef, NodeFlag, NodeKind};
        let defaults = crate::css::computed_values::DefaultGroups::default();
        let test_host = TestHost::new();
        let host = test_host.host();
        let row = host.with_arena_for_test(|arena| {
            let row = arena.allocate_for_test().slot;
            arena.write_shape(row).set_kind(NodeKind::BlockContainer);
            row
        });
        host.fresh_rows(ScriptForcedRead::for_test());

        host.with_arena_untold_for_test(|arena| {
            let mut shape = arena.write_shape(row);
            shape.set_style(Some(LayoutStyleRef::of_groups(defaults.groups())));
            shape.mark();
        });
        assert!(host.rows().is_none(), "a style write leaves the rows stale");
        let identities = host.row_identities(ScriptForcedRead::for_test());
        assert_eq!(identities.identity_flags(row), 0);
        assert!(host.rows().is_none(), "reading what the rows are publishes none again");

        // A test that writes the arena directly tells the host so by asking for it again.
        host.with_arena_for_test(|arena| arena.set_node_flag(row, NodeFlag::Anonymous, true));
        assert_eq!(
            host.row_identities(ScriptForcedRead::for_test()).identity_flags(row),
            NodeFlag::Anonymous as u32
        );
        assert!(
            host.rows().is_some(),
            "a write of what a row is publishes the rows again"
        );

        host.with_arena_for_test(|arena| {
            arena.free_subtree(row).tell_host(&crate::stage::MainThread::for_test());
        });
        assert!(
            host.row_identities(ScriptForcedRead::for_test())
                .row_facts(row)
                .is_none()
        );
    }
}

/// A fork of a document's render state. See [`RenderState::fork`]. Nothing the host holds names it, so it drops whatever
/// it holds.
pub(crate) struct RenderFork(std::mem::ManuallyDrop<RenderState>);

/// A fork that any one thread may use without holding the render owner's slot. See [`RenderState::detached_fork`].
pub(crate) struct DetachedFork(RenderFork);

impl std::ops::Deref for DetachedFork {
    type Target = RenderState;

    fn deref(&self) -> &RenderState {
        &self.0
    }
}

impl std::ops::DerefMut for DetachedFork {
    fn deref_mut(&mut self) -> &mut RenderState {
        &mut self.0
    }
}

impl std::ops::Deref for RenderFork {
    type Target = RenderState;

    fn deref(&self) -> &RenderState {
        &self.0
    }
}

impl std::ops::DerefMut for RenderFork {
    fn deref_mut(&mut self) -> &mut RenderState {
        &mut self.0
    }
}

impl Drop for RenderFork {
    fn drop(&mut self) {
        // SAFETY: The fork is not used again.
        let RenderState { arena, engine, .. } = unsafe { std::mem::ManuallyDrop::take(&mut self.0) };
        drop(arena);
        // SAFETY: The fork made the handle, and the arena that linked it is gone.
        drop(unsafe { engine.destroy() });
    }
}
