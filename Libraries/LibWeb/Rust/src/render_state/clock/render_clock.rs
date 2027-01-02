/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The render clock: a thread of its own that asks the compositor for display ticks for the contexts that are armed,
//! and hands each tick it is delivered to what the context was armed with, without passing through the main thread.
//! There is one per process. A compositor reconnect swaps its channel, not its thread.

use super::hover::{PendingPointer, PointerAnswer};
use super::{ClockTicks, FfiScrollOffset};
use crate::render_state::DocumentHost;
use crate::stage_thread::StageThread;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::{Web_AsyncScrollNodeKind, Web_CompositorScrollOffset};
use libcompositing_rust::ipc_types::{render_clock_client, render_clock_server};
use libgfx_rust::FloatPoint;
use libipc_rust::connection::CallId;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi};
use libipc_rust::{Connection, DispatcherSlot, Endpoint, Misbehavior};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

thread_local! {
    /// The clock, which only its own thread reaches.
    static CLOCK: RefCell<RenderClock> = RefCell::default();
}

/// Whether a test ticks the lanes by hand, whose pointer moves then arm no context.
static IS_TICKED_BY_HAND: AtomicBool = AtomicBool::new(false);

fn is_ticked_by_hand() -> bool {
    IS_TICKED_BY_HAND.load(Ordering::SeqCst)
}

fn clock_thread() -> &'static StageThread {
    static CLOCK_THREAD: OnceLock<StageThread> = OnceLock::new();
    CLOCK_THREAD.get_or_init(|| StageThread::spawn("RenderClock", || {}))
}

fn post_to_clock(job: impl FnOnce(&mut RenderClock) + Send + 'static) {
    clock_thread().post(|| CLOCK.with_borrow_mut(job));
}

/// As above, but a test that ticks by hand waits for the job, and then finds what it did.
fn hand_to_clock(job: impl FnOnce(&mut RenderClock) + Send + 'static) {
    if is_ticked_by_hand() {
        clock_thread().run(|| CLOCK.with_borrow_mut(job));
    } else {
        post_to_clock(job);
    }
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_dedicated_worker_thread_link_ref(link: *mut c_void);
    fn web_dedicated_worker_thread_link_unref(link: *mut c_void);
    fn web_dedicated_worker_thread_link_heard_of_display_tick(link: *mut c_void, ticked: bool);
}

/// A reference to the `Web::HTML::DedicatedWorkerThreadLink` of a worker.
#[derive(PartialEq, Eq)]
struct WorkerLink(NonNull<c_void>);

// SAFETY: Any thread may hold a reference to a link, and the clock's thread is the one that tells it of ticks.
unsafe impl Send for WorkerLink {}

// SAFETY (of every call below): The value owns a reference to the link.
impl WorkerLink {
    /// # Safety
    ///
    /// `link` must be live.
    unsafe fn retain(link: NonNull<c_void>) -> Self {
        unsafe { web_dedicated_worker_thread_link_ref(link.as_ptr()) };
        Self(link)
    }

    fn hear_of_display_tick(self, ticked: bool) {
        unsafe { web_dedicated_worker_thread_link_heard_of_display_tick(self.0.as_ptr(), ticked) };
    }
}

impl Drop for WorkerLink {
    fn drop(&mut self) {
        unsafe { web_dedicated_worker_thread_link_unref(self.0.as_ptr()) };
    }
}

struct WaitingWorkers {
    links: Vec<WorkerLink>,
    request: CallId,
}

struct Channel {
    connection: Arc<Connection<render_clock_client::Endpoint, render_clock_server::Endpoint>>,
    dispatcher: Rc<DispatcherSlot<render_clock_client::Endpoint, render_clock_server::Endpoint>>,
}

struct ArmedContext {
    maximum_frames_per_second: f64,
    ticks: Arc<ClockTicks>,
}

struct PointerLane {
    maximum_frames_per_second: f64,
    ticks: Arc<ClockTicks>,
}

#[derive(Default)]
struct RenderClock {
    channel: Option<Channel>,
    armed_contexts: HashMap<CompositorContextId, ArmedContext>,
    pointer_lanes: HashMap<CompositorContextId, PointerLane>,
    workers_waiting_for_display_tick: HashMap<CompositorContextId, WaitingWorkers>,
}

impl RenderClock {
    fn arm_lane(
        &mut self,
        context_id: CompositorContextId,
        maximum_frames_per_second: f64,
        ticks: Arc<ClockTicks>,
        tick_now_at: Option<i64>,
    ) {
        // Another document of the context hears of the pointer no more, and a tick armed for it would hand its ticks to
        // this one's.
        if self
            .pointer_lanes
            .get(&context_id)
            .is_some_and(|lane| !Arc::ptr_eq(&lane.ticks, &ticks))
        {
            self.armed_contexts.remove(&context_id);
        }
        // The display ticks of an armed context drive its ticks at their rate, however many tasks begin meanwhile.
        if let Some(tick_now_at) = tick_now_at
            && !self.armed_contexts.contains_key(&context_id)
        {
            let _ = ticks.tick(tick_now_at, &[]);
            self.armed_contexts.insert(
                context_id,
                ArmedContext {
                    maximum_frames_per_second,
                    ticks: Arc::clone(&ticks),
                },
            );
            self.request_clock_tick(context_id, maximum_frames_per_second);
        }
        self.pointer_lanes.insert(
            context_id,
            PointerLane {
                maximum_frames_per_second,
                ticks,
            },
        );
    }

    fn forget_context(&mut self, context_id: CompositorContextId) {
        self.armed_contexts.remove(&context_id);
        self.pointer_lanes.remove(&context_id);
        if let Some(workers) = self.workers_waiting_for_display_tick.remove(&context_id) {
            self.cancel_request(workers.request);
            for link in workers.links {
                link.hear_of_display_tick(false);
            }
        }
    }

    fn cancel_request(&self, request: CallId) {
        if let Some(channel) = &self.channel {
            channel.connection.cancel_call(request);
        }
    }

    fn wait_for_display_tick(&mut self, context_id: CompositorContextId, link: WorkerLink) {
        if let Some(workers) = self.workers_waiting_for_display_tick.get_mut(&context_id) {
            workers.links.push(link);
            return;
        }
        let request = render_clock_server::messages::RequestWorkerDisplayTick { context_id };
        let request = self.channel.as_ref().and_then(|channel| {
            let on_tick = move |tick: Result<_, _>| end_wait_for_display_tick(context_id, tick.is_ok());
            channel.connection.call(request, on_tick).ok()
        });
        match request {
            Some(request) => {
                let links = vec![link];
                self.workers_waiting_for_display_tick
                    .insert(context_id, WaitingWorkers { links, request });
            }
            None => link.hear_of_display_tick(false),
        }
    }

    fn stop_waiting_for_display_tick(&mut self, link: &WorkerLink) {
        let mut waiting = std::mem::take(&mut self.workers_waiting_for_display_tick);
        waiting.retain(|_, workers| {
            workers.links.retain(|waiting_link| waiting_link != link);
            if workers.links.is_empty() {
                self.cancel_request(workers.request);
            }
            !workers.links.is_empty()
        });
        self.workers_waiting_for_display_tick = waiting;
    }

    fn pointer_moved(&mut self, context_id: CompositorContextId, pointer: PendingPointer) {
        let Some(lane) = self.pointer_lanes.get(&context_id) else {
            return;
        };
        let answer = lane.ticks.pointer_moved(pointer);
        self.arm_lane_for_pointer_answer(context_id, answer);
    }

    fn pointer_rests_on_moving_content(&mut self, context_id: CompositorContextId) {
        let Some(lane) = self.pointer_lanes.get(&context_id) else {
            return;
        };
        let answer = lane.ticks.pointer_rests_on_moving_content();
        self.arm_lane_for_pointer_answer(context_id, answer);
    }

    fn arm_lane_for_pointer_answer(&mut self, context_id: CompositorContextId, answer: PointerAnswer) {
        match answer {
            PointerAnswer::Moves => return,
            PointerAnswer::Ticks => {}
        }
        // A test ticks the lanes by hand.
        if is_ticked_by_hand() {
            return;
        }
        // A context armed for ticks already asked for the next one.
        if self.armed_contexts.contains_key(&context_id) {
            return;
        }
        let Some(lane) = self.pointer_lanes.get(&context_id) else {
            return;
        };
        let maximum_frames_per_second = lane.maximum_frames_per_second;
        self.armed_contexts.insert(
            context_id,
            ArmedContext {
                maximum_frames_per_second,
                ticks: Arc::clone(&lane.ticks),
            },
        );
        self.request_clock_tick(context_id, maximum_frames_per_second);
    }

    fn request_clock_tick(&self, context_id: CompositorContextId, maximum_frames_per_second: f64) {
        if let Some(channel) = &self.channel {
            let _ = channel
                .connection
                .post(render_clock_server::messages::RequestClockTick {
                    context_id,
                    maximum_frames_per_second,
                });
        }
    }

    fn display_list_coverage_runs_out(
        &self,
        context_id: CompositorContextId,
        scroll_offsets: &[Web_CompositorScrollOffset],
    ) {
        if is_ticked_by_hand() {
            return;
        }
        let Some(lane) = self.pointer_lanes.get(&context_id) else {
            return;
        };
        lane.ticks.display_list_coverage_runs_out(scrollers_of(scroll_offsets));
    }

    fn clock_tick(
        &mut self,
        context_id: CompositorContextId,
        frame_time_nanoseconds: i64,
        scroll_offsets: &[Web_CompositorScrollOffset],
    ) {
        // A tick for a context disarmed after its request went out, or armed on an earlier channel.
        let Some(armed_context) = self.armed_contexts.get(&context_id) else {
            return;
        };

        let scrollers = scrollers_of(scroll_offsets);

        // Handing a tick on only queues it, so the next request goes out right after: however long this tick takes,
        // the next one is already on its way, and the Compositor's pacing is the only limit on the rate.
        if !armed_context.ticks.tick(frame_time_nanoseconds, &scrollers) {
            self.armed_contexts.remove(&context_id);
            return;
        }
        let maximum_frames_per_second = armed_context.maximum_frames_per_second;
        self.request_clock_tick(context_id, maximum_frames_per_second);
    }
}

/// Where the compositor scrolled the scroll nodes of elements and documents' viewports to, by the unique id of the node.
fn scrollers_of(scroll_offsets: &[Web_CompositorScrollOffset]) -> Vec<FfiScrollOffset> {
    scroll_offsets
        .iter()
        .filter(|scroll_offset| scroll_offset.scroll_node.kind != Web_AsyncScrollNodeKind::PseudoElement)
        .map(|scroll_offset| FfiScrollOffset {
            scroller: scroll_offset.scroll_node.node_id.0,
            x: scroll_offset.offset.x.to_double(),
            y: scroll_offset.offset.y.to_double(),
        })
        .collect()
}

/// Takes up a channel to the compositor, in place of the previous one and with nothing armed: the contexts armed on
/// that were armed for a compositor that is gone.
fn replace_channel(end: <render_clock_client::Endpoint as Endpoint>::End, registration: u64) -> io::Result<()> {
    drop_channel();
    let (connection, dispatcher) = DispatcherSlot::take_up(end, || clock_thread().post(dispatch_arrived_messages))?;
    if registration != 0 {
        let _ = connection.post(render_clock_server::messages::AfterContextRegistration { registration });
    }
    let dispatcher = Rc::new(dispatcher);
    CLOCK.with_borrow_mut(|clock| clock.channel = Some(Channel { connection, dispatcher }));
    Ok(())
}

fn drop_channel() {
    let RenderClock {
        channel,
        workers_waiting_for_display_tick,
        ..
    } = CLOCK.take();
    for link in workers_waiting_for_display_tick
        .into_values()
        .flat_map(|workers| workers.links)
    {
        link.hear_of_display_tick(false);
    }
    if let Some(channel) = channel {
        channel.dispatcher.close();
    }
}

fn dispatch_arrived_messages() {
    let dispatcher = CLOCK.with_borrow(|clock| clock.channel.as_ref().map(|channel| Rc::clone(&channel.dispatcher)));
    if let Some(dispatcher) = dispatcher {
        dispatcher.dispatch_arrived(&mut MessagesFromCompositor);
    }
}

fn end_wait_for_display_tick(context_id: CompositorContextId, ticked: bool) {
    let workers = CLOCK.with_borrow_mut(|clock| clock.workers_waiting_for_display_tick.remove(&context_id));
    for link in workers.into_iter().flat_map(|workers| workers.links) {
        link.hear_of_display_tick(ticked);
    }
}

struct MessagesFromCompositor;

impl render_clock_client::Handler for MessagesFromCompositor {
    fn clock_tick(&mut self, tick: render_clock_client::messages::ClockTick) -> Result<(), Misbehavior> {
        CLOCK.with_borrow_mut(|clock| {
            clock.clock_tick(tick.context_id, tick.frame_time_nanoseconds, &tick.scroll_offsets);
        });
        Ok(())
    }

    fn pointer_moved(&mut self, moved: render_clock_client::messages::PointerMoved) -> Result<(), Misbehavior> {
        let pointer = PendingPointer {
            position: Some(FloatPoint {
                x: moved.position.x as f32,
                y: moved.position.y as f32,
            }),
            buttons: moved.buttons,
            scrolled_since_frame: moved.scrolled_since_frame,
            input_event_id: moved.input_event_id,
        };
        CLOCK.with_borrow_mut(|clock| clock.pointer_moved(moved.context_id, pointer));
        Ok(())
    }

    fn pointer_left(&mut self, left: render_clock_client::messages::PointerLeft) -> Result<(), Misbehavior> {
        let pointer = PendingPointer {
            position: None,
            buttons: 0,
            scrolled_since_frame: false,
            input_event_id: left.input_event_id,
        };
        CLOCK.with_borrow_mut(|clock| clock.pointer_moved(left.context_id, pointer));
        Ok(())
    }

    fn pointer_rests_on_moving_content(
        &mut self,
        rests: render_clock_client::messages::PointerRestsOnMovingContent,
    ) -> Result<(), Misbehavior> {
        CLOCK.with_borrow_mut(|clock| clock.pointer_rests_on_moving_content(rests.context_id));
        Ok(())
    }

    fn display_list_coverage_runs_out(
        &mut self,
        runs_out: render_clock_client::messages::DisplayListCoverageRunsOut,
    ) -> Result<(), Misbehavior> {
        CLOCK.with_borrow(|clock| clock.display_list_coverage_runs_out(runs_out.context_id, &runs_out.scroll_offsets));
        Ok(())
    }

    /// The main thread learns that the compositor went away on its own connection.
    fn peer_disconnected(&mut self) {
        drop_channel();
    }
}

/// Hands the ticks that hear of the pointer moves over the context a move, as the compositor hands them those over a
/// page's context, from the lane of the document around a same-process iframe's. Any thread may call it, and it ignores
/// a context that has no lane.
pub(super) fn hand_pointer_move(context_id: CompositorContextId, pointer: PendingPointer) {
    hand_to_clock(move |clock| clock.pointer_moved(context_id, pointer));
}

#[unsafe(no_mangle)]
pub extern "C" fn render_clock_after_context_registration(registration: u64) {
    post_to_clock(move |clock| {
        if let Some(channel) = &clock.channel {
            let _ = channel
                .connection
                .post(render_clock_server::messages::AfterContextRegistration { registration });
        }
    });
}

/// Takes up a channel to the compositor, and waits until it exists.
///
/// # Safety
///
/// `end` must be the end of a render clock channel, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_clock_attach(end: FfiTransportHandle, registration: u64) {
    // SAFETY: Guaranteed by the caller.
    let end = unsafe { transport_handle_from_ffi(end) };
    if let Err(error) = clock_thread().run(|| replace_channel(end.into(), registration)) {
        ak::dbgln!("Failed to attach the render clock to the compositor: {error}");
    }
}

/// Hands the pointer moves over the context to the ticks of `host`'s document from now on, until another document's
/// take their place or the channel is lost, and arms the context for them where they ask for it. With `tick_now_at`,
/// ticks them at once at that frame time, where no display tick drives them already. A context is armed until it
/// declines a tick or the channel is lost. A tick that arrives for a context that is not armed is dropped.
#[unsafe(no_mangle)]
pub extern "C" fn render_clock_arm_lane(
    host: &DocumentHost,
    context_id: u64,
    maximum_frames_per_second: f64,
    tick_now_at: Option<&i64>,
) {
    assert!(maximum_frames_per_second.is_finite() && maximum_frames_per_second > 0.0);
    let ticks = Arc::clone(host.clock_ticks());
    let context_id = CompositorContextId(context_id);
    let tick_now_at = tick_now_at.copied();
    hand_to_clock(move |clock| clock.arm_lane(context_id, maximum_frames_per_second, ticks, tick_now_at));
}

/// Disarms the context, which is destroyed, and lets go of the ticks its pointer moves went to.
#[unsafe(no_mangle)]
pub extern "C" fn render_clock_forget_context(context_id: u64) {
    post_to_clock(move |clock| clock.forget_context(CompositorContextId(context_id)));
}

/// The link hears of the context's next display tick, or of a refusal where none can come.
///
/// # Safety
///
/// `link` must be a live `Web::HTML::DedicatedWorkerThreadLink`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_clock_wait_for_display_tick(context_id: u64, link: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let link = unsafe { WorkerLink::retain(link) };
    post_to_clock(move |clock| clock.wait_for_display_tick(CompositorContextId(context_id), link));
}

/// # Safety
///
/// `link` must be a live `Web::HTML::DedicatedWorkerThreadLink`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_clock_stop_waiting_for_display_tick(link: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let link = unsafe { WorkerLink::retain(link) };
    post_to_clock(move |clock| clock.stop_waiting_for_display_tick(&link));
}

/// Has a test tick the lanes by hand from now on, or no longer.
#[unsafe(no_mangle)]
pub extern "C" fn render_clock_set_ticked_by_hand_for_testing(is_ticked_by_hand: bool) {
    IS_TICKED_BY_HAND.store(is_ticked_by_hand, Ordering::SeqCst);
}

#[unsafe(no_mangle)]
pub extern "C" fn render_clock_is_ticked_by_hand_for_testing() -> bool {
    is_ticked_by_hand()
}

/// Disarms every context, whose ticks a test injects itself from now on. No display tick reaches them after this
/// returns.
#[unsafe(no_mangle)]
pub extern "C" fn render_clock_disarm_all_for_testing() {
    clock_thread().run(|| CLOCK.with_borrow_mut(|clock| clock.armed_contexts.clear()));
}
