/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The presentation-client ends of the video presentation channels of WebContent processes, and the sinks of their
// edges, which the C++ of the Compositor owns and drives from its event loop. Nothing here calls into the core.

use crate::rust_panic::abort_on_panic;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{EventLoop, EventLoopHandle, EventLoopTask, LoopBoundWeak};
use libipc_rust::transport::Transport;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_from_ffi};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_presentation::video_presentation_client_connection::{
    SenderIdAllocator, VideoPresentationClientConnection, VideoPresentationClientDispatcherSlot,
    VideoPresentationClientEffect, VideoPresentationSink, VideoPresentationSinkEffect,
};
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::ThreadId;

// What the Compositor shares between the video presentation clients of all of its WebContent processes.
pub struct FfiVideoPresentationHost {
    event_loop: EventLoopHandle,
    // Each edge gets a sender ID that is unique in the process, which tells the surfaces of its frames apart.
    next_sender_id: Arc<AtomicU64>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiVideoPresentationEffectKind {
    // The sink of the edge that was asked for is handed over.
    SinkReady,
    PresentNeeded,
    FreshnessChanged,
}

#[repr(C)]
pub struct FfiVideoPresentationEffect {
    pub kind: FfiVideoPresentationEffectKind,
    pub handle: u64,
    // The sink that a SinkReady effect hands over, and null for the other effects.
    pub sink: *mut FfiVideoPresentationSink,
}

// Where a client hands the effects of the messages it dispatched and of the tasks it ran, one at a time, in order.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiVideoPresentationEffectReceiver {
    pub context: *mut c_void,
    pub receive: unsafe extern "C" fn(*mut c_void, FfiVideoPresentationEffect),
}

// Where a call into a sink hands its effects, one at a time, in order, once the call is done with the sink.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiVideoSinkEffectReceiver {
    pub context: *mut c_void,
    pub receive: unsafe extern "C" fn(*mut c_void, FfiVideoPresentationEffectKind),
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FfiVideoSinkFrameCounts {
    pub presented: u64,
    pub dropped: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FfiVideoSinkUpdateResult {
    pub new_frame_available: bool,
    pub may_require_updates: bool,
}

pub struct FfiVideoPresentationSink(VideoPresentationSink);

pub struct FfiVideoPresentationClient(Rc<HostedClient>);

struct HostedClient {
    connection: RefCell<VideoPresentationClientConnection>,
    dispatcher: VideoPresentationClientDispatcherSlot,
    // Unset once C++ lets go of the client.
    effect_receiver: Cell<Option<FfiVideoPresentationEffectReceiver>>,
}

impl HostedClient {
    // The messages of the client are dispatched on the event loop, whose thread this must be.
    fn create(
        event_loop: &EventLoopHandle,
        transport: Transport,
        allocate_sender_id: SenderIdAllocator,
        effect_receiver: FfiVideoPresentationEffectReceiver,
    ) -> Rc<HostedClient> {
        Rc::new_cyclic(|client: &Weak<HostedClient>| {
            let client = LoopBoundWeak::new(event_loop.clone(), client.clone());
            let (connection, dispatcher) = VideoPresentationClientConnection::new(
                transport,
                EventLoopHandle::new(Arc::new(ClientEventLoop {
                    event_loop: event_loop.clone(),
                    client: client.clone(),
                })),
                allocate_sender_id,
                move || client.post(|client| client.dispatch()),
            );
            HostedClient {
                connection: RefCell::new(connection),
                dispatcher,
                effect_receiver: Cell::new(Some(effect_receiver)),
            }
        })
    }

    // The effects of each message are handed over before the next message is dispatched.
    fn dispatch(&self) {
        let mut arrived = self.dispatcher.take_arrived();
        while arrived.dispatch_next(self.connection.borrow_mut().message_handler()) {
            self.hand_over_effects();
        }
    }

    fn hand_over_effects(&self) {
        let effects = self.connection.borrow_mut().take_effects();
        for effect in effects {
            let Some(receiver) = self.effect_receiver.get() else {
                return;
            };
            let ffi_effect = match effect {
                VideoPresentationClientEffect::SinkReady { handle, sink } => FfiVideoPresentationEffect {
                    kind: FfiVideoPresentationEffectKind::SinkReady,
                    handle: handle.value(),
                    sink: Box::into_raw(Box::new(FfiVideoPresentationSink(sink))),
                },
                VideoPresentationClientEffect::Sink { handle, effect } => FfiVideoPresentationEffect {
                    kind: sink_effect_to_ffi(effect),
                    handle: handle.value(),
                    sink: std::ptr::null_mut(),
                },
            };
            // SAFETY: C++ keeps the context alive until it lets go of the client, which unsets the receiver.
            unsafe { (receiver.receive)(receiver.context, ffi_effect) };
        }
    }
}

// Runs the tasks of one client on the thread's event loop, and hands over the effects of each once it has run.
struct ClientEventLoop {
    event_loop: EventLoopHandle,
    client: LoopBoundWeak<HostedClient>,
}

impl ClientEventLoop {
    fn task_handing_over_effects(&self, task: EventLoopTask) -> EventLoopTask {
        let client = self.client.clone();
        Box::new(move || {
            task();
            if let Some(client) = client.upgrade() {
                client.hand_over_effects();
            }
        })
    }
}

impl EventLoop for ClientEventLoop {
    fn post(&self, task: EventLoopTask) -> bool {
        self.event_loop.post(self.task_handing_over_effects(task))
    }

    fn post_after(&self, delay: Duration, task: EventLoopTask) {
        self.event_loop.post_after(delay, self.task_handing_over_effects(task));
    }

    fn thread(&self) -> ThreadId {
        self.event_loop.thread()
    }
}

fn sink_effect_to_ffi(effect: VideoPresentationSinkEffect) -> FfiVideoPresentationEffectKind {
    match effect {
        VideoPresentationSinkEffect::PresentNeeded => FfiVideoPresentationEffectKind::PresentNeeded,
        VideoPresentationSinkEffect::FreshnessChanged => FfiVideoPresentationEffectKind::FreshnessChanged,
    }
}

fn hand_over_sink_effects(effects: &[VideoPresentationSinkEffect], receiver: FfiVideoSinkEffectReceiver) {
    for effect in effects {
        // SAFETY: The caller keeps the context alive for the call.
        unsafe { (receiver.receive)(receiver.context, sink_effect_to_ffi(*effect)) };
    }
}

// Must be called on the thread that runs the Compositor's event loop, which every other function here is called on too.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_host_create() -> *mut FfiVideoPresentationHost {
    abort_on_panic(|| {
        Box::into_raw(Box::new(FfiVideoPresentationHost {
            event_loop: CoreEventLoop::current(),
            next_sender_id: Arc::new(AtomicU64::new(1)),
        }))
    })
}

// The host must be one that compositor_video_presentation_host_create() made, which nothing uses afterwards.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_video_presentation_host_destroy(host: *mut FfiVideoPresentationHost) {
    abort_on_panic(|| {
        // SAFETY: The caller hands over the host.
        drop(unsafe { Box::from_raw(host) });
    });
}

// Takes over the transport, and answers null if it cannot. The receiver is handed the effects until the client is
// destroyed, and its context must live until then.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_video_presentation_client_create(
    host: &FfiVideoPresentationHost,
    transport: FfiTransportHandle,
    effect_receiver: FfiVideoPresentationEffectReceiver,
) -> *mut FfiVideoPresentationClient {
    abort_on_panic(|| {
        // SAFETY: The caller hands over the transport handle.
        let transport = match unsafe { transport_from_ffi(transport) } {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("Compositor: Could not take up a video presentation channel: {}", error);
                return std::ptr::null_mut();
            }
        };

        let next_sender_id = host.next_sender_id.clone();
        let client = HostedClient::create(
            &host.event_loop,
            transport,
            Box::new(move || next_sender_id.fetch_add(1, Ordering::Relaxed)),
            effect_receiver,
        );
        Box::into_raw(Box::new(FfiVideoPresentationClient(client)))
    })
}

// The client must be one that compositor_video_presentation_client_create() made, which nothing uses afterwards.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_video_presentation_client_destroy(client: *mut FfiVideoPresentationClient) {
    abort_on_panic(|| {
        // SAFETY: The caller hands over the client.
        let client = unsafe { Box::from_raw(client) };
        client.0.effect_receiver.set(None);
    });
}

// Answers false if the client has as many edges as it may have.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_client_create_edge(
    client: &FfiVideoPresentationClient,
    video_sink_handle: u64,
) -> bool {
    abort_on_panic(|| {
        client
            .0
            .connection
            .borrow_mut()
            .create_edge(VideoSinkHandle::new(video_sink_handle))
            .is_ok()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_client_release_edge(
    client: &FfiVideoPresentationClient,
    video_sink_handle: u64,
) {
    abort_on_panic(|| {
        client
            .0
            .connection
            .borrow_mut()
            .release_edge(VideoSinkHandle::new(video_sink_handle));
    });
}

// The sink must be one that an effect handed over, which nothing uses afterwards.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_video_presentation_sink_destroy(sink: *mut FfiVideoPresentationSink) {
    abort_on_panic(|| {
        // SAFETY: The caller hands over the sink.
        drop(unsafe { Box::from_raw(sink) });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_sink_is_ticking(sink: &FfiVideoPresentationSink) -> bool {
    abort_on_panic(|| sink.0.is_ticking())
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_sink_ticking_is_decided(sink: &FfiVideoPresentationSink) -> bool {
    abort_on_panic(|| sink.0.ticking_is_decided())
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_sink_frame_is_up_to_date(sink: &FfiVideoPresentationSink) -> bool {
    abort_on_panic(|| sink.0.frame_is_up_to_date())
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_sink_is_catching_up(sink: &FfiVideoPresentationSink) -> bool {
    abort_on_panic(|| sink.0.is_catching_up())
}

// Answers the frame with one reference, which ladybird_media_rust_video_frame_release() gives back, or null.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_sink_current_frame(
    sink: &FfiVideoPresentationSink,
) -> *const VideoFrame {
    abort_on_panic(|| sink.0.current_frame().map_or(std::ptr::null(), Arc::into_raw))
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_video_presentation_sink_take_frame_counts(
    sink: &FfiVideoPresentationSink,
) -> FfiVideoSinkFrameCounts {
    abort_on_panic(|| {
        let frame_counts = sink.0.take_frame_counts();
        FfiVideoSinkFrameCounts {
            presented: frame_counts.presented,
            dropped: frame_counts.dropped,
        }
    })
}

// The context of the receiver must live for the call.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_video_presentation_sink_update(
    sink: &FfiVideoPresentationSink,
    now_nanoseconds: i64,
    effect_receiver: FfiVideoSinkEffectReceiver,
) -> FfiVideoSinkUpdateResult {
    abort_on_panic(|| {
        let result = sink.0.update(MonotonicTime::from_nanoseconds(now_nanoseconds));
        hand_over_sink_effects(&result.effects, effect_receiver);
        FfiVideoSinkUpdateResult {
            new_frame_available: result.new_frame_available,
            may_require_updates: result.may_require_updates,
        }
    })
}

// The context of the receiver must live for the call.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_video_presentation_sink_catch_up_to_clock(
    sink: &FfiVideoPresentationSink,
    effect_receiver: FfiVideoSinkEffectReceiver,
) {
    abort_on_panic(|| {
        let effects = sink.0.catch_up_to_clock();
        hand_over_sink_effects(&effects, effect_receiver);
    });
}

#[cfg(test)]
mod tests;
