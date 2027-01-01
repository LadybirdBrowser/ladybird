/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The video sinks of WebContent processes, each on the edge of a video presentation channel: when they are updated,
//! which contexts present their new frames, and what their processes hear of them.

use super::CompositorCore;
use crate::context_state::ContextState;
use crate::host::{Timer, WebContentClientId};
use crate::video_frame_holds::VideoFrameHolds;
use crate::video_presentation::{EffectReceiver, HostedClient};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{CompositorContextId, VideoSinkHandle};
use libcompositing_rust::ipc_types::Compositing_ScreenshotRequestId as ScreenshotRequestId;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::BringVideoSinkUpToDateResponse;
use libcompositing_rust::scrolling::DisplayList;
use libcompositing_rust::video_frame_presentation_page::VideoFramePresentationPage;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::transport::Transport;
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_presentation::video_presentation_client_connection::{
    VideoPresentationClientEffect, VideoPresentationSink, VideoPresentationSinkEffect,
};
use libmedia_rust::video_sink_handle::VideoSinkHandle as MediaVideoSinkHandle;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
struct VideoSinkState {
    /// Unset until the edge of the sink is ready.
    sink: Option<VideoPresentationSink>,
    /// What the sink on the edge before this one showed last. It stays shown until this one has found its own frame.
    frame_of_previous_edge: Option<Arc<VideoFrame>>,
    requires_updates: bool,
    was_ticking: bool,
    /// A client waits for one request at a time, so the request it waits for is the last one it made.
    up_to_date_reply: Option<libipc_rust::Reply<BringVideoSinkUpToDateResponse>>,
}

impl VideoSinkState {
    fn current_frame(&self) -> Option<Arc<VideoFrame>> {
        let frame = self.sink.as_ref()?.current_frame();
        frame.or_else(|| self.frame_of_previous_edge.clone())
    }

    fn replace_sink(&mut self, sink: VideoPresentationSink) {
        self.frame_of_previous_edge = self.current_frame();
        self.sink = Some(sink);
    }

    fn sink_has_been_updated(&mut self) {
        if let Some(sink) = &self.sink
            && (!sink.is_seeking() || sink.current_frame().is_some())
        {
            self.frame_of_previous_edge = None;
        }
    }

    fn frame_is_up_to_date(&self) -> bool {
        self.sink
            .as_ref()
            .is_some_and(VideoPresentationSink::frame_is_up_to_date)
    }
}

#[derive(Default)]
struct VideoSinksOfClient {
    channel: Option<Rc<HostedClient>>,
    states: HashMap<VideoSinkHandle, VideoSinkState>,
    holds: VideoFrameHolds,
}

impl VideoSinksOfClient {
    fn create_edge(&self, handle: VideoSinkHandle) {
        if let Some(channel) = &self.channel
            && let Err(error) = channel.create_edge(MediaVideoSinkHandle::new(handle.0))
        {
            ak::dbgln!("Compositor: Not showing video sink {}: {}", handle.0, error);
        }
    }
}

pub(super) type VideoSinkOfClient = (WebContentClientId, VideoSinkHandle);

#[derive(Default)]
pub struct VideoSinks {
    clients: RefCell<HashMap<WebContentClientId, VideoSinksOfClient>>,
    /// Each edge gets a sender ID that is unique in the process, which tells the surfaces of its frames apart.
    last_sender_id: Arc<AtomicU64>,
    update_of_unpainted_sinks_is_scheduled: Cell<bool>,
}

impl VideoSinks {
    fn sink(&self, client: WebContentClientId, handle: VideoSinkHandle) -> Option<VideoPresentationSink> {
        self.clients.borrow().get(&client)?.states.get(&handle)?.sink.clone()
    }

    pub fn current_frame(&self, client: WebContentClientId, handle: VideoSinkHandle) -> Option<Arc<VideoFrame>> {
        self.clients.borrow().get(&client)?.states.get(&handle)?.current_frame()
    }

    pub fn register_copy(&self, client: WebContentClientId, frame: Arc<VideoFrame>) -> Option<u64> {
        self.clients
            .borrow_mut()
            .entry(client)
            .or_default()
            .holds
            .register_copy(frame)
    }

    pub fn held_frame(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        generation: u64,
    ) -> Option<Arc<VideoFrame>> {
        self.clients.borrow().get(&client)?.holds.held_frame(handle, generation)
    }
}

impl CompositorCore {
    /// The channel can arrive after the client added its sinks, and replaces the one their edges were on.
    pub fn connect_video_presentation(
        &self,
        client: WebContentClientId,
        transport: Transport,
        effect_receiver: EffectReceiver,
    ) {
        let last_sender_id = self.video_sinks.last_sender_id.clone();
        let channel = HostedClient::create(
            &CoreEventLoop::current(),
            transport,
            Box::new(move || last_sender_id.fetch_add(1, Ordering::Relaxed) + 1),
            effect_receiver,
        );
        let mut clients = self.video_sinks.clients.borrow_mut();
        let sinks = clients.entry(client).or_default();
        sinks.channel = Some(channel);
        for &handle in sinks.states.keys() {
            sinks.create_edge(handle);
        }
    }

    pub fn add_video_sink(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        presentation_page: VideoFramePresentationPage,
    ) {
        let mut clients = self.video_sinks.clients.borrow_mut();
        let sinks = clients.entry(client).or_default();
        sinks.holds.add_sink(handle, presentation_page);
        if let Entry::Vacant(entry) = sinks.states.entry(handle) {
            entry.insert(VideoSinkState::default());
            sinks.create_edge(handle);
        }
    }

    pub fn remove_video_sink(&self, client: WebContentClientId, handle: VideoSinkHandle) {
        self.raster.forget_canvas_2d_image_of_video_sink(client, handle);
        let removed_state = {
            let mut clients = self.video_sinks.clients.borrow_mut();
            let Some(sinks) = clients.get_mut(&client) else {
                return;
            };
            sinks.holds.remove_sink(handle);
            if let Some(channel) = &sinks.channel {
                channel.release_edge(MediaVideoSinkHandle::new(handle.0));
            }
            sinks.states.remove(&handle)
        };
        // The client gave up on the sink, so it isn't waiting for it either.
        if let Some(reply) = removed_state.and_then(|state| state.up_to_date_reply) {
            reply.send(BringVideoSinkUpToDateResponse {});
        }
        self.check_waiting_screenshots_soon();
    }

    pub fn forget_video_sinks_of_client(&self, client: WebContentClientId) {
        self.video_sinks.clients.borrow_mut().remove(&client);
    }

    /// Answers whether the client had such a hold.
    #[must_use]
    pub fn release_video_frame_hold(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        generation: u64,
    ) -> bool {
        if handle == libcompositing_rust::video_frame_hold::COPIED_FRAME_SINK {
            self.raster.forget_canvas_2d_image_of_video_sink(client, handle);
        }
        self.video_sinks
            .clients
            .borrow_mut()
            .get_mut(&client)
            .is_some_and(|sinks| sinks.holds.release_hold(handle, generation))
    }

    pub fn bring_video_sink_up_to_date(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        reply: libipc_rust::Reply<BringVideoSinkUpToDateResponse>,
    ) {
        let mut clients = self.video_sinks.clients.borrow_mut();
        if let Some(state) = clients.get_mut(&client).and_then(|sinks| sinks.states.get_mut(&handle))
            && !state.frame_is_up_to_date()
        {
            state.up_to_date_reply = Some(reply);
            return;
        }
        reply.send(BringVideoSinkUpToDateResponse {});
    }

    /// The channel hands over the effects of what it did on a turn of the event loop of its own.
    pub fn apply_video_presentation_effect(
        &self,
        client: WebContentClientId,
        effect: VideoPresentationClientEffect,
        now: MonotonicTime,
    ) {
        let _entered = self.enter();

        match effect {
            VideoPresentationClientEffect::SinkReady { handle, sink } => {
                self.video_sink_is_ready(client, VideoSinkHandle(handle.value()), sink, now);
            }
            VideoPresentationClientEffect::Sink { handle, effect } => {
                self.apply_video_sink_effect(client, VideoSinkHandle(handle.value()), effect, now);
            }
        }
        self.finish_entry(now);
    }

    fn video_sink_is_ready(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        sink: VideoPresentationSink,
        now: MonotonicTime,
    ) {
        {
            let mut clients = self.video_sinks.clients.borrow_mut();
            let Some(state) = clients.get_mut(&client).and_then(|sinks| sinks.states.get_mut(&handle)) else {
                return;
            };
            state.replace_sink(sink);
        }
        self.present_contexts_drawing_video_sink(client, handle, now);
        self.schedule_update_of_unpainted_video_sinks_if_needed();
        self.publish_video_sink_freshness(client, handle);
    }

    fn apply_video_sink_effect(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        effect: VideoPresentationSinkEffect,
        now: MonotonicTime,
    ) {
        let Some(sink) = self.video_sinks.sink(client, handle) else {
            return;
        };
        match effect {
            VideoPresentationSinkEffect::PresentNeeded => {
                if let Some(VideoSinksOfClient { states, holds, .. }) =
                    self.video_sinks.clients.borrow_mut().get_mut(&client)
                    && let Some(state) = states.get_mut(&handle)
                {
                    state.sink_has_been_updated();
                    holds.present_frame(handle, state.current_frame(), sink.take_frame_counts(), now);
                }
                self.present_contexts_drawing_video_sink(client, handle, now);
                self.schedule_update_of_unpainted_video_sinks_if_needed();
            }
            VideoPresentationSinkEffect::FreshnessChanged => {
                let is_ticking = sink.is_ticking();
                if self.note_whether_video_sink_is_ticking(client, handle, is_ticking) {
                    if is_ticking {
                        self.present_contexts_drawing_video_sink(client, handle, now);
                    }
                    self.schedule_update_of_unpainted_video_sinks_if_needed();
                }
            }
        }
        self.publish_video_sink_freshness(client, handle);
    }

    /// Answers whether that changed.
    fn note_whether_video_sink_is_ticking(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        is_ticking: bool,
    ) -> bool {
        self.video_sinks
            .clients
            .borrow_mut()
            .get_mut(&client)
            .and_then(|sinks| sinks.states.get_mut(&handle))
            .is_some_and(|state| std::mem::replace(&mut state.was_ticking, is_ticking) != is_ticking)
    }

    fn publish_video_sink_freshness(&self, client: WebContentClientId, handle: VideoSinkHandle) {
        // Whatever changed the sink's frame may also have finished a screenshot's wait for it.
        self.check_waiting_screenshots_soon();

        let reply = {
            let mut clients = self.video_sinks.clients.borrow_mut();
            let Some(VideoSinksOfClient { states, holds, .. }) = clients.get_mut(&client) else {
                return;
            };
            let Some(state) = states.get_mut(&handle) else {
                return;
            };
            let frame_is_up_to_date = state.frame_is_up_to_date();
            holds.set_frame_is_up_to_date(handle, frame_is_up_to_date);
            state.up_to_date_reply.take_if(|_| frame_is_up_to_date)
        };
        if let Some(reply) = reply {
            reply.send(BringVideoSinkUpToDateResponse {});
        }
    }

    /// Whether the context draws the sink in its scene, or in the list painted last, which it can still present.
    fn context_draws_video_sink(
        &self,
        context_id: CompositorContextId,
        context: &RefCell<ContextState>,
        handle: VideoSinkHandle,
    ) -> bool {
        let list_draws_sink = |list: &DisplayList| {
            list.storage()
                .summary()
                .video_sink_handles
                .binary_search(&handle.0)
                .is_ok()
        };
        let Some(scene_list) = context.borrow().display_list() else {
            return false;
        };
        list_draws_sink(&scene_list)
            || self.presenting_of(context_id).is_some_and(|presenting| {
                presenting
                    .borrow()
                    .previous_display_list(&scene_list)
                    .is_some_and(|list| list_draws_sink(list))
            })
    }

    fn some_context_draws_video_sink(&self, client: WebContentClientId, handle: VideoSinkHandle) -> bool {
        self.contexts_of_client(client)
            .any(|(context_id, context)| self.context_draws_video_sink(context_id, context, handle))
    }

    fn present_contexts_drawing_video_sink(
        &self,
        client: WebContentClientId,
        handle: VideoSinkHandle,
        now: MonotonicTime,
    ) {
        for (context_id, context) in self.contexts_of_client(client) {
            if self.context_draws_video_sink(context_id, context, handle) {
                self.present_changed_live_content(context_id, now);
            }
        }
    }

    /// Answers whether a sink that no context paints still requires updates.
    pub(super) fn update_video_sinks(&self, now: MonotonicTime) -> bool {
        // The sinks are updated outside the borrow, as their effects go through the same states.
        let sinks: Vec<_> = self
            .video_sinks
            .clients
            .borrow()
            .iter()
            .flat_map(|(&client, sinks)| {
                let states = sinks.states.iter();
                states.filter_map(move |(&handle, state)| Some((client, handle, state.sink.clone()?)))
            })
            .collect();
        let mut some_unpainted_sink_requires_updates = false;
        for (client, handle, sink) in sinks {
            let is_painted = self.some_context_draws_video_sink(client, handle);
            // The sink's owner decides on ticking, and the sink hears of it across its edge.
            let requires_updates = sink.is_ticking() && {
                let result = sink.update(now);
                for effect in result.effects {
                    self.apply_video_sink_effect(client, handle, effect, now);
                }
                result.may_require_updates
            };
            if let Some(sinks) = self.video_sinks.clients.borrow_mut().get_mut(&client) {
                if let Some(state) = sinks.states.get_mut(&handle) {
                    state.requires_updates = requires_updates;
                }
                sinks.holds.add_frame_counts(handle, sink.take_frame_counts());
            }
            self.publish_video_sink_freshness(client, handle);
            some_unpainted_sink_requires_updates |= requires_updates && !is_painted;
        }
        some_unpainted_sink_requires_updates
    }

    pub(super) fn video_sinks_of_context_require_updates(&self, context_id: CompositorContextId) -> bool {
        let Some(context) = self.context_if_present(context_id) else {
            return false;
        };
        let client = context.borrow().web_content_client_id();
        let clients = self.video_sinks.clients.borrow();
        clients.get(&client).is_some_and(|sinks| {
            sinks.states.iter().any(|(&handle, state)| {
                state.requires_updates && self.context_draws_video_sink(context_id, context, handle)
            })
        })
    }

    /// The display ticks of the contexts that paint a sink update it. A ticking sink that no context paints is updated
    /// by a timer.
    pub(super) fn schedule_update_of_unpainted_video_sinks_if_needed(&self) {
        if self.video_sinks.update_of_unpainted_sinks_is_scheduled.get() {
            return;
        }
        let some_unpainted_sink_is_ticking = self.video_sinks.clients.borrow().iter().any(|(&client, sinks)| {
            sinks.states.iter().any(|(&handle, state)| {
                state.sink.as_ref().is_some_and(VideoPresentationSink::is_ticking)
                    && !self.some_context_draws_video_sink(client, handle)
            })
        });
        if some_unpainted_sink_is_ticking {
            self.schedule_update_of_unpainted_video_sinks();
        }
    }

    fn schedule_update_of_unpainted_video_sinks(&self) {
        self.video_sinks.update_of_unpainted_sinks_is_scheduled.set(true);
        let interval = Duration::from_milliseconds((1000.0 / self.maximum_display_refresh_rate()).max(1.0) as i64);
        self.host.schedule(Timer::UnpaintedVideoSinksAreDueForUpdate, interval);
    }

    pub(super) fn unpainted_video_sinks_are_due_for_update(&self, now: MonotonicTime) {
        self.video_sinks.update_of_unpainted_sinks_is_scheduled.set(false);
        if self.update_video_sinks(now) {
            self.schedule_update_of_unpainted_video_sinks();
        }
    }

    /// Has the video sinks that a screenshot of the context draws catch up to their clocks, ticking or not, and answers
    /// whether all of them have. The sinks are those that the context and the contexts nested in it draw now, which can
    /// change while the screenshot waits.
    pub(super) fn catch_up_video_sinks_for_screenshot(
        &self,
        request_id: ScreenshotRequestId,
        context_id: CompositorContextId,
        now: MonotonicTime,
    ) -> bool {
        let mut drawn_sinks: HashMap<VideoSinkOfClient, VideoPresentationSink> = HashMap::new();
        for (&id, context) in &self.contexts {
            if id != context_id && !self.is_nested_in(context_id, context) {
                continue;
            }
            let context = context.borrow();
            let client = context.web_content_client_id();
            let Some(list) = context.display_list() else {
                continue;
            };
            for &handle in &list.storage().summary().video_sink_handles {
                let handle = VideoSinkHandle(handle);
                // A sink without an edge has no frame to catch up.
                if let Some(sink) = self.video_sinks.sink(client, handle) {
                    drawn_sinks.insert((client, handle), sink);
                }
            }
        }
        for (&(client, handle), sink) in &drawn_sinks {
            // A sink found before its ticking was decided is caught up once it can be.
            let is_caught_up_now =
                sink.ticking_is_decided() && self.sink_is_first_caught_up_for_screenshot(request_id, (client, handle));
            if is_caught_up_now && !sink.frame_is_up_to_date() {
                for effect in sink.catch_up_to_clock() {
                    self.apply_video_sink_effect(client, handle, effect, now);
                }
            }
        }
        // A catch-up that waits for data keeps the last frame shown until the data arrives, so it is not waited for.
        drawn_sinks.values().all(|sink| !sink.is_catching_up())
    }
}
