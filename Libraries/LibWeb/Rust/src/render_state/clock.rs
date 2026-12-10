/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The render clock's lanes of a document's presented frames.
//!
//! Each frame of a document the host presents has a lane, which the render clock's ticks follow on the Render
//! thread, as the render owner, from the frame on, until the lane of the host's next frame takes its place: a tick
//! hovers what is under the pointer, for real, as the host would as it handles the move (see [`hover`]), and samples
//! the running animations of the plan the frame's rendering update sealed at the tick's time beside a task, shows the
//! samples in their elements' boxes, lays out what they moved, and has the Paint thread record and present the frame.
//! A lane's ticks write a fork of the render state as the frame left it (see [`crate::fork`]), which the host's state
//! never sees, and record with a fork of the recorder state the frame recorded with: nothing on the host's thread
//! begins, waits for or ends a lane. What a tick presents starts from the lane's frame, and the presenter drops it once
//! the host presented a later frame.
//!
//! The lane's pieces come together on the render owner (see [`lane`]): the fork, before the host first writes the state
//! after the frame or at the first tick that needs it, the recorder state and the seal its frames are presented with,
//! from the Paint thread once it presented the frame, and the plan, from the end of the frame's rendering update.
//!
//! The types keep the rules: a lane ticks only with its fork in hand ([`Lane::tick_on_fork`]), and only the lane of the
//! frame sampled last forks, while the state still shows that frame ([`LaneState`]); a document has no lane, the lane
//! of the frame sampled last, or that lane's pieces as they come beside an earlier lane, never more; and what the
//! render clock and the host read of the lanes is one publication the owner writes after each job on them
//! ([`LanePublication`]).

use super::owner::DocumentId;
use super::{DocumentHost, RenderState};
use crate::animations::snapshot::ScrollProgress;
use crate::animations::timeline::ScrollTimelineSnapshot;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::css::ffi_support::OwnedArc;
use crate::css::style::animations::AnimationTimelineSamples;
use crate::css::style::engine_sample::{DependentRestyle, NeedsHost, TickShownRecords};
use crate::css::style::tree::StyleNodeID;
use crate::css::transition::HoverTransitions;
use crate::layout::node_data::{GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE, GENERATED_FOR_MARKER, NodeSlotId};
use crate::layout::tree_update_marks::{FfiLayoutTreeUpdateMark, layout_tree_update_reuse_reason};
use crate::layout::used_values::{FfiCssPixelPoint, FfiCssPixelRect};
use crate::layout::{ClockRound, ClockRoundDeclined, HostStyle, LayoutNodeArena};
use crate::paint_stage::Presenting;
use crate::painting::paint_passes::{ClockTickVisualContexts, VisualContextsNeedHost, prepare_for_clock_tick};
use crate::painting::paintable_geometry::absolute_border_box_rect;
use crate::painting::presentation::Presentation;
use crate::painting::published_frame::{HeldFrame, PublishedFrame};
use crate::painting::record::change_ticks::RowPaintChange;
use crate::painting::record::inputs::UnframedRecordingInputs;
use crate::painting::record::publish::{published_vector_image_records, renders_vector_images, take_in_recording};
use crate::painting::record::recorder_state::RecorderState;
use crate::painting::record::{RecordingInputs, RecordingOutput};
use crate::painting::recording_slot::{
    FrameInputs, FrozenFrame, RecordingAnswer, RecordingJob, freeze_recording_frame, present,
    present_with_vector_images, record_frame, wait_while_recording_is_held_for_testing,
};
use crate::painting::visual_context::VisualContextTree;
use crate::stage_thread::{Relay, Riding};
use smallvec::SmallVec;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

mod effects;
pub(crate) mod hover;
mod lane;
mod render_clock;
mod selection;
pub(crate) use hover::PendingPointer;
pub(crate) use lane::LaneDelivery;
pub(super) use lane::{LaneSlot, note_host_write, retire_slot, seal_plan, take_lane_report, take_lanes_in};

/// What the ticks of a lane sample, sealed at the end of the lane's frame's rendering update.
pub(crate) struct ClockPlan {
    /// The elements whose running animations a tick samples.
    elements: Vec<StyleNodeID>,
    /// The monotonic time, in milliseconds, at which the document's timestamps are zero.
    time_origin: f64,
    /// The timestamp at which the animations of the document timeline a tick samples have all ended: the tick at or
    /// past it shows their ends, and after it only a scroll moves anything.
    last_end: f64,
    /// The scroll timelines a tick samples where the compositor has scrolled their scrollers to.
    scroll_timelines: Vec<ScrollTimelineSnapshot>,
    round: ClockRound,
    /// What a tick hovers the element under the pointer with, where the lane follows the pointer.
    hover: Option<hover::HoverPlan>,
    /// How many times script had changed the document's animations as the host sealed the plan: once it changes them
    /// again, the plan's animations no longer stand.
    pub(super) animation_changes: u64,
}

/// Where `scroll_offsets` scrolled the scroller of `timeline` to, or where the host laid it out without one for it, up to
/// the end of the scroll range: a tick's layout may have shrunk it before the compositor hears of that.
/// NB: A scroller that overflows towards its start, as with `direction: rtl`, scrolls to negative offsets.
fn position_in(timeline: &ScrollTimelineSnapshot, scroll_offsets: &[FfiScrollOffset]) -> f64 {
    let scroller = &timeline.scroller;
    let position = scroll_offsets
        .iter()
        .find(|offset| offset.scroller == scroller.scroll_node.node_id)
        .map_or(scroller.scroll_offset, |offset| {
            // NB: Like the offset the host measured, a progress position is the distance from the scroll origin, which
            //     the compositor's offset is negative from along an axis that scrolls leftward or upward.
            (if scroller.vertical { offset.y } else { offset.x }).abs()
        });
    position.min(scroller.max_scroll_offset)
}

/// Where the compositor had scrolled the scroll node of an element, or of a document's viewport, by its unique node id,
/// to at a display tick, in CSS pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FfiScrollOffset {
    pub scroller: i64,
    pub x: f64,
    pub y: f64,
}

impl ClockPlan {
    pub(crate) fn new(
        elements: Vec<StyleNodeID>,
        time_origin: f64,
        last_end: f64,
        mut scroll_timelines: Vec<ScrollTimelineSnapshot>,
        round: ClockRound,
        hover: Option<hover::HoverPlan>,
    ) -> Self {
        scroll_timelines.sort_unstable_by_key(|timeline| timeline.timeline);
        Self {
            elements,
            time_origin,
            last_end,
            scroll_timelines,
            round,
            hover,
            animation_changes: 0,
        }
    }

    /// Where `scroll_offsets` scrolled the scrollers of the scroll timelines to, or where the host laid out those it
    /// has none for.
    fn scroll_positions(&self, scroll_offsets: &[FfiScrollOffset]) -> SmallVec<[f64; 2]> {
        self.scroll_timelines
            .iter()
            .map(|timeline| position_in(timeline, scroll_offsets))
            .collect()
    }

    /// The progress of the scroll timelines, sorted by timeline, with their scrollers at `positions`, as
    /// `scroll_positions` gives them.
    fn scroll_progress(&self, positions: &[f64]) -> SmallVec<[ScrollProgress; 2]> {
        self.scroll_timelines
            .iter()
            .zip(positions)
            .map(|(timeline, &position)| ScrollProgress {
                timeline: timeline.timeline,
                progress: timeline.progress_at(position),
            })
            .collect()
    }

    /// Whether a tick samples running animations.
    pub(crate) fn animates(&self) -> bool {
        !self.elements.is_empty()
    }

    /// Whether the plan samples animations or needs mutable state to hover.
    fn needs_render_state(&self) -> bool {
        self.animates() || self.hover.as_ref().is_none_or(hover::HoverPlan::needs_render_state)
    }

    /// Whether the plan follows the pointer.
    pub(crate) fn follows_pointer(&self) -> bool {
        self.hover.is_some()
    }
}

/// How many frames after a scroll a tick's layout decides the next tick's scroll timelines, as a host's layout decides
/// them in its next rendering update. Boxes an animation resizes may lay out so that no layout agrees with the progress
/// it decides, as where text wraps at a width the progress crosses, and a host goes back and forth between the two with
/// a rendering update's two rounds of layout showing only one of them. So the timelines stop following once the scroll
/// stops, and hold still until the next scroll or the host's next plan, which is as far as the ticks settle them.
const SETTLING_FRAMES_AFTER_A_SCROLL: u8 = 3;

/// How far a scroller moves, in CSS pixels, before it counts as scrolled, past the difference between the fixed point
/// offsets the host lays out and those the compositor holds.
const SCROLL_POSITION_TOLERANCE: f64 = 0.05;

/// The lane of a frame of a document the host presented, on the render owner: the fork of the render state its ticks
/// write, the recording of the frame its last tick presented, which brings back the recorder state and presentation it
/// records and presents with, and what its ticks showed.
pub(crate) struct Lane {
    recording: TickRecording,
    plan: ClockPlan,
    /// What the ticks write.
    state: LaneState,
    /// What the ticks sample of each element: the animations the plan names, and the transitions the hover started.
    effects: Vec<effects::ElementEffects>,
    /// The elements of the plan whose animations a tick found it cannot show samples of, which the ticks sample no more,
    /// and whose boxes hold what they showed last while the others go on.
    held_elements: SmallVec<[StyleNodeID; 4]>,
    /// The boxes the ticks showed samples in, with the styles the frame showed in them.
    ticked: Vec<(NodeSlotId, HostStyle)>,
    /// The elements whose boxes the next build makes again, which showed the records a size query decided for them,
    /// each with that record, which the boxes it makes show in turn (see [`restore_samples_for_build`]).
    restyles_built_again: Vec<(StyleNodeID, u64)>,
    /// The records the boxes the ticks built again show, which the engine keeps for them.
    shown: TickShownRecords,
    /// The border boxes of the plan's elements, and of those the hover restyled, in the last frame a tick presented.
    presented_border_boxes: Vec<(StyleNodeID, CssPixelRect)>,
    /// The scroll positions in CSS pixels the last frame a tick presented was recorded with. For a test.
    presented_scroll_offsets: Vec<(StyleNodeID, CssPixelPoint)>,
    /// The color each box the ticks showed samples in showed in that frame, as `0xAARRGGBB`. For a test.
    presented_colors: Vec<(StyleNodeID, u8, u32)>,
    /// How many compositor animations of the frame drive each box of `presented_border_boxes`, and the opacity its
    /// effect nodes give it. For a test.
    presented_compositor_animations: Vec<(StyleNodeID, u32, f32)>,
    /// Where the compositor had scrolled to at the latest tick that said so, which the plan's scroll timelines follow,
    /// and the hit tests of its hover.
    scroll_offsets: Vec<FfiScrollOffset>,
    /// The timestamp at which the last frame presented shows the animations of the document timeline, or negative
    /// infinity for the lane's frame, and the progress at which it shows the plan's scroll timelines.
    shown_at: f64,
    shown_scroll_progress: SmallVec<[ScrollProgress; 2]>,
    /// Where the scrollers of the plan's scroll timelines were at the latest tick.
    scroll_positions: SmallVec<[f64; 2]>,
    /// How many more frames the plan's scroll timelines follow the layout of, since a scroll moved them.
    settling_frames: u8,
    /// Whether a tick found the lane could sample no more: past the animations' ends, or something only the host
    /// computes.
    parked: bool,
    /// Whether a tick left its frame to the host, after which the fork may hold what no frame the lane presented shows,
    /// such as visual contexts of another structure than the compositor has: the lane presents no other frame.
    frame_left_to_host: bool,
    /// Whether a tick had a frame presented.
    presented_a_tick: bool,
    /// Where the compositor scrolled to past what the display list it showed held, as it said last, by the identity of
    /// each scroll container's node. Every later frame of the lane is recorded there, as the state the lane ticks on
    /// has the scroll containers where the host left them.
    scrolled_past_display_list: Vec<(i64, CssPixelPoint)>,
    /// What the lane's hover moved.
    hovered: hover::LaneHover,
    /// What the move a tick's hover made started, with the time it made it at, until the tick presents the frame that
    /// shows it: a frame left to the host shows nothing of it.
    unshown_move: Option<(hover::MoveMade, f64)>,
    /// Whether a move of the hover had boxes show the styles the host installed in them again in place of samples, which
    /// the tick shows again.
    samples_restored: bool,
    /// What a drag selection owes the rows of the fork of `::selection` styles, once a tick asked.
    selection_styles: Option<crate::css::style::drag_selection::SelectionStyles>,
    /// Where the highlight the fork holds ends, if a tick moved it.
    selection_focus_shown: Option<selection::Boundary>,
}

/// What the ticks of a lane write: the render state of the render owner while it still shows the lane's frame, which
/// the lane forks, the lane's fork of it, or nothing, where the state moved on before the lane forked it. Only a lane
/// with a fork ticks (see [`Lane::tick_on_fork`]).
#[derive(Default)]
pub(crate) enum LaneState {
    #[default]
    Shown,
    Forked {
        fork: super::RenderFork,
        /// Whether the host wrote the state since the lane forked it.
        state_moved_on: bool,
    },
    MovedOn,
}

impl LaneState {
    /// Forks the render state of `document`, where it still shows the lane's frame.
    pub(super) fn fork(&mut self, document: DocumentId) {
        if matches!(self, Self::Shown) {
            *self = Self::Forked {
                fork: super::owner::with_state(document, None, |state| state.fork()),
                state_moved_on: false,
            };
        }
    }

    /// Notes that the render state no longer shows the lane's frame.
    pub(super) fn move_on(&mut self) {
        match self {
            Self::Shown => *self = Self::MovedOn,
            Self::Forked { state_moved_on, .. } => *state_moved_on = true,
            Self::MovedOn => {}
        }
    }

    /// Notes that a rendering update ended that presents no frame of its own, which leaves the render state showing the
    /// lane's frame, with all the host wrote: the screen and the document have no other state than that. A fork from
    /// before those writes shows what the document no longer is, and goes, for the next tick or the next task's first
    /// write to fork the state again. Answers whether a fork went.
    pub(super) fn rejoin_the_state(&mut self) -> bool {
        match std::mem::take(self) {
            Self::Forked {
                fork,
                state_moved_on: true,
            } => {
                super::owner::drop_after_hold(fork);
                true
            }
            forked @ Self::Forked { .. } => {
                *self = forked;
                false
            }
            Self::Shown | Self::MovedOn => false,
        }
    }
}

/// What a tick of a lane did: the pointer move its hover took, if it took one, whether it presented a frame, and
/// whether the samples of animations or transitions it showed in that frame moved boxes.
struct Ticked {
    hover_move: Option<LaneMove>,
    presented: bool,
    sampled: bool,
}

/// A pointer move a tick of a lane took, which the host takes in.
#[derive(Clone, Copy)]
pub(crate) struct LaneMove {
    pub(crate) input_event_id: u64,
    /// The element the hover is on after the move, or nothing; none where the lane left the move to the host, which
    /// hovers what is under the pointer itself. For a move `handed` to a same-process iframe, the iframe's element.
    pub(crate) target: Option<Option<StyleNodeID>>,
    /// Whether the lane handed the move to the lane of a same-process iframe, which hovers it.
    pub(crate) handed: bool,
}

// A lane is assembled from pieces made on the Paint thread and the host's.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<ClockRecorder>();
    assert_send::<ClockPlan>();
};

/// The recorder state and presentation of a lane, as the recording of a tick's frame gives them back, with what it
/// presented.
pub(crate) struct ClockRecorder {
    pub(super) recorder: RecorderState,
    pub(super) presentation: Presentation,
    pub(super) presented: TickPresented,
    /// The structural epoch of the visual context tree of the frame on screen: the frame a tick presented last, or else
    /// the lane's own. None once the lane left a frame to the host.
    pub(super) structural_epoch_on_screen: Option<u64>,
    /// The lane's frame, which it records again where the compositor scrolled to, until a tick presents another.
    pub(super) held_frame: Option<HeldFrame>,
}

/// What the recording of a tick's frame presented.
pub(crate) enum TickPresented {
    /// No tick recorded a frame since the recorder state came back.
    Nothing,
    /// The frame, which the fork takes in as its last recording.
    Frame {
        output: Arc<RecordingOutput>,
        publishes: bool,
    },
    /// Nothing: the frame renders an SVG image the recording published last did not draw, which only the host renders,
    /// or a recording of the host rewrote the paint-order tree the lane reads, and the lane samples no more.
    LeftToHost,
}

/// The recording of the frame the last tick of a lane presented, which may still run on the Paint thread, and which
/// brings back the recorder state and presentation the lane records and presents with. A tick waits for it once it
/// has laid out the next frame.
pub(crate) struct TickRecording(Riding<ClockRecorder>);

/// The right to wait for the recording of a tick's frame, which only a tick that records the next frame mints, and a
/// lane as it goes.
pub(crate) struct WaitsForTickRecording(());

impl crate::stage_thread::Flown for ClockRecorder {
    type JoinRight = WaitsForTickRecording;
}

/// The right to sample a frame of a document for the Paint thread to present. Only a tick of the render clock and the
/// commit of a rendering update mint one, in the job the Render thread runs them in, so a job the host hands the
/// render owner to ask or write its render state cannot sample a frame.
pub(crate) struct SamplingTurn(());

/// The timestamp a frame shows a document's animations at, which is never earlier than that of a frame sampled before
/// it: only [`SampleClock::next`] mints one.
#[derive(Clone, Copy)]
pub(crate) struct SampleTime(f64);

/// What hands out the times a document's frames are sampled at, on the render owner, across clock lanes.
#[derive(Clone)]
pub(crate) struct SampleClock {
    last: f64,
}

impl Default for SampleClock {
    fn default() -> Self {
        Self {
            last: f64::NEG_INFINITY,
        }
    }
}

impl SampleClock {
    /// The time to sample a frame asked for at `timestamp`: that, or the time of the frame sampled last, if later.
    pub(crate) fn next(&mut self, timestamp: f64) -> SampleTime {
        self.last = self.last.max(timestamp);
        SampleTime(self.last)
    }
}

/// A frame of a document the render owner sampled, for the Paint thread to present. Only a [`SamplingTurn`] makes one,
/// and the Paint thread presents nothing else (see [`crate::paint_stage`]).
pub(crate) struct SampledFrame<T>(T);

impl<T> SampledFrame<T> {
    fn new(_: &SamplingTurn, frame: T) -> Self {
        Self(frame)
    }

    pub(crate) fn get(&self) -> &T {
        &self.0
    }

    pub(crate) fn get_mut(&mut self) -> &mut T {
        &mut self.0
    }

    pub(crate) fn into_inner(self) -> T {
        self.0
    }
}

/// A frame frozen for a recording, with what it is recorded with, and the visual contexts a tick prepared for it.
pub(crate) struct RecordedFrame {
    frozen: FrozenFrame,
    viewport: NodeSlotId,
    inputs: RecordingInputs,
    visual_contexts: Option<ClockTickVisualContexts>,
}

/// What a rendering update's frame presents: a recording, or the display list the compositor has, with the visual
/// context tree of the render state where the host says it changed.
#[expect(
    clippy::large_enum_variant,
    reason = "a document commits one frame at a time, which moves to the Paint thread without an allocation"
)]
pub(crate) enum CommittedSample {
    Recorded(RecordedFrame),
    Unrecorded {
        visual_context_tree: Option<Arc<VisualContextTree>>,
    },
}

impl SampledFrame<CommittedSample> {
    /// Records the frame, which a rendering update committed, with `recorder`, where it records, and presents it with
    /// `presentation`.
    fn present_committed(
        self,
        recorder: RecorderState,
        mut presentation: Presentation,
        presenting: &mut Presenting,
    ) -> RecordingAnswer {
        match self.0 {
            CommittedSample::Recorded(RecordedFrame {
                frozen,
                viewport,
                inputs,
                visual_contexts: _,
            }) => RecordingJob::new(frozen, recorder, viewport, Some(presentation))
                .run_beside_host(inputs, presenting)
                .hold_vector_images(SampledFrame),
            CommittedSample::Unrecorded { visual_context_tree } => {
                presentation.present_unrecorded(visual_context_tree, presenting);
                RecordingAnswer::presented_unrecorded(recorder, presentation)
            }
        }
    }
}

/// What a rendering update's frame shows: a new recording of the document, with what freezing it reads and the inputs
/// it is recorded with but for what the frame decides, or the display list the compositor has, with the render state's
/// visual context tree where the host says the tree changed.
#[expect(
    clippy::large_enum_variant,
    reason = "a document commits one frame at a time, which moves to the render owner without an allocation"
)]
pub(crate) enum CommittedContent {
    Recording {
        frame_inputs: FrameInputs,
        inputs: UnframedRecordingInputs,
    },
    Unrecorded {
        sends_visual_context_tree: bool,
    },
}

/// A rendering update's frame, which the host commits to the render owner: what it shows, the recorder state it is
/// recorded with, the presentation that presents it, the time the update sampled the document's animations at, and
/// whether a test holds its recording.
pub(crate) struct CommittedFrame {
    pub(crate) content: CommittedContent,
    pub(crate) recorder: RecorderState,
    pub(crate) presentation: Presentation,
    pub(crate) timestamp: f64,
    pub(crate) held_for_testing: bool,
}

impl CommittedFrame {
    /// Samples the frame from `state`, as the render owner, and hands it on with `relay` to the Paint thread, which
    /// records and presents it beside the host, and starts its lane, whose ticks `ticks` hands it, once it presented
    /// it. The frames the render clock samples after it sample no earlier.
    pub(super) fn sample(self, state: &mut RenderState, relay: Relay<RecordingAnswer>, ticks: &Arc<ClockTicks>) {
        let turn = SamplingTurn(());
        let Self {
            content,
            recorder,
            presentation,
            timestamp,
            held_for_testing,
        } = self;
        let frame = match content {
            CommittedContent::Recording { frame_inputs, inputs } => {
                let viewport = frame_inputs.viewport;
                let Some(mut frozen) = freeze_recording_frame(state.arena_mut(), frame_inputs) else {
                    relay.land(RecordingAnswer::nothing_recorded(recorder, Some(presentation)));
                    return;
                };
                let inputs = inputs.for_frame(frozen.tree_inputs, frozen.root_background_source);
                if !inputs.records_whole_document && !inputs.records_without_visual_contexts {
                    frozen.held = held_for_lane(state, &frozen.frame, viewport);
                }
                SampledFrame::new(
                    &turn,
                    CommittedSample::Recorded(RecordedFrame {
                        frozen,
                        viewport,
                        inputs,
                        visual_contexts: None,
                    }),
                )
            }
            CommittedContent::Unrecorded {
                sends_visual_context_tree,
            } => SampledFrame::new(
                &turn,
                CommittedSample::Unrecorded {
                    visual_context_tree: sends_visual_context_tree
                        .then(|| state.arena_mut().paint_state().visual_context.tree.clone())
                        .flatten(),
                },
            ),
        };
        state.sample_clock.next(timestamp);
        let lane = lane::note_sampled(ticks);
        crate::paint_stage::relay_presenting(relay, frame, move |frame, presenting| {
            if held_for_testing {
                wait_while_recording_is_held_for_testing();
            }
            let mut answer = frame.present_committed(recorder, presentation, presenting);
            answer.start_clock_lane(lane);
            answer
        });
    }
}

/// The frame the lane of a committed frame keeps, to record it again where the compositor scrolled to while the host is
/// busy, or none where a lease on the style records its rows name would not keep all it reads.
fn held_for_lane(state: &mut RenderState, frame: &PublishedFrame, viewport: NodeSlotId) -> Option<HeldFrame> {
    // NB: The lease keeps the installed records the rows name, and every record holds a counted reference to each of its
    //     groups. So only a row that names an animation overlay record reads what the lease does not keep, and the
    //     overlay records of elements whose rows name none, such as those with no box, do not stand in the way.
    if frame.paint_state().visual_context_tree.is_none() || state.arena_mut().names_uninstalled_style_records() {
        return None;
    }
    let style_records = state
        .engine_mut()
        .lease_hover_frame_style_records(frame.paint_nodes().clone());
    Some(frame.held(viewport, style_records))
}

/// What the lane of a document's presented frame does, as the host reads it.
#[repr(u8)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum FfiClockLaneState {
    /// No lane follows the presented frame.
    #[default]
    None,
    Ticking,
    /// A tick parked the lane, which samples nothing more.
    Parked,
    /// The lane samples no animation, and only follows the pointer.
    Hovering,
}

/// The display ticks and pointer moves the render clock hands a document's lanes, from the document's first frame on:
/// a tick of the lane that follows the presented frame takes them on the render owner, folded into one queued tick,
/// which runs at the latest of their times. The document's host makes them, and the render clock holds them as long as
/// it hands them ticks.
pub struct ClockTicks {
    document: DocumentId,
    /// The latest frame time of the ticks handed, in nanoseconds of the monotonic clock. It only grows, so a tick handed
    /// an earlier time than one before it, as a display tick behind the immediate first one is, never samples the
    /// animations back in time.
    latest: AtomicI64,
    /// Where the compositor had scrolled to at the latest tick handed, until the tick that runs next takes it.
    scroll_offsets: Mutex<Option<Vec<FfiScrollOffset>>>,
    /// Where the compositor scrolled to past what the display list it shows holds, until the lane records its frame
    /// there.
    scrolled_past_display_list: Mutex<Option<Vec<FfiScrollOffset>>>,
    /// Whether a tick is queued.
    queued: AtomicBool,
    /// What the lanes do, as the render owner published it last.
    published: Mutex<LanePublication>,
    /// Whether the lanes sample no animations until a task begins: an idle event loop's rendering updates run them.
    animations_held: AtomicBool,
    /// Whether the plan the host sealed last samples running animations.
    plan_animates: AtomicBool,
    /// How many times script changed the document's animations, after which the animations a plan sealed before no
    /// longer stand.
    animation_changes: AtomicU64,
    /// Where the render clock heard the pointer went, until a tick hovers what is there.
    pointer: Mutex<hover::PointerState>,
    /// The border boxes of the elements the lane sampled or its hover restyled in the last frame a tick presented, and
    /// the colors the boxes its hover's transitions restyled showed. For a test.
    presented_boxes: Mutex<PresentedBoxes>,
}

/// The border boxes and colors of the last frame a tick of a lane presented, and how many compositor animations drive
/// each box. See [`ClockTicks::presented_boxes`].
#[derive(Default)]
struct PresentedBoxes {
    border_boxes: Vec<(StyleNodeID, CssPixelRect)>,
    scroll_offsets: Vec<(StyleNodeID, CssPixelPoint)>,
    colors: Vec<(StyleNodeID, u8, u32)>,
    compositor_animations: Vec<(StyleNodeID, u32, f32)>,
}

/// What the lanes of a document do, as the render owner publishes it after every job on them: the render clock reads it
/// to decide whether to tick, and the host as a rendering update begins. Only the owner's lane slot writes it.
#[derive(Default)]
pub(crate) struct LanePublication {
    /// What the lane that follows the presented frame does.
    pub(super) state: FfiClockLaneState,
    /// How many times script had changed the document's animations as the host sealed that lane's plan.
    pub(super) planned_animation_changes: u64,
    /// Whether a transition the lane's hover started has yet to end, which the ticks sample until it does.
    pub(super) transitions_run: bool,
    /// Whether the lane's hover follows the pointer: it has a plan that does, and left no move to the host.
    pub(super) follows_pointer: bool,
    /// Whether the owner sampled a frame whose lane has yet to come together.
    pub(super) awaits_lane: bool,
}

/// What the lanes did since a rendering update last took them in, as the next one takes them in.
#[derive(Clone, Default)]
pub(crate) struct LaneReport {
    /// The last pointer move a tick took.
    pub(crate) last_move: Option<LaneMove>,
    /// The steps the hover of the lane that follows the presented frame decided, with the transitions each leaves its
    /// element running.
    pub(crate) transitions: Vec<Arc<HoverTransitions>>,
    /// Whether a tick presented a frame, which the screen shows in place of the host's.
    pub(crate) presented: bool,
}

impl ClockTicks {
    pub(super) fn new(document: DocumentId) -> Arc<Self> {
        Arc::new(Self {
            document,
            latest: AtomicI64::new(i64::MIN),
            scroll_offsets: Mutex::default(),
            scrolled_past_display_list: Mutex::default(),
            queued: AtomicBool::new(false),
            published: Mutex::default(),
            animations_held: AtomicBool::new(true),
            plan_animates: AtomicBool::new(false),
            animation_changes: AtomicU64::new(0),
            pointer: Mutex::new(hover::PointerState::default()),
            presented_boxes: Mutex::default(),
        })
    }

    /// Hands the lane a tick at `frame_time_nanoseconds`, at which the compositor had scrolled to `scroll_offsets`: the
    /// tick already queued runs at the latest time and offsets, or a tick is queued. Answers whether the lane wants the
    /// next tick, which it does while it samples animations or transitions, or while a pointer move waits for a tick to
    /// hover it.
    pub(super) fn tick(self: &Arc<Self>, frame_time_nanoseconds: i64, scroll_offsets: &[FfiScrollOffset]) -> bool {
        let (state, transitions_run, awaits_lane) = {
            let published = self.published();
            (
                self.lane_state_in(&published),
                published.transitions_run,
                published.awaits_lane,
            )
        };
        // The lane of a frame whose plan samples animations may still come together, and ticks them then.
        let animations_run = !self.animations_held.load(Ordering::Relaxed);
        let awaits_animating_lane = awaits_lane && self.plan_animates();
        if state == FfiClockLaneState::None && !(animations_run && awaits_animating_lane) {
            return false;
        }
        // A tick that runs nothing still says where the compositor scrolled to, which a pointer move it hovers later
        // is hit tested at.
        if !scroll_offsets.is_empty() {
            *self.scroll_offsets.lock().expect("clock tick scroll offsets") = Some(scroll_offsets.to_vec());
        }
        let animates = animations_run && (state == FfiClockLaneState::Ticking || awaits_animating_lane);
        if !animates && !transitions_run && !self.pointer_waits() {
            return false;
        }
        self.latest.fetch_max(frame_time_nanoseconds, Ordering::AcqRel);
        if self.queued.swap(true, Ordering::AcqRel) {
            return true;
        }
        let ticks = Arc::clone(self);
        super::post_to_render_side(move || lane::tick(&ticks));
        true
    }

    /// Hands the lane where the compositor scrolled to past what the display list it shows holds, for the lane to record
    /// its frame there beside a task. Beside an idle event loop the host's rendering update records it.
    pub(super) fn display_list_coverage_runs_out(self: &Arc<Self>, scroll_offsets: Vec<FfiScrollOffset>) {
        if self.animations_held.load(Ordering::Relaxed) {
            return;
        }
        let already_asked = self
            .scrolled_past_display_list
            .lock()
            .expect("scrolled past display list")
            .replace(scroll_offsets)
            .is_some();
        if already_asked {
            return;
        }
        let ticks = Arc::clone(self);
        super::post_to_render_side(move || lane::record_where_scrolled(&ticks));
    }

    /// Where the compositor scrolled to past what the display list it shows holds, by the identity of each scroll
    /// container's node, if it said so since this was asked last.
    pub(super) fn take_scrolled_past_display_list(&self) -> Option<Vec<(i64, CssPixelPoint)>> {
        let scroll_offsets = self
            .scrolled_past_display_list
            .lock()
            .expect("scrolled past display list")
            .take()?;
        Some(
            scroll_offsets
                .iter()
                .map(|offset| {
                    (
                        offset.scroller,
                        CssPixelPoint::new(
                            CssPixels::nearest_value_for(offset.x),
                            CssPixels::nearest_value_for(offset.y),
                        ),
                    )
                })
                .collect(),
        )
    }

    /// Hands the lane where the pointer went, which the next tick hovers, and answers what the lane wants next.
    pub(super) fn pointer_moved(&self, pointer: PendingPointer) -> hover::PointerAnswer {
        let follows = self.published().follows_pointer;
        self.pointer_state().moved(pointer, follows)
    }

    /// Hands the lane that the pointer rests where an animation moves what is under it, which the next tick hovers
    /// again, and answers what the lane wants next.
    pub(super) fn pointer_rests_on_moving_content(&self) -> hover::PointerAnswer {
        let follows = self.published().follows_pointer;
        self.pointer_state().rests_on_moving_content(follows)
    }

    /// Where the compositor said the pointer went last, beside the mouse event the host takes, if it said so.
    pub(super) fn newest_pointer(&self) -> Option<PendingPointer> {
        self.pointer_state().last()
    }

    /// Forgets where the compositor said the pointer went, where its last move is older than the move with the input
    /// event id `input_event_id`: no tick hovers it, and no lane that comes together. Answers whether it did.
    pub(super) fn forget_pointer_older_than(&self, input_event_id: u64) -> bool {
        let mut pointer = self.pointer_state();
        let older = pointer.last().is_some_and(|last| last.input_event_id < input_event_id);
        if older {
            pointer.forget();
        }
        older
    }

    /// Whether a pointer move waits for a tick to hover it.
    pub(super) fn pointer_waits(&self) -> bool {
        self.pointer_state().waits()
    }

    /// Where the compositor said the pointer went last, and whether that move waits for a tick to hover it, as one.
    pub(super) fn newest_pointer_and_waits(&self) -> (Option<PendingPointer>, bool) {
        let pointer = self.pointer_state();
        (pointer.last(), pointer.waits())
    }

    /// Notes that the host handled the mouse event with the input event id `input_event_id`: no tick hovers an older
    /// move.
    pub(super) fn note_input_handled(&self, input_event_id: u64) {
        self.pointer_state().note_handled(input_event_id);
    }

    /// Hands the lane a pointer move, and ticks it at `frame_time_nanoseconds`. For a test.
    pub(super) fn inject_pointer(self: &Arc<Self>, pointer: PendingPointer, frame_time_nanoseconds: i64) {
        let _ = self.pointer_moved(pointer);
        self.tick(frame_time_nanoseconds, &[]);
    }

    pub(super) fn inject_pointer_rest(self: &Arc<Self>, frame_time_nanoseconds: i64) {
        let _ = self.pointer_rests_on_moving_content();
        self.tick(frame_time_nanoseconds, &[]);
    }

    fn pointer_state(&self) -> std::sync::MutexGuard<'_, hover::PointerState> {
        self.pointer.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What the lanes do, as the render owner published it last.
    pub(super) fn published(&self) -> std::sync::MutexGuard<'_, LanePublication> {
        self.published.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What the lane that follows the presented frame does.
    pub(super) fn lane_state(&self) -> FfiClockLaneState {
        self.lane_state_in(&self.published())
    }

    fn lane_state_in(&self, published: &LanePublication) -> FfiClockLaneState {
        match published.state {
            // Script changed the animations the lane samples since, which no longer stand.
            FfiClockLaneState::Ticking if published.planned_animation_changes != self.animation_changes() => {
                FfiClockLaneState::Parked
            }
            state => state,
        }
    }

    /// Has the lanes sample no animations until a task begins, or lets them, as the event loop goes idle or begins one.
    pub(super) fn hold_animations(&self, held: bool) {
        self.animations_held.store(held, Ordering::Relaxed);
    }

    /// Notes whether the plan the host sealed last samples running animations.
    pub(super) fn note_plan_animates(&self, animates: bool) {
        self.plan_animates.store(animates, Ordering::Relaxed);
    }

    pub(super) fn plan_animates(&self) -> bool {
        self.plan_animates.load(Ordering::Relaxed)
    }

    /// Whether a lane wants a fork of the render state as the frame sampled last left it, before the host writes it in a
    /// task: one hovers and samples the plan's animations beside the task. Beside an idle event loop, the host renders
    /// both itself.
    fn wants_fork(&self) -> bool {
        !self.animations_held.load(Ordering::Relaxed)
    }

    /// Notes that script changed the document's animations: those the lanes sample no longer stand.
    pub(super) fn note_animation_change(&self) {
        self.animation_changes.fetch_add(1, Ordering::Relaxed);
    }

    /// How many times script changed the document's animations so far.
    pub(super) fn animation_changes(&self) -> u64 {
        self.animation_changes.load(Ordering::Relaxed)
    }

    /// The border box of `element` in the last frame a tick presented, if it presented one.
    pub(super) fn presented_border_box(&self, element: StyleNodeID) -> Option<CssPixelRect> {
        let presented = self.presented_boxes.lock().expect("presented boxes");
        presented
            .border_boxes
            .iter()
            .find_map(|&(presented, rect)| (presented == element).then_some(rect))
    }

    /// The scroll position of `element` the last frame a tick presented was recorded with, in CSS pixels.
    pub(super) fn presented_scroll_offset(&self, element: StyleNodeID) -> Option<CssPixelPoint> {
        let presented = self.presented_boxes.lock().expect("presented boxes");
        presented
            .scroll_offsets
            .iter()
            .find_map(|&(presented, offset)| (presented == element).then_some(offset))
    }

    /// The properties compositor animations drove on the box of `element` in the last frame a tick presented, one bit
    /// each in the order of `FfiVisualAnimationTargetKind`, where the frame showed its border box.
    pub(super) fn presented_compositor_animation_properties(&self, element: StyleNodeID) -> Option<u32> {
        let presented = self.presented_boxes.lock().expect("presented boxes");
        presented
            .compositor_animations
            .iter()
            .find_map(|&(presented, properties, _)| (presented == element).then_some(properties))
    }

    /// The opacity the effect nodes of the box of `element` gave it in the last frame a tick presented, where the frame
    /// showed its border box.
    pub(super) fn presented_opacity(&self, element: StyleNodeID) -> Option<f32> {
        let presented = self.presented_boxes.lock().expect("presented boxes");
        presented
            .compositor_animations
            .iter()
            .find_map(|&(presented, _, opacity)| (presented == element).then_some(opacity))
    }

    /// The color the box of `element` showed in the last frame a tick presented, where a tick showed a sample in it.
    pub(super) fn presented_color(&self, element: StyleNodeID, generated_for: u8) -> Option<u32> {
        let presented = self.presented_boxes.lock().expect("presented boxes");
        presented
            .colors
            .iter()
            .find_map(|&(presented, presented_generated_for, color)| {
                (presented == element && presented_generated_for == generated_for).then_some(color)
            })
    }
}

/// What parks a lane: something of a tick only the host computes, and what, for a developer.
struct Park(&'static str);

impl From<NeedsHost> for Park {
    fn from(_: NeedsHost) -> Self {
        Self("a sample the host computes")
    }
}

impl From<ClockRoundDeclined> for Park {
    fn from(ClockRoundDeclined(reason): ClockRoundDeclined) -> Self {
        Self(reason)
    }
}

impl From<VisualContextsNeedHost> for Park {
    fn from(VisualContextsNeedHost(reason): VisualContextsNeedHost) -> Self {
        Self(reason)
    }
}

/// What a clock frame builds again for an element whose boxes the new size of a container moved.
#[derive(Clone, Copy)]
enum TickRebuild {
    /// The boxes of its `::before` and `::after`.
    PseudoElements,
    /// Its box, which goes, and which `parent`'s box places among its children wherever the host's record gives the
    /// element one.
    TakeAway { parent: StyleNodeID },
    /// Its box and every box below it, which it gains among `parent`'s children.
    Insert { parent: StyleNodeID },
    /// The boxes a clock frame built for it and below it.
    Again,
}

/// How many times a tick lays out again what the containers it resized restyled, as the host's layout update
/// stabilizes them.
const SIZE_QUERY_ROUND_LIMIT: usize = 8;

impl Lane {
    /// Shows in their boxes the styles of the elements whose style a size query or container-relative unit decided below
    /// the containers in `resized`, against their new sizes, keeping each box's host style in `ticked`, and marks the boxes
    /// those styles move for the round's tree build to build again. An element whose animations `animated` samples
    /// composes over its host's style, which only the host restyles.
    fn restyle_size_query_dependents(&mut self, state: &mut RenderState, resized: &[StyleNodeID]) -> Result<(), Park> {
        // NB: What a hover left to the host is pending on this fork, whose elements no record can be derived below.
        if !state.engine_mut().takes_hover_transactions() {
            return Err(Park("a hover left a restyle to the host"));
        }
        // An element whose box shows a sample, or what it inherits of one, shows it over the record the host installed,
        // which a restyle would replace.
        let animated: SmallVec<[StyleNodeID; 8]> = self
            .sampled_elements()
            .chain(self.plan.elements.iter().copied())
            .collect();
        let mut seen: smallvec::SmallVec<[StyleNodeID; 8]> = smallvec::SmallVec::new();
        let mut rebuilt: smallvec::SmallVec<[(StyleNodeID, TickRebuild); 2]> = smallvec::SmallVec::new();
        for &container in resized {
            for dependent in state.engine_mut().size_container_query_dependents(container) {
                let Some(dependent) = state.engine_mut().size_query_restyle_target(dependent) else {
                    continue;
                };
                if seen.contains(&dependent) {
                    continue;
                }
                seen.push(dependent);
                if animated.contains(&dependent) {
                    return Err(Park("a size query dependent animates"));
                }
                let row = state.arena.arena().bound_row(dependent);
                let restyled = match state
                    .engine_mut()
                    .restyle_size_query_dependent(dependent, !row.is_invalid())?
                {
                    DependentRestyle::Unmoved => continue,
                    DependentRestyle::InBox(restyled) => restyled,
                    DependentRestyle::PseudoElementsMove(restyled) => {
                        rebuilt.push((dependent, TickRebuild::PseudoElements));
                        restyled
                    }
                    DependentRestyle::LosesItsBox { parent } => {
                        rebuilt.push((dependent, TickRebuild::TakeAway { parent }));
                        continue;
                    }
                    DependentRestyle::GainsABox { parent } => {
                        rebuilt.push((dependent, TickRebuild::Insert { parent }));
                        continue;
                    }
                    DependentRestyle::BuiltBoxesMove => {
                        rebuilt.push((dependent, TickRebuild::Again));
                        continue;
                    }
                };
                let arena = state.arena.arena_mut();
                if let Some(host_style) = arena.install_sample(row, restyled, crate::layout::SampleKind::Animation)? {
                    self.ticked.push((row, host_style));
                }
                arena.note_paint_change_for_repaint(row, RowPaintChange::EVERYTHING_IT_PAINTS);
            }
        }
        self.mark_all_for_tree_build(state, rebuilt)
    }

    /// Marks what each of `rebuilds` builds again for the round's tree build (see [`Lane::mark_for_tree_build`]). A mark
    /// may have the build make other boxes again than another mark judged it would keep: where there are several, every
    /// box shows the style the host installed in it again first, and the tick shows the samples again once the boxes
    /// are built.
    fn mark_all_for_tree_build(
        &mut self,
        state: &mut RenderState,
        rebuilds: impl IntoIterator<Item = (StyleNodeID, TickRebuild)>,
    ) -> Result<(), Park> {
        let rebuilds: SmallVec<[(StyleNodeID, TickRebuild); 2]> = rebuilds.into_iter().collect();
        if rebuilds.len() > 1 {
            let resampled: SmallVec<[StyleNodeID; 8]> = self.resampled_elements().collect();
            let (ticked, restyles) = (&mut self.ticked, &mut self.restyles_built_again);
            restore_samples_for_build(
                state.arena.arena_mut(),
                ticked,
                Some(&resampled),
                restyles,
                |_, _, _| true,
            )?;
            self.samples_restored = true;
        }
        for (node, rebuild) in rebuilds {
            self.mark_for_tree_build(state, node, rebuild)?;
        }
        Ok(())
    }

    /// Marks what `rebuild` builds again for `node` for the round's tree build, as the host marks it for a style change. The
    /// build makes boxes from the host's records and the hover's alone: the boxes it builds, and a parent it inserts a box
    /// into, show the styles the host installed again first, and the tick shows the samples of its effects over the boxes
    /// once they are built (see [`Lane::build_marked_boxes`]). The build keeps the box whose pseudo-elements it regenerates,
    /// and the parent box it inserts a box into or takes one out of, in place. Where it cannot, as where an anonymous box
    /// wraps a neighbor, the build builds the parent's box again with every box below it.
    ///
    /// `resampled` names the elements whose samples the tick's effects show again. An element whose box showed another, the
    /// record a size query decided for it, goes in `restyles` with it, for the box the build makes to show it again.
    fn mark_for_tree_build(
        &mut self,
        state: &mut RenderState,
        node: StyleNodeID,
        rebuild: TickRebuild,
    ) -> Result<(), Park> {
        use layout_tree_update_reuse_reason::PSEUDO_ELEMENT_CHANGE;
        let resampled: SmallVec<[StyleNodeID; 8]> = self.resampled_elements().collect();
        let (ticked, restyles) = (&mut self.ticked, &mut self.restyles_built_again);
        let arena = state.arena.arena_mut();
        let in_place = match rebuild {
            TickRebuild::PseudoElements => {
                // NB: The build plans the child list of a box that keeps its box again, with its pseudo-elements.
                let row = arena.bound_row(node);
                let in_place = !row.is_invalid() && !arena.data(row).parent.get().is_invalid();
                if in_place {
                    arena.mark_layout_tree_update(
                        Some(node),
                        FfiLayoutTreeUpdateMark::style_change(PSEUDO_ELEMENT_CHANGE),
                    );
                }
                in_place
            }
            TickRebuild::Insert { parent } => {
                // The build reads which children of the parent it inserts boxes for from their marks.
                arena.mark_layout_tree_update(Some(node), FfiLayoutTreeUpdateMark::NODE_INSERT);
                // NB: The build plans the child list of a box that keeps its box again, whatever the list holds.
                let parent_row = arena.bound_row(parent);
                let in_place = !parent_row.is_invalid() && !arena.data(parent_row).parent.get().is_invalid();
                if in_place {
                    // The anonymous boxes the build makes in the parent's box inherit what it shows.
                    restore_samples_for_build(arena, ticked, Some(&resampled), restyles, |arena, row, host_style| {
                        nearest_element_box(arena, row) == Some(parent_row)
                            && arena.shows_other_inherited_style_than(row, host_style.record())
                    })?;
                    arena.mark_layout_tree_update(Some(parent), FfiLayoutTreeUpdateMark::NODE_INSERT);
                }
                in_place
            }
            TickRebuild::TakeAway { parent } => {
                // NB: The build plans the child list of the parent's box again without the box.
                let (parent_row, row) = (arena.bound_row(parent), arena.bound_row(node));
                let in_place =
                    !parent_row.is_invalid() && !row.is_invalid() && !arena.data(parent_row).parent.get().is_invalid();
                if in_place {
                    // The boxes the build takes away show nothing more, and the anonymous boxes it makes in the
                    // parent's box inherit what it shows.
                    restore_samples_for_build(
                        arena,
                        ticked,
                        Some(&resampled),
                        restyles,
                        |arena, inner, host_style| {
                            box_holds(arena, row, inner)
                                || (nearest_element_box(arena, inner) == Some(parent_row)
                                    && arena.shows_other_inherited_style_than(inner, host_style.record()))
                        },
                    )?;
                    arena.mark_layout_tree_update(Some(node), FfiLayoutTreeUpdateMark::style_change(0));
                }
                in_place
            }
            TickRebuild::Again => false,
        };
        if in_place {
            return Ok(());
        }
        let root = match rebuild {
            TickRebuild::PseudoElements | TickRebuild::Again => node,
            TickRebuild::Insert { parent } | TickRebuild::TakeAway { parent } => parent,
        };
        mark_region_for_tree_build(state, root, &resampled, ticked, restyles)
    }
}

/// Whether the box `inner` is the box `root` or below it.
fn box_holds(arena: &LayoutNodeArena, root: NodeSlotId, inner: NodeSlotId) -> bool {
    let live = |box_: NodeSlotId| (!box_.is_invalid()).then_some(box_);
    std::iter::successors(live(inner), |&box_| live(arena.data(box_).parent.get())).any(|box_| box_ == root)
}

/// The box of the element `row` or the nearest anonymous box above it belongs to, or none.
fn nearest_element_box(arena: &LayoutNodeArena, row: NodeSlotId) -> Option<NodeSlotId> {
    let live = |box_: NodeSlotId| (!box_.is_invalid()).then_some(box_);
    std::iter::successors(live(row), |&box_| live(arena.data(box_).parent.get()))
        .find(|&box_| arena.dom_node_style_node(box_).is_some())
}

/// Has the boxes `holds` answers for that show samples, with the styles the host installed in them, show those styles
/// again, out of `ticked`, for a build to build boxes from the host's records alone. Where the boxes stay, `resampled`
/// names the elements whose samples the tick's effects show again once the build is done; an element whose box showed
/// another, the record a size query decided for it, goes in `restyles` with that record, which the box the build makes
/// for it shows again. An anonymous box that shows such a record only the host builds.
fn restore_samples_for_build(
    arena: &mut LayoutNodeArena,
    ticked: &mut Vec<(NodeSlotId, HostStyle)>,
    resampled: Option<&[StyleNodeID]>,
    restyles: &mut Vec<(StyleNodeID, u64)>,
    holds: impl Fn(&LayoutNodeArena, NodeSlotId, &HostStyle) -> bool,
) -> Result<(), Park> {
    let held: SmallVec<[bool; 16]> = ticked
        .iter()
        .map(|(row, host_style)| holds(arena, *row, host_style))
        .collect();
    if let Some(resampled) = resampled {
        let mut kept_restyles: SmallVec<[(StyleNodeID, u64); 4]> = SmallVec::new();
        for (row, _) in ticked
            .iter()
            .zip(&held)
            .filter(|(_, held)| **held)
            .map(|(ticked, _)| ticked)
        {
            let element = nearest_element_box(arena, *row).and_then(|box_| arena.dom_node_style_node(box_));
            if element.is_some_and(|element| resampled.contains(&element)) {
                continue;
            }
            match arena.dom_node_style_node(*row) {
                Some(element) => kept_restyles.push((element, arena.node_style_record(*row))),
                None => return Err(Park("an anonymous box shows a restyle only the host builds again")),
            }
        }
        arena.with_style_engine(|engine| {
            for &(_, record) in &kept_restyles {
                engine.pin_layout_style_record(record);
            }
        });
        restyles.extend(kept_restyles);
    }
    let mut held = held.into_iter();
    for (row, host_style) in ticked.extract_if(.., |_| held.next().expect("each ticked row was asked once")) {
        arena.restore_host_style(row, host_style, crate::layout::StyleRelayout::ByLayoutAffectingGroups);
        arena.note_paint_change_for_repaint(row, RowPaintChange::EVERYTHING_IT_PAINTS);
    }
    Ok(())
}

/// Marks the box of `root` for the round's tree build to build again with every box below it, as the host marks a
/// parent whose children's boxes it cannot build again in place. The root's box is its parent's child, which no
/// anonymous box wraps with its neighbors, and neither the document's root nor its body, whose boxes the build places
/// otherwise.
fn mark_region_for_tree_build(
    state: &mut RenderState,
    root: StyleNodeID,
    resampled: &[StyleNodeID],
    ticked: &mut Vec<(NodeSlotId, HostStyle)>,
    restyles: &mut Vec<(StyleNodeID, u64)>,
) -> Result<(), Park> {
    use crate::css::style::bridge::element_adjustment_fact::{
        IS_DOCUMENT_ELEMENT, IS_HTML_BODY_ELEMENT, RENDERED_IN_TOP_LAYER,
    };
    let arena = state.arena.arena_mut();
    let row = arena.bound_row(root);
    let parent = match row.is_invalid() {
        true => NodeSlotId::INVALID,
        false => arena.data(row).parent.get(),
    };
    let placed_otherwise = IS_DOCUMENT_ELEMENT | IS_HTML_BODY_ELEMENT | RENDERED_IN_TOP_LAYER;
    if parent.is_invalid()
        || crate::layout::node_facts::has_flag(arena.data(parent), crate::layout::node_data::NodeFlag::Anonymous)
        || arena.element_adjustment_facts(Some(root)) & placed_otherwise != 0
    {
        return Err(Park("a rebuilt box the host places"));
    }
    restore_samples_for_build(arena, ticked, Some(resampled), restyles, |arena, inner, _| {
        box_holds(arena, row, inner)
    })?;
    arena.mark_layout_tree_update(Some(root), FfiLayoutTreeUpdateMark::style_change(0));
    Ok(())
}

impl Drop for Lane {
    /// The recording of the frame the last tick presented reads the records the ticks sampled, which go with the fork:
    /// the lane goes once the recording is done.
    fn drop(&mut self) {
        let _ = self.recording.0.take(WaitsForTickRecording(()));
    }
}

impl Lane {
    /// A lane whose ticks record and present with `recorder`, follow `plan`, and write what `state` says.
    fn new(recorder: ClockRecorder, plan: ClockPlan, state: LaneState) -> Self {
        let scroll_positions = plan.scroll_positions(&[]);
        let shown_scroll_progress = plan.scroll_progress(&scroll_positions);
        let parked = !plan.animates();
        Self {
            recording: TickRecording(Riding::landed(recorder)),
            effects: Self::host_effects(&plan.elements),
            held_elements: SmallVec::new(),
            plan,
            state,
            ticked: Vec::new(),
            restyles_built_again: Vec::new(),
            shown: TickShownRecords::default(),
            presented_border_boxes: Vec::new(),
            presented_scroll_offsets: Vec::new(),
            presented_colors: Vec::new(),
            presented_compositor_animations: Vec::new(),
            scroll_offsets: Vec::new(),
            shown_at: f64::NEG_INFINITY,
            shown_scroll_progress,
            scroll_positions,
            settling_frames: 0,
            parked,
            frame_left_to_host: false,
            presented_a_tick: false,
            scrolled_past_display_list: Vec::new(),
            hovered: hover::LaneHover::default(),
            unshown_move: None,
            samples_restored: false,
            selection_styles: None,
            selection_focus_shown: None,
        }
    }

    /// Whether the lane may write styles or layout, rather than only hit testing immutable rows.
    fn needs_render_state(&self) -> bool {
        self.plan.needs_render_state() || !self.samples_nothing()
    }

    /// Whether no tick of the lane showed a sample in a box, nor did its hover start a transition: its fork shows the
    /// frame it was presented with, and the hovers the host took in.
    fn samples_nothing(&self) -> bool {
        self.ticked.is_empty() && self.effects.iter().all(effects::ElementEffects::is_host)
    }

    /// Has the lane go on from the render state as a rendering update that presents no frame of its own left it, where
    /// no tick showed a sample in a box of its fork. What the hover installed in that fork goes with it.
    fn rejoin_the_state(&mut self) {
        if self.samples_nothing() && self.state.rejoin_the_state() {
            self.hovered.installs.clear();
            self.selection_focus_shown = None;
            // The compositor shows visual contexts of what the ticks presented, which the state the lane rejoins may not
            // have the structure of.
            if self.presented_a_tick {
                self.leave_frame_to_host();
            }
        }
    }

    /// Has the lane present no other frame: the frame is the host's.
    fn leave_frame_to_host(&mut self) {
        self.parked = true;
        self.frame_left_to_host = true;
        self.hovered.park();
        self.forget_unshown_move();
    }

    /// Has the lane follow no plan, as a rendering update that sealed none leaves it: it ticks nothing until the plan of
    /// a later update that presents no frame of its own.
    fn unplan(&mut self) {
        self.plan.hover = None;
        self.plan.elements.clear();
        self.plan.scroll_timelines.clear();
        self.effects.clear();
        self.parked = true;
    }

    /// Has the lane follow `plan`, which a rendering update that presented no frame of its own sealed, in place of the
    /// one it followed.
    fn replan(&mut self, plan: ClockPlan) {
        self.parked = !plan.animates();
        self.scroll_positions = plan.scroll_positions(&[]);
        self.shown_scroll_progress = plan.scroll_progress(&self.scroll_positions);
        self.settling_frames = 0;
        self.shown_at = f64::NEG_INFINITY;
        self.selection_focus_shown = None;
        self.selection_styles = None;
        self.replan_host_effects(&plan.elements);
        self.plan = plan;
    }

    /// What the lane does, as the host reads it.
    fn state(&self) -> FfiClockLaneState {
        if !self.plan.animates() {
            FfiClockLaneState::Hovering
        } else if self.parked && !self.transitions_run() {
            FfiClockLaneState::Parked
        } else {
            FfiClockLaneState::Ticking
        }
    }

    /// Has the Paint thread record the frame the lane shows where `scrolled` says the compositor scrolled to, and
    /// present it: the lane's held frame while no tick presented a frame of the lane, and otherwise the frame of its
    /// fork of the render state of `document`, which it forks where the state still shows its frame. Answers whether
    /// it presents a frame of the fork, after which the host records the document's frame again, as after a tick.
    pub(super) fn record_where_scrolled(&mut self, document: DocumentId, scrolled: Vec<(i64, CssPixelPoint)>) -> bool {
        self.scrolled_past_display_list.clone_from(&scrolled);
        if self.frame_left_to_host {
            return false;
        }
        if self.presented_a_tick {
            return self.record_fork_where_scrolled();
        }
        let clock_recorder = self.recording.0.take(WaitsForTickRecording(()));
        if clock_recorder.held_frame.is_none() {
            self.recording = TickRecording(Riding::landed(clock_recorder));
            // NB: A frame with a row that names an animation overlay record is not held, as the lease of a held frame
            //     does not keep that record. A fork does. A lane that recorded a frame of its fork holds none either,
            //     and forks again where a rendering update that presented no frame dropped its fork.
            self.state.fork(document);
            return self.record_fork_where_scrolled();
        }
        let turn = SamplingTurn(());
        let scrolled = SampledFrame::new(&turn, scrolled);
        self.recording = TickRecording(crate::paint_stage::ride_presenting(
            scrolled,
            move |scrolled, presenting| clock_recorder.record_where_scrolled(scrolled, presenting),
        ));
        false
    }

    /// Has the Paint thread record the frame of the lane's fork, which the last tick that presented one left as the
    /// screen shows it, where the compositor said it scrolled to, and present it, and answers whether it does. Nothing
    /// is presented where the lane has no fork, or where the fork's frame does not freeze for a tick.
    fn record_fork_where_scrolled(&mut self) -> bool {
        let (mut fork, state_moved_on) = match std::mem::take(&mut self.state) {
            LaneState::Forked { fork, state_moved_on } => (fork, state_moved_on),
            state => {
                self.state = state;
                return false;
            }
        };
        let turn = SamplingTurn(());
        // The frame shows the records the ticks showed in the boxes they built, as a tick's frame does.
        fork.engine_mut().lend_tick_shown(std::mem::take(&mut self.shown));
        let presented = self.record_and_present(&mut fork, &turn).is_ok();
        self.shown = fork.engine_mut().take_tick_shown();
        if !presented {
            // NB: A frame that does not freeze is the host's, as that of a tick is. The host records where the
            //     compositor scrolled to itself.
            self.leave_frame_to_host();
        }
        fork.engine_mut().free_style_records_after_tick();
        self.state = LaneState::Forked { fork, state_moved_on };
        presented
    }

    /// Samples the plan's animations at the timestamp of `frame_time_nanoseconds` and where the compositor has scrolled
    /// to, where `samples_animations`, shows the samples, lays out what they moved and presents the frame. A tick that
    /// needs the host parks the lane, and so does the tick that shows the ends of the
    /// animations where no scroll moves anything after them. A tick handed `pointer`, where the pointer moved since
    /// the last tick, hovers what is under it first (see [`hover`]). Answers none where the lane has no fork to tick on.
    fn tick_on_fork(
        &mut self,
        frame_time_nanoseconds: i64,
        pointer: Option<PendingPointer>,
        samples_animations: bool,
    ) -> Option<Ticked> {
        let (mut fork, state_moved_on) = match std::mem::take(&mut self.state) {
            LaneState::Forked { fork, state_moved_on } => (fork, state_moved_on),
            state => {
                self.state = state;
                return None;
            }
        };
        let ticked = self.tick(&mut fork, frame_time_nanoseconds, pointer, samples_animations);
        fork.engine_mut().free_style_records_after_tick();
        self.state = LaneState::Forked { fork, state_moved_on };
        Some(ticked)
    }

    /// Shows the cursor of what is under `pointer` in the frame the screen shows at `frame_time_nanoseconds`, on the
    /// lane's fork, as a tick that may present nothing would (see [`Lane::show_cursor_only`]). Answers the move it
    /// leaves to the host, or none where the lane has no fork to hit test on.
    fn show_cursor_on_fork(&mut self, frame_time_nanoseconds: i64, pointer: PendingPointer) -> Option<LaneMove> {
        let (mut fork, state_moved_on) = match std::mem::take(&mut self.state) {
            LaneState::Forked { fork, state_moved_on } => (fork, state_moved_on),
            state => {
                self.state = state;
                return None;
            }
        };
        let left_to_host = self.show_cursor_only(&mut fork, pointer, frame_time_nanoseconds);
        self.state = LaneState::Forked { fork, state_moved_on };
        Some(left_to_host)
    }

    fn tick(
        &mut self,
        state: &mut RenderState,
        frame_time_nanoseconds: i64,
        pointer: Option<PendingPointer>,
        samples_animations: bool,
    ) -> Ticked {
        let timestamp = frame_time_nanoseconds as f64 / 1_000_000.0 - self.plan.time_origin;
        let hovers = pointer.filter(|_| !self.hovered.is_parked());
        let transitions = self.transitions_run();
        let samples_animations = samples_animations && !self.parked;
        let mut ticked = Ticked {
            hover_move: None,
            presented: false,
            sampled: false,
        };
        // A parked hover, or a frame left to the host, hovers nothing: the cursor follows the pointer all the same.
        if let Some(pointer) = pointer
            && (hovers.is_none() || self.frame_left_to_host)
        {
            ticked.hover_move = Some(self.show_cursor_only(state, pointer, frame_time_nanoseconds));
        }
        if self.frame_left_to_host || (!samples_animations && hovers.is_none() && !transitions) {
            return ticked;
        }
        let turn = SamplingTurn(());
        let sampled_at = state.sample_clock.next(timestamp);
        // What the plan's animations show at the tick, where the lane still samples them.
        let progress = match samples_animations {
            false => None,
            true => self.sample_progress(),
        };
        if progress.is_none() && hovers.is_none() && !transitions {
            return ticked;
        }
        state.engine_mut().lend_tick_shown(std::mem::take(&mut self.shown));
        self.refresh_host_effect_timings(state);
        let mut moved = false;
        let mut sampled = false;
        if transitions {
            // NB: Transitions a tick left to the host keep what their boxes showed, beside what the others moved.
            sampled |= self.sample_started_transitions(state, sampled_at.0).unwrap_or(true);
            moved |= sampled;
        }
        let drags = hovers.filter(|pointer| pointer.holds_the_primary_button() && self.selection_drag().is_some());
        if let Some(pointer) = drags {
            moved |= self.extend_selection(state, pointer, frame_time_nanoseconds);
            // The host hovers what is under the pointer as it handles the move, as for any move with a button held.
            ticked.hover_move = Some(LaneMove {
                input_event_id: pointer.input_event_id,
                target: None,
                handed: false,
            });
        } else if let Some(pointer) = hovers {
            if !pointer.holds_the_primary_button() {
                self.end_selection_drag();
            }
            let hovered = self.hover(state, pointer, sampled_at.0, frame_time_nanoseconds);
            ticked.hover_move = Some(LaneMove {
                input_event_id: pointer.input_event_id,
                target: match hovered {
                    hover::Hovered::LeftToHost => None,
                    hover::Hovered::Handed(container) => Some(Some(container)),
                    _ => self.hovered.target,
                },
                handed: matches!(hovered, hover::Hovered::Handed(_)),
            });
            moved |= hovered == hover::Hovered::Moved;
            // The boxes the move builds again are built first. The boxes a move installed records in show the
            // transitions again, over those records. Where one of them takes no sample, it shows the end of the
            // transitions, which the host's frame would go back from: the frame is the host's. So do the boxes a move
            // had show the host's styles again before it went to the host.
            if hovered == hover::Hovered::Moved || self.samples_restored {
                let shown = self
                    .build_marked_boxes(state, None)
                    .and_then(|()| match self.transitions_run() {
                        true => self.sample_started_transitions(state, sampled_at.0),
                        false => Ok(false),
                    });
                match shown {
                    Ok(transitions_moved) => {
                        moved |= transitions_moved;
                        sampled |= transitions_moved;
                    }
                    Err(Park(reason)) => {
                        if hover::logs_hover() {
                            ak::warnln!("{} hover lane: frame left to the host: {reason}", hover::log_time());
                        }
                        self.leave_frame_to_host();
                    }
                }
            }
            // A move half made leaves the frame to the host, which no tick presents a part of.
            if self.frame_left_to_host {
                self.unshown_move = None;
                self.shown = state.engine_mut().take_tick_shown();
                return ticked;
            }
        }
        if let Some(progress) = progress {
            let samples = AnimationTimelineSamples::at_tick(sampled_at.0, &progress);
            match self.sample_host_animations(state, samples) {
                Ok(()) => {
                    moved = true;
                    sampled = true;
                    self.shown_at = sampled_at.0;
                    self.shown_scroll_progress = progress;
                }
                Err(_) => self.parked = true,
            }
            if sampled_at.0 >= self.plan.last_end && self.plan.scroll_timelines.is_empty() {
                self.parked = true;
            }
        }
        if moved {
            match self.lay_out_and_present(state, &turn, sampled_at.0) {
                Ok(()) => {
                    if hover::logs_hover() {
                        ak::warnln!(
                            "{} hover lane: tick presented a frame hovering {:?} at {:?}, sampled at {:.3}",
                            hover::log_time(),
                            self.hovered.target.flatten().map(StyleNodeID::raw),
                            self.hovered.pointer,
                            (sampled_at.0 + self.plan.time_origin) % 10_000_000.0
                        );
                    }
                    ticked.presented = true;
                    ticked.sampled = sampled;
                }
                Err(Park(reason)) => {
                    if hover::logs_hover() {
                        ak::warnln!("{} hover lane: frame left to the host: {reason}", hover::log_time());
                    }
                    self.leave_frame_to_host();
                }
            }
        }
        self.unshown_move = None;
        self.shown = state.engine_mut().take_tick_shown();
        ticked
    }

    /// The progress of the scroll timelines a tick samples the plan's animations at, or none where a frame that showed
    /// the document timeline's animations ended shows them already and nothing scrolled since. The ticks go on past the
    /// events of the animations, which the host sends as it gets to them.
    fn sample_progress(&mut self) -> Option<SmallVec<[ScrollProgress; 2]>> {
        let positions = self.plan.scroll_positions(&self.scroll_offsets);
        let scrolled = positions
            .iter()
            .zip(&self.scroll_positions)
            .any(|(position, last)| (position - last).abs() > SCROLL_POSITION_TOLERANCE);
        // NB: What a slow scroll moves per frame adds up to a scroll, so the positions stay until it does.
        if scrolled {
            self.settling_frames = SETTLING_FRAMES_AFTER_A_SCROLL;
            self.scroll_positions = positions.clone();
        }
        let scroll_progress = self.plan.scroll_progress(&positions);
        if self.shown_at >= self.plan.last_end && scroll_progress == self.shown_scroll_progress {
            return None;
        }
        Some(scroll_progress)
    }

    /// Lays out what the tick moved, whose effects it sampled at `sampled_at`, and presents the frame.
    fn lay_out_and_present(
        &mut self,
        state: &mut RenderState,
        turn: &SamplingTurn,
        sampled_at: f64,
    ) -> Result<(), Park> {
        // What the rounds owe goes with the fork, which no host takes back.
        let mut owed = Vec::new();
        // A container the round resized restyles what its size decides, as the host's style update after a layout
        // does, and lays it out again, until the containers stand.
        for _ in 0..SIZE_QUERY_ROUND_LIMIT {
            let Some(answer) = self.plan.round.run(&mut state.arena, &mut owed)? else {
                return self.present(state, turn);
            };
            let resized: smallvec::SmallVec<[StyleNodeID; 4]> = answer.resized_size_containers().collect();
            if resized.is_empty() {
                return self.present(state, turn);
            }
            self.restyle_size_query_dependents(state, &resized)?;
            self.build_marked_boxes(state, Some(sampled_at))?;
        }
        // The last restyle may have left nothing to lay out again.
        match state.arena.arena().layout_is_up_to_date(false) {
            true => self.present(state, turn),
            false => Err(Park("size containers did not settle")),
        }
    }

    /// Builds the boxes the tick marked to build again, from the host's records and the hover's, and shows the samples
    /// of the tick's effects over the boxes it built, as it showed them over the boxes they replaced: those of the host's
    /// animations as the tick showed them last, and those of the transitions the hover started at `started_at`, where
    /// the caller does not show them itself. The next round lays out what the build moved.
    fn build_marked_boxes(&mut self, state: &mut RenderState, started_at: Option<f64>) -> Result<(), Park> {
        // What the build owes goes with the fork, which no host takes back.
        let mut owed = Vec::new();
        let built = self.plan.round.build(&mut state.arena, &mut owed);
        let restyles = std::mem::take(&mut self.restyles_built_again);
        let arena = state.arena.arena_mut();
        let mut shown = Ok(());
        for (element, record) in restyles {
            let row = arena.bound_row(element);
            if built.is_ok() && shown.is_ok() && arena.slot_is_live(row) {
                let restyle = arena.with_style_engine(|engine| {
                    crate::css::style::layout_style::DerivedStyleRecord::pin(engine, record)
                });
                match arena.install_sample(row, restyle, crate::layout::SampleKind::Animation) {
                    Ok(host_style) => self.ticked.extend(host_style.map(|host_style| (row, host_style))),
                    Err(_) => shown = Err(Park("a rebuilt box takes no restyle")),
                }
                arena.note_paint_change_for_repaint(row, RowPaintChange::EVERYTHING_IT_PAINTS);
            }
            arena.with_style_engine(|engine| engine.unpin_layout_style_record(record));
        }
        shown?;
        let restored = std::mem::take(&mut self.samples_restored);
        if !built? && !restored {
            return Ok(());
        }
        if let Some(started_at) = started_at
            && self.transitions_run()
        {
            self.sample_started_transitions(state, started_at)?;
        }
        if self.shown_at.is_finite() && self.effects.iter().any(effects::ElementEffects::is_host) {
            let progress = self.shown_scroll_progress.clone();
            self.sample_host_animations(state, AnimationTimelineSamples::at_tick(self.shown_at, &progress))?;
        }
        debug_assert!(
            self.ticked
                .iter()
                .all(|&(row, _)| state.arena.arena().slot_is_live(row)),
            "a box the build took away shows no sample"
        );
        Ok(())
    }

    /// Takes in the frame the last tick presented, and has the Paint thread record the document's frame again, with the
    /// inputs of the last recording that published, and present it beside the event loop and the next tick. A frame
    /// whose visual contexts only the host settles, or whose trace the host reads, is the host's to present, and so is
    /// any frame after one that renders an SVG image.
    fn present(&mut self, state: &mut RenderState, turn: &SamplingTurn) -> Result<(), Park> {
        self.record_and_present(state, turn)?;
        self.presented_a_tick = true;
        let arena = state.arena.arena_mut();
        let rows = arena.paintable_rows();
        self.presented_border_boxes.clear();
        let installed = self
            .hovered
            .installs
            .iter()
            .filter_map(|install| StyleNodeID::from_raw(install.element.style_node));
        self.presented_border_boxes.extend(
            self.plan
                .elements
                .iter()
                .copied()
                .chain(installed)
                .filter_map(|element| {
                    let row = arena.bound_row(element);
                    rows.paintable_row_is_populated(row)
                        .then(|| (element, absolute_border_box_rect(&rows, row)))
                }),
        );
        self.presented_scroll_offsets.clear();
        let scroll_state = &arena.paint_state().visual_context.scroll_state;
        self.presented_scroll_offsets
            .extend(scroll_state.states().iter().enumerate().filter_map(|(slot, scroll)| {
                if scroll.is_sticky {
                    return None;
                }
                let element = arena.dom_node_style_node(scroll.paintable)?;
                // The frame was recorded where the compositor scrolled the scroll container to, if it said so.
                let identity = rows.paintable_row_is_populated(scroll.paintable).then(|| {
                    crate::painting::paint_read::GeometryRead::paintable_data(&rows, scroll.paintable).node_identity
                });
                if let Some(&(_, position)) = self
                    .scrolled_past_display_list
                    .iter()
                    .find(|(scroller, _)| Some(*scroller) == identity)
                {
                    return Some((element, position));
                }
                let offset = scroll_state.own_offset(slot);
                Some((element, CssPixelPoint::new(-offset.x, -offset.y)))
            }));
        self.presented_compositor_animations.clear();
        if let Some(tree) = arena.paint_state().visual_context.tree.as_deref() {
            self.presented_compositor_animations
                .extend(self.presented_border_boxes.iter().map(|&(element, _)| {
                    let nodes = arena.box_animation_nodes(arena.bound_row(element));
                    let properties = tree
                        .visual_animations()
                        .iter()
                        .filter(|animation| nodes.driven_by(animation))
                        .fold(0u32, |properties, animation| {
                            properties | 1 << animation.target_kind as u32
                        });
                    let opacity = nodes
                        .effects
                        .iter()
                        .filter_map(|&node| {
                            tree.effects_opacity(crate::painting::visual_context::EffectNodeIndex(node))
                        })
                        .product();
                    (element, properties, opacity)
                }));
        }
        self.presented_colors.clear();
        let restyled: SmallVec<[StyleNodeID; 4]> = self.sampled_elements().collect();
        // NB: A descendant that inherits what the effects animate may have no box, as under `display: none`.
        let arena: &LayoutNodeArena = arena;
        self.presented_colors.extend(restyled.into_iter().flat_map(|element| {
            [
                (0, arena.bound_row(element)),
                (
                    GENERATED_FOR_BEFORE,
                    arena.bound_pseudo_element_row(element, GENERATED_FOR_BEFORE),
                ),
                (
                    GENERATED_FOR_AFTER,
                    arena.bound_pseudo_element_row(element, GENERATED_FOR_AFTER),
                ),
                (
                    GENERATED_FOR_MARKER,
                    arena.bound_pseudo_element_row(element, GENERATED_FOR_MARKER),
                ),
            ]
            .into_iter()
            .filter_map(move |(generated_for, row)| {
                if row.is_invalid() || !arena.slot_is_live(row) {
                    return None;
                }
                let payloads = arena.style_view(row)?;
                let color = payloads.inherited_text().color;
                Some((element, generated_for, color))
            })
        }));
        if self.settling_frames > 0 {
            self.settling_frames -= 1;
            for timeline in &mut self.plan.scroll_timelines {
                timeline.follow_layout(arena);
            }
        }
        Ok(())
    }

    /// Takes the frame the last tick presented in, and has the Paint thread record the frame of `state` and present it
    /// beside the event loop and the next tick, with its scroll containers where the compositor scrolled them to past
    /// the display list it showed, if it said so. The compositor is sent no other offsets than the state has.
    fn record_and_present(&mut self, state: &mut RenderState, turn: &SamplingTurn) -> Result<(), Park> {
        let mut clock_recorder = self.recording.0.take(WaitsForTickRecording(()));
        let arena = state.arena.arena_mut();
        match freeze_tick_frame(arena, &mut clock_recorder) {
            Ok((mut frozen, inputs, visual_contexts)) => {
                if !self.scrolled_past_display_list.is_empty() {
                    frozen.frame.scroll_to_where_scrolled(&self.scrolled_past_display_list);
                }
                let frame = SampledFrame::new(
                    turn,
                    RecordedFrame {
                        frozen,
                        viewport: arena.layout_root(),
                        inputs,
                        visual_contexts,
                    },
                );
                self.recording = TickRecording(crate::paint_stage::ride_presenting(frame, move |frame, presenting| {
                    clock_recorder.record(frame, presenting)
                }));
                Ok(())
            }
            Err(park) => {
                self.recording = TickRecording(Riding::landed(clock_recorder));
                Err(park)
            }
        }
    }
}

/// Takes the frame the last tick presented in as the document's last recording, and prepares and freezes the
/// document's frame for the next recording, with the inputs of the last recording that published.
fn freeze_tick_frame(
    arena: &mut LayoutNodeArena,
    clock_recorder: &mut ClockRecorder,
) -> Result<(FrozenFrame, RecordingInputs, Option<ClockTickVisualContexts>), Park> {
    let ClockRecorder {
        recorder,
        presentation,
        presented,
        ..
    } = clock_recorder;
    match std::mem::replace(presented, TickPresented::Nothing) {
        TickPresented::Nothing => {}
        TickPresented::Frame { output, publishes } => take_in_recording(arena, output, publishes),
        TickPresented::LeftToHost => return Err(Park("the host presents the frame")),
    }
    let viewport = arena.layout_root();
    if arena.paint_state().trace_recordings {
        return Err(Park("a trace reads the recording"));
    }
    // NB: A lane that goes on from the state past a rendering update that presented no frame forks the tree as the host
    //     left it. The host may have given that tree another structure without presenting it, as a hit test or a
    //     rendering update that paints nothing does, and the tick's update of the tree only tells the structures of the
    //     fork apart, not that of the fork and the tree the lane's frames are sealed to go with.
    if presentation.visual_context_tree_structural_epoch()
        != Some(arena.paint_state().visual_context.structural_epoch())
    {
        return Err(Park("visual contexts the frame does not show"));
    }
    let visual_contexts = prepare_for_clock_tick(arena, viewport)?;
    // A tick's frame reuses from the lane's own, where the whole document would record again on every tick.
    if recorder
        .published_recording
        .as_ref()
        .is_none_or(|published| arena.everything_paints_anew_since(published.recorded_as_of))
    {
        return Err(Park("the whole document records again"));
    }
    let inputs = recorder
        .published_inputs
        .take()
        .ok_or(Park("no published recording inputs"))?;
    let frame_inputs = FrameInputs {
        viewport,
        css_viewport_rect: inputs.css_viewport_rect,
        publishes_recording: false,
        published_root_background_canvas_rect: recorder
            .published_recording
            .as_ref()
            .map(|recording| recording.root_background_canvas_rect),
    };
    let Some(frozen) = freeze_recording_frame(arena, frame_inputs) else {
        recorder.published_inputs = Some(inputs);
        return Err(Park("the frame does not freeze"));
    };
    Ok((frozen, inputs, visual_contexts))
}

impl ClockRecorder {
    /// Records `frame`, which a tick sampled, and presents it with the visual contexts the tick prepared for it, on the
    /// Paint thread. Only the host renders an SVG image: the frame draws those the recording published last drew, as the
    /// host rendered them for it, and leaves the frame to the host where it draws another.
    fn record(mut self, frame: SampledFrame<RecordedFrame>, presenting: &mut Presenting) -> Self {
        debug_assert!(self.recorder.published_recording_count.is_of_a_fork());
        self.held_frame = None;
        if !self.recorder.published_recording_count.is_current() {
            self.leave_frame_to_host();
            return self;
        }
        let SampledFrame(RecordedFrame {
            frozen,
            viewport,
            inputs,
            visual_contexts,
        }) = frame;
        let (pending, _) = record_frame(frozen.frame, &mut self.recorder, viewport, false, inputs);
        let rendered_vector_images = match renders_vector_images(&pending) {
            true => match published_vector_image_records(&pending, &self.recorder) {
                Some(vector_images) => Some(vector_images),
                None => {
                    self.leave_frame_to_host();
                    return self;
                }
            },
            false => None,
        };
        if let Some(visual_contexts) = visual_contexts {
            self.presentation.take_visual_context_tree(visual_contexts);
        }
        let output = match rendered_vector_images {
            Some(vector_images) => present_with_vector_images(
                &mut self.presentation,
                pending,
                &self.recorder,
                presenting,
                &vector_images,
            ),
            None => present(&mut self.presentation, pending, &self.recorder, presenting),
        };
        self.structural_epoch_on_screen = Some(output.recorded_structural_epoch);
        self.presented = TickPresented::Frame {
            output,
            publishes: false,
        };
        self
    }

    /// Records the lane's held frame again with its scroll containers where `scrolled` says the compositor scrolled them
    /// to, by the identity of their nodes, and presents it, on the Paint thread. The recording places its window there
    /// and copies what the lane's last recording holds of it. Nothing is presented where the host published since, or
    /// where the frame draws an SVG image the host did not render for the lane's last recording.
    fn record_where_scrolled(
        mut self,
        scrolled: SampledFrame<Vec<(i64, CssPixelPoint)>>,
        presenting: &mut Presenting,
    ) -> Self {
        if !self.recorder.published_recording_count.is_current() {
            return self;
        }
        let (Some(held), Some(inputs)) = (self.held_frame.as_ref(), self.recorder.published_inputs.clone()) else {
            return self;
        };
        let SampledFrame(scrolled) = scrolled;
        let viewport = held.viewport();
        let frame = held.frame_where_scrolled(&scrolled);
        let (pending, _) = record_frame(frame, &mut self.recorder, viewport, false, inputs);
        let output = if renders_vector_images(&pending) {
            let Some(vector_images) = published_vector_image_records(&pending, &self.recorder) else {
                return self;
            };
            present_with_vector_images(
                &mut self.presentation,
                pending,
                &self.recorder,
                presenting,
                &vector_images,
            )
        } else {
            present(&mut self.presentation, pending, &self.recorder, presenting)
        };
        self.structural_epoch_on_screen = Some(output.recorded_structural_epoch);
        self.recorder.published_recording = Some(Arc::clone(&output));
        self.presented = TickPresented::Frame {
            output,
            publishes: false,
        };
        self
    }

    /// Leaves the frame to the host, whose frame on screen a lane that presents no other frame cannot hit test.
    fn leave_frame_to_host(&mut self) {
        self.structural_epoch_on_screen = None;
        self.presented = TickPresented::LeftToHost;
    }
}

/// Gives up the reference `ticks` holds.
#[unsafe(no_mangle)]
pub extern "C" fn clock_ticks_release(ticks: OwnedArc<ClockTicks>) {
    drop(ticks);
}

/// A reference to the ticks the render clock hands the lanes of `host`'s document, which the caller releases with
/// `clock_ticks_release`.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_clock_ticks(host: &DocumentHost) -> *const ClockTicks {
    Arc::into_raw(Arc::clone(host.clock_ticks()))
}

/// Drops the plan of the lane of the frame `host`'s document presented last, for the rendering update with the serial
/// number `update`, which leaves it none. The plan is the host's, so this reads nothing of the render state.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_drop_clock_plan(host: &DocumentHost, update: u64) {
    host.seal_clock_plan(None, update);
}

/// Notes that script changed an animation of `host`'s document, or that its viewport changed: the animations of the
/// plans sealed before no longer stand, and the lanes' hover goes on.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_note_animation_change(host: &DocumentHost) {
    host.note_animation_change();
}

/// Takes in what the lanes of `host`'s document did, as a rendering update begins, and answers whether a tick of a lane
/// presented a frame since the last rendering update, which the screen shows in place of the host's. The update keeps
/// the hover the lanes moved, and hovers the newest pointer move the compositor told of, which owe the boundary events
/// of the move until the host handles a mouse move. The lanes present nothing more until the update's frame: `update` is
/// the update's serial number, which its plan seals with. `outer_input_event` is the input event id of the newest
/// pointer move the document around a same-process iframe's knows of, or 0: what the iframe's lanes did with an older
/// move is stale.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_take_clock_lanes_in(host: &DocumentHost, update: u64, outer_input_event: u64) -> bool {
    host.take_clock_lanes_in(update, outer_input_event)
}

/// Forgets where the compositor said the pointer of `host`'s document went: the lanes of the next document hear of no
/// move before one of its own. For a test, whose documents follow each other with the pointer where the last left it.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_forget_pointer_for_testing(host: &DocumentHost) {
    let ticks = Arc::clone(host.clock_ticks());
    // Wait for a tick already running before discarding its report and the pointer it could hover again.
    super::on_render_side(0, move || {
        ticks.pointer_state().forget();
        let _ = take_lane_report(&ticks);
    });
    host.clear_lane_hover_for_testing();
}

/// Takes in what the lanes of `host`'s document did, as a task between two rendering updates handles a press, and
/// answers as [`document_host_take_clock_lanes_in`] does. No frame of the host's follows yet, so the lanes tick on.
/// `outer_input_event` is as there.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_take_in_what_clock_lanes_did(host: &DocumentHost, outer_input_event: u64) -> bool {
    host.take_in_what_clock_lanes_did(outer_input_event)
}

/// Whether the lanes of `host`'s document may hover or run transitions beside the tasks: the last plan the host sealed for
/// them was one.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_may_have_lanes(host: &DocumentHost) -> bool {
    host.may_have_lanes()
}

/// The input event id of the newest pointer move `host`'s document knows of, from a mouse event it handled or from the
/// compositor.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_newest_pointer_input_event(host: &DocumentHost) -> u64 {
    host.newest_pointer_input_event()
}

/// Whether the lanes of `host`'s document wait for the rendering update that took them in to seal its plan, presenting
/// nothing until then, where they would present frames beside a task: they sample running animations, or the pointer
/// is over the document, which they hover as it moves.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_lanes_wait_for_the_update(host: &DocumentHost) -> bool {
    let ticks = host.clock_ticks();
    host.lanes_wait_for_the_update()
        && (ticks.plan_animates() || ticks.newest_pointer().is_some_and(|pointer| pointer.position.is_some()))
}

/// Notes whether the event loop of `host`'s document begins a task or goes idle: beside an idle event loop the lanes
/// sample no animations, which its rendering updates run. Answers whether a task begins whose lanes sample the
/// animations of the last plan the host sealed, for the caller to tick them at once.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_note_event_loop_task(host: &DocumentHost, runs_task: bool) -> bool {
    host.note_event_loop_task(runs_task)
}
/// Takes the boundary events a hover kept by a rendering update owes, where the host handled no mouse move since, and
/// answers whether it owes any: `has_pointer` is set with `pointer_x`, `pointer_y` where the pointer was, in the
/// context's device pixels, and not where it left the context.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_take_hover_events_owed(
    host: &DocumentHost,
    has_pointer: &mut bool,
    pointer_x: &mut f32,
    pointer_y: &mut f32,
    has_target: &mut bool,
    target: &mut u32,
) -> bool {
    let Some(owed) = host.take_hover_events_owed() else {
        return false;
    };
    *has_pointer = owed.pointer.is_some();
    if let Some(pointer) = owed.pointer {
        *pointer_x = pointer.x;
        *pointer_y = pointer.y;
    }
    *has_target = owed.target.is_some();
    *target = owed.target.flatten().map_or(0, StyleNodeID::raw);
    true
}

/// Answers whether a tick of the lanes of `host`'s document took the pointer move of the mouse event with the input event
/// id `input_event_id`, as the rendering update handling it took the lanes in, and writes the style node id of the
/// element the lane hovered there to `target`, or 0 for none: that is the element the screen shows the hover on, which
/// the host's events hover in place of the one its own layout has under the pointer.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_lane_hover_target_for(
    host: &DocumentHost,
    input_event_id: u64,
    target: &mut u32,
) -> bool {
    let Some(hovered) = host.lane_hover_target_for(input_event_id) else {
        return false;
    };
    *target = hovered.map_or(0, StyleNodeID::raw);
    true
}

/// What the lane of the frame `host`'s document presented last does, once the lane of a frame presented by then has
/// come together. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_clock_lane_state(host: &DocumentHost) -> FfiClockLaneState {
    settle_lanes_for_testing();
    host.clock_ticks().lane_state()
}

/// Whether the lane of a frame `host`'s document sampled after the one it presented last has yet to come together, once
/// the lane of a frame presented by then has come together. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_clock_lane_is_coming(host: &DocumentHost) -> bool {
    settle_lanes_for_testing();
    host.clock_ticks().published().awaits_lane
}

/// Hands the lanes of `host`'s document a tick at `frame_time_nanoseconds`, at which the compositor had scrolled to
/// `scroll_offset`, if not null, and waits until the Render thread has run the jobs handed to it before, the tick
/// among them, and the Paint thread the recording of the frame the tick presents. For a test, whose clock ticks only
/// where it injects them.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_inject_clock_tick(
    host: &DocumentHost,
    frame_time_nanoseconds: i64,
    scroll_offset: Option<&FfiScrollOffset>,
) {
    settle_lanes_for_testing();
    let scroll_offsets = scroll_offset.map_or(&[][..], std::slice::from_ref);
    host.clock_ticks().tick(frame_time_nanoseconds, scroll_offsets);
    settle_lanes_for_testing();
}

/// Waits until the Paint thread has run the jobs handed to it before, where a test holds no recording on it, then the
/// Render thread, and the Paint thread again: the lane of a frame presented by then has come together, and the
/// frames ticks recorded were presented. For a test.
pub(super) fn settle_lanes_for_testing() {
    let settle_paint = || {
        if !crate::painting::recording_slot::recording_is_held_for_testing() {
            crate::paint_stage::paint_thread().run(|| ());
        }
    };
    settle_paint();
    super::wait_for_render_side();
    settle_paint();
}

/// Writes the color the box of `element` showed in the last frame a tick of a lane of `host`'s document presented to
/// `color`, as `0xAARRGGBB`, or that of its pseudo-element `generated_for` names where that is not 0, and answers whether
/// a tick restyled the box in it. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_presented_color(
    host: &DocumentHost,
    element: u32,
    generated_for: u8,
    color: &mut u32,
) -> bool {
    super::wait_for_render_side();
    let Some(presented) =
        StyleNodeID::from_raw(element).and_then(|element| host.clock_ticks().presented_color(element, generated_for))
    else {
        return false;
    };
    *color = presented;
    true
}

/// Whether the mouse event with the input event id `input_event_id` is older than the newest pointer move `host`'s
/// document knows of, and notes the id of one that is not, which the host handles: an older event moves neither the
/// hover nor the pointer.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_mouse_event_is_outdated(host: &DocumentHost, input_event_id: u64) -> bool {
    let outdated = host.mouse_event_is_outdated(input_event_id);
    if outdated && hover::logs_hover() {
        ak::warnln!(
            "{} hover lane: mouse event {input_event_id} is older than the newest pointer move",
            hover::log_time()
        );
    }
    outdated
}

/// Writes the properties compositor animations drove on the box of `element` in the last frame a tick of a lane of
/// `host`'s document presented to `properties`, one bit each in the order of `FfiVisualAnimationTargetKind`, and answers
/// whether the frame showed the box's border box. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_presented_compositor_animation_properties(
    host: &DocumentHost,
    element: u32,
    properties: &mut u32,
) -> bool {
    super::wait_for_render_side();
    let Some(presented) = StyleNodeID::from_raw(element)
        .and_then(|element| host.clock_ticks().presented_compositor_animation_properties(element))
    else {
        return false;
    };
    *properties = presented;
    true
}

/// Calls `push` with `context` for every node the selection highlights, in the state the host paints, or where
/// `presented`, in the fork the lane of `host`'s document shows, if it has one: the node's style node, its selection
/// state, where the selection starts and ends, and the background and text colors of its `::selection` styles. For a
/// test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_selection_for_testing(
    host: &DocumentHost,
    presented: bool,
    context: *mut std::ffi::c_void,
    push: extern "C" fn(*mut std::ffi::c_void, u32, u8, usize, usize, u32, u32),
) {
    let document = host.clock_ticks().document;
    let rows = super::on_render_side(0, move || {
        presented
            .then(|| lane::selection_shown_for_testing(document))
            .flatten()
            .unwrap_or_else(|| super::owner::with_state(document, None, |state| selection::rows_for_testing(state)))
    });
    for (node, state, start, end, background, text) in rows {
        push(context, node, state, start, end, background, text);
    }
}

/// Writes the opacity the effect nodes of the box of `element` gave it in the last frame a tick of a lane of `host`'s
/// document presented to `opacity`, and answers whether the frame showed the box's border box. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_presented_opacity(host: &DocumentHost, element: u32, opacity: &mut f32) -> bool {
    super::wait_for_render_side();
    let Some(presented) =
        StyleNodeID::from_raw(element).and_then(|element| host.clock_ticks().presented_opacity(element))
    else {
        return false;
    };
    *opacity = presented;
    true
}

/// Writes the scroll position of `element` the last frame a tick presented was recorded with to `offset`, in CSS
/// pixels, and answers whether that frame had a scroll node for the element. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_presented_scroll_offset(
    host: &DocumentHost,
    element: u32,
    offset: &mut FfiCssPixelPoint,
) -> bool {
    super::wait_for_render_side();
    let Some(presented) =
        StyleNodeID::from_raw(element).and_then(|element| host.clock_ticks().presented_scroll_offset(element))
    else {
        return false;
    };
    *offset = presented.into();
    true
}

/// Writes the border box of `element` in the last frame a tick of a lane of `host`'s document presented to `rect`, and
/// answers whether a tick presented one. For a test.
#[unsafe(no_mangle)]
pub extern "C" fn document_host_presented_border_box(
    host: &DocumentHost,
    element: u32,
    rect: &mut FfiCssPixelRect,
) -> bool {
    super::wait_for_render_side();
    let Some(presented) =
        StyleNodeID::from_raw(element).and_then(|element| host.clock_ticks().presented_border_box(element))
    else {
        return false;
    };
    *rect = presented.into();
    true
}
