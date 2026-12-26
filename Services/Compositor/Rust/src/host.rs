/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the scroll and input logic of the contexts asks of the process around it. None of these calls comes back into
//! that logic before it returns.

use crate::core::web_content_connection::WebContentConnection;
use crate::hosted_connection::HostedConnection;
use crate::overlays::{OverlayLabel, OverlayLabelShaper};
use crate::raster_host::NativeHandle;
use ak::time::Duration;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_control_server::messages::SetFontService;
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::PaintContextsForScreenshot;
use libcompositing_rust::ipc_types::{
    compositor_presentation_client, compositor_presentation_server, compositor_web_content_client, render_clock_client,
    render_clock_server,
};
use libcore_rust::anonymous_buffer::into_raw_shared_memory_handle;
use libgfx_rust::IntRect;
use libgfx_rust::image_frame::ImageFrameHandle;
use libipc_rust::CallId;
use libipc_rust::cpp_connection::RawAttachment;
use libipc_rust::transport::ReceivedMessage;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};
use libipc_rust::wire::EndpointMessage;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

/// How long a screenshot waits for a client to paint. One whose script never yields keeps its connection open without
/// answering.
const SCREENSHOT_PAINTING_LIMIT: Duration = Duration::from_seconds(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WebContentClientId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PresentationId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContextTimer {
    ScrollStepGestureInput,
    ScrollbarPaging,
    ScrollbarFadeOut,
    CaretBlink,
    BackingStoreShrink,
    SurplusStoreRetirement,
    HiddenSurfaceRelease,
    HiddenPurgeableTileDrop,
    SpareTileEviction,
    TileRasterScratchSurfaceRelease,
    RasterScaleOfZoomSettles,
    PointerRest,
    CheckOfScrollersInUse,
    CheckOfTransformsInMotion,
}

/// A timer of the compositor, which fires once after the delay it is set to, until it is set again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Timer {
    Context(CompositorContextId, ContextTimer),
    /// Releases what the window servers hold off screen for a window resize that its presentation never commits.
    SynchronizedResizeHold,
    /// Lets go of what remote layers stopped showing once the window server can no longer be reading it.
    ReleaseContentWindowServerLetGoOf,
    /// Has the remote layer show nothing where the context it was given to show has not presented a frame yet.
    RemoteLayerAwaitsFrame(u64),
    CanvasesComeToRest,
    CanvasFrameIsDueForCapture,
    UnpaintedVideoSinksAreDueForUpdate,
    /// A still image is decoded that waited to be, or lets go of its pixels.
    StillImagesAreDue,
    /// An animated image moves on to another frame, or has other frames decoded.
    AnimatedImagesAreDue,
    ScreenshotsMayBeReady,
    /// A screenshot goes ahead without what it waited for.
    ScreenshotWaitedLongEnough,
    /// A screenshot goes ahead with the frames that a client last handed over, as the client does not answer the call.
    ClientPaintedLongEnough(WebContentClientId, CallId),
}

// The host knows a timer by a number of its own, which stays the same for as long as the timer exists.
#[derive(Default)]
struct TimerNumbers {
    next_number: u64,
    number_of_timer: HashMap<Timer, u64>,
    timer_of_number: HashMap<u64, Timer>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingFrame {
    pub viewport_rect: IntRect,
}

impl PendingFrame {
    pub fn within(viewport_rect: IntRect) -> Self {
        Self { viewport_rect }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PresentScheduling {
    /// The frame is presented on the next tick of the context's display, which the request asks for.
    OnNextDisplayTick,
    /// The frame joins what the display tick in progress presents.
    WithDisplayTickInProgress,
}

/// A frame that the scroll and input logic of a context wants presented. The compositor schedules it once the call
/// that asked for it has returned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentRequest {
    pub context_id: CompositorContextId,
    /// Empty for a frame at the viewport rect the context is presented at.
    pub viewport_rect: Option<IntRect>,
    pub scheduling: PresentScheduling,
}

/// What the presentation knows of a context as a tick of a display begins.
#[derive(Clone, Copy, Debug, Default)]
pub struct DisplayTickInputs {
    pub context_is_on_tick_display: bool,
    pub present_is_scheduled_on_tick_display: bool,
    /// Set when the render clock of the context is due a tick now.
    pub clock_tick_interval_in_milliseconds: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct DisplayTickResult {
    pub presents_on_display: bool,
    /// As of the end of the tick.
    pub needs_animation_frames: bool,
}

/// A label of an overlay as the host shaped it, lent for the call it is handed to.
#[repr(C)]
pub struct FfiOverlayLabel<'a> {
    pub font_id: u64,
    pub glyph_ids: ak::Span<'a, u32>,
    pub glyph_x_positions: ak::Span<'a, f32>,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub font_ascent: f32,
}

/// The entry points of the host and the object they are called on: `Compositor::RustFFI::FfiCompositorCoreHost`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCompositorCoreHost {
    pub host: *mut c_void,
    /// Called on each worker thread that prepares the messages of clients, as it starts.
    pub worker_started: extern "C" fn(),
    /// Makes what the host keeps of a client.
    pub create_web_content_client: unsafe extern "C" fn(*mut c_void, u64),
    pub destroy_web_content_client: unsafe extern "C" fn(*mut c_void, u64),
    /// Takes over a message of a client that is not marked [RustReceiver], and answers false if the client misbehaved. This
    /// is the one entry point that calls into the core.
    pub handle_message_from_web_content:
        unsafe extern "C" fn(*mut c_void, u64, ak::Span<'_, u8>, ak::Span<'_, RawAttachment>) -> bool,
    /// Arguments: the end of the channel to the font service, and its catalog, whose size and generation follow.
    pub set_font_service: unsafe extern "C" fn(*mut c_void, FfiTransportHandle, NativeHandle, u64, u64),
    /// Makes what a context of a client is painted with, before the core has the context.
    pub create_raster_targets_of_context: unsafe extern "C" fn(*mut c_void, u64, u64),
    /// Lets go of that again, once the core no longer has the context.
    pub destroy_raster_targets_of_context: unsafe extern "C" fn(*mut c_void, u64),
    /// Arguments: the number of the timer, and the delay in nanoseconds. Setting a timer again replaces its delay, and
    /// a timer that fires calls `compositor_core_timer_fired` with its number.
    pub set_timer: unsafe extern "C" fn(*mut c_void, u64, i64),
    pub cancel_timer: unsafe extern "C" fn(*mut c_void, u64),
    /// The timer is not set again, so the host forgets it.
    pub destroy_timer: unsafe extern "C" fn(*mut c_void, u64),
    /// Arguments: the context, whether a font family is given, the font family, the font size in points, the device
    /// pixel ratio, the text, and what receives the shaped label, which is not called where no font draws the label.
    pub shape_overlay_label: unsafe extern "C" fn(
        *mut c_void,
        u64,
        bool,
        ak::Span<'_, u8>,
        f32,
        f64,
        ak::Span<'_, u8>,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, *const FfiOverlayLabel<'_>),
    ),
    /// Arguments: the client, the id of an image it registered, the `Gfx::DecodedImageFrame` that the image now shows, or null
    /// for none, whether to forget what was made from the pixels that it had, and what receives the ids of the contexts that
    /// draw the image.
    pub replace_pixels_of_image: unsafe extern "C" fn(
        *mut c_void,
        u64,
        u64,
        *const c_void,
        bool,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, ak::Span<'_, u64>),
    ),
}

pub struct Host {
    ffi: FfiCompositorCoreHost,
    display_tick_requests: RefCell<Vec<CompositorContextId>>,
    timer_numbers: RefCell<TimerNumbers>,
    web_contents: RefCell<HashMap<WebContentClientId, Rc<WebContentConnection>>>,
    render_clocks: RefCell<HashMap<WebContentClientId, Rc<RenderClockConnection>>>,
    /// What was posted to clients without a connection, encoded.
    #[cfg(test)]
    pub(crate) unsent_to_web_content: RefCell<Vec<Vec<u8>>>,
    presentations: RefCell<HashMap<PresentationId, Rc<PresentationConnection>>>,
}

/// The end of the render clock channel of a WebContent process, which delivers display ticks to the render clock thread of the
/// process without passing through its main thread.
type RenderClockConnection = HostedConnection<render_clock_server::Endpoint, render_clock_client::Endpoint>;

/// Carries the frames of the contexts bound to a presentation, the release of their buffers and the input to them.
type PresentationConnection =
    HostedConnection<compositor_presentation_server::Endpoint, compositor_presentation_client::Endpoint>;

impl Host {
    /// # Safety
    ///
    /// `ffi.host` must outlive the `Host`, and none of its entry points but `handle_message_from_web_content` may call back
    /// into the core.
    pub unsafe fn new(ffi: FfiCompositorCoreHost) -> Self {
        Self {
            ffi,
            display_tick_requests: RefCell::new(Vec::new()),
            timer_numbers: RefCell::default(),
            web_contents: RefCell::default(),
            render_clocks: RefCell::default(),
            #[cfg(test)]
            unsent_to_web_content: RefCell::default(),
            presentations: RefCell::default(),
        }
    }

    pub fn worker_started(&self) -> extern "C" fn() {
        self.ffi.worker_started
    }

    pub fn add_web_content(&self, client_id: WebContentClientId, connection: Rc<WebContentConnection>) {
        self.web_contents.borrow_mut().insert(client_id, connection);
        // SAFETY: The host outlives this.
        unsafe { (self.ffi.create_web_content_client)(self.ffi.host, client_id.0) };
    }

    /// Closes the connections to the client.
    pub fn forget_web_content(&self, client_id: WebContentClientId) {
        self.web_contents.borrow_mut().remove(&client_id);
        self.render_clocks.borrow_mut().remove(&client_id);
        // SAFETY: The host outlives this.
        unsafe { (self.ffi.destroy_web_content_client)(self.ffi.host, client_id.0) };
    }

    fn web_content(&self, client_id: WebContentClientId) -> Option<Rc<WebContentConnection>> {
        self.web_contents.borrow().get(&client_id).cloned()
    }

    /// Nothing may borrow the core meanwhile, which handling a message uses.
    pub fn take_messages_of_web_content(&self, client_id: WebContentClientId) {
        if let Some(web_content) = self.web_content(client_id) {
            web_content.take_arrived();
        }
    }

    /// Answers false if the client misbehaved. Nothing may borrow the core meanwhile, which the host calls into.
    #[must_use]
    pub fn handle_message_from_web_content(&self, client_id: WebContentClientId, message: ReceivedMessage) -> bool {
        let (bytes, attachments) = message.into_parts();
        let attachments: Vec<RawAttachment> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        // SAFETY: The host outlives this, and takes every attachment over.
        unsafe {
            (self.ffi.handle_message_from_web_content)(
                self.ffi.host,
                client_id.0,
                ak::Span::new(bytes.as_ref()),
                ak::Span::new(&attachments),
            )
        }
    }

    /// A message for a client that is gone is dropped.
    pub fn post_to_web_content<M: EndpointMessage<Endpoint = compositor_web_content_client::Endpoint>>(
        &self,
        client_id: WebContentClientId,
        message: M,
    ) {
        let web_contents = self.web_contents.borrow();
        let Some(web_content) = web_contents.get(&client_id) else {
            #[cfg(test)]
            self.unsent_to_web_content
                .borrow_mut()
                .push(message.encode_message().unwrap().0);
            return;
        };
        web_content.post(message);
    }

    /// Drops `kept_until_painted` once the client has handed over the frames of the contexts, or no longer will.
    pub fn paint_contexts_for_screenshot<T: 'static>(
        &self,
        client_id: WebContentClientId,
        context_ids: Vec<CompositorContextId>,
        kept_until_painted: Rc<T>,
    ) {
        let Some(web_content) = self.web_content(client_id) else {
            return;
        };
        let call = web_content
            .connection()
            .call_local(PaintContextsForScreenshot { context_ids }, move |_| {
                drop(kept_until_painted);
            });
        if let Ok(call) = call {
            self.schedule(
                Timer::ClientPaintedLongEnough(client_id, call),
                SCREENSHOT_PAINTING_LIMIT,
            );
        }
    }

    pub fn client_painted_long_enough(&self, client_id: WebContentClientId, call: CallId) {
        self.destroy_timers(|&timer| timer == Timer::ClientPaintedLongEnough(client_id, call));
        if let Some(web_content) = self.web_content(client_id) {
            web_content.connection().cancel_call(call);
        }
    }

    pub fn set_render_clock_of_web_content(
        &self,
        client_id: WebContentClientId,
        connection: Rc<RenderClockConnection>,
    ) {
        self.render_clocks.borrow_mut().insert(client_id, connection);
    }

    pub fn set_font_service(&self, message: SetFontService) {
        #[cfg(unix)]
        let catalog = message.catalog.0;
        #[cfg(windows)]
        let catalog = std::fs::File::from(message.catalog.0).into();
        let catalog = into_raw_shared_memory_handle(catalog);
        with_transport_handle_for_cpp(message.end.into(), |end| {
            // SAFETY: The host outlives this, and takes both handles over.
            unsafe {
                (self.ffi.set_font_service)(self.ffi.host, end, catalog, message.catalog_size, message.generation);
            }
        });
    }

    pub fn create_raster_targets_of_context(&self, context_id: CompositorContextId, client_id: WebContentClientId) {
        // SAFETY: The host outlives this.
        unsafe { (self.ffi.create_raster_targets_of_context)(self.ffi.host, context_id.0, client_id.0) };
    }

    pub fn destroy_raster_targets_of_context(&self, context_id: CompositorContextId) {
        // SAFETY: The host outlives this.
        unsafe { (self.ffi.destroy_raster_targets_of_context)(self.ffi.host, context_id.0) };
    }

    /// A client without a render clock channel hears nothing.
    pub fn post_to_render_clock_of_web_content<M: EndpointMessage<Endpoint = render_clock_client::Endpoint>>(
        &self,
        client_id: WebContentClientId,
        message: M,
    ) {
        if let Some(render_clock) = self.render_clocks.borrow().get(&client_id) {
            render_clock.post(message);
        }
    }

    /// A message for a presentation that is gone is dropped.
    pub fn post_to_presentation<M: EndpointMessage<Endpoint = compositor_presentation_client::Endpoint>>(
        &self,
        presentation_id: PresentationId,
        message: M,
    ) {
        if let Some(presentation) = self.presentations.borrow().get(&presentation_id) {
            presentation.post(message);
        }
    }

    pub fn add_presentation(&self, presentation_id: PresentationId, connection: Rc<PresentationConnection>) {
        self.presentations.borrow_mut().insert(presentation_id, connection);
    }

    pub fn forget_presentation(&self, presentation_id: PresentationId) {
        self.presentations.borrow_mut().remove(&presentation_id);
    }

    /// Display ticks reach a context whose scroll and input logic says it needs animation frames, while it is visible.
    /// The core asks for them once the call that wants them is done.
    pub fn request_display_ticks(&self, context_id: CompositorContextId) {
        self.display_tick_requests.borrow_mut().push(context_id);
    }

    /// The contexts that asked for display ticks since the last call.
    pub fn take_display_tick_requests(&self) -> Vec<CompositorContextId> {
        std::mem::take(&mut *self.display_tick_requests.borrow_mut())
    }

    /// Each timer of a context fires once after the delay, and setting it again replaces the delay.
    pub fn set_timer(&self, context_id: CompositorContextId, timer: ContextTimer, delay: Duration) {
        self.schedule(Timer::Context(context_id, timer), delay);
    }

    pub fn cancel_timer(&self, context_id: CompositorContextId, timer: ContextTimer) {
        self.unschedule(Timer::Context(context_id, timer));
    }

    pub fn schedule(&self, timer: Timer, delay: Duration) {
        let number = {
            let mut numbers = self.timer_numbers.borrow_mut();
            match numbers.number_of_timer.get(&timer) {
                Some(&number) => number,
                None => {
                    numbers.next_number += 1;
                    let number = numbers.next_number;
                    numbers.number_of_timer.insert(timer, number);
                    numbers.timer_of_number.insert(number, timer);
                    number
                }
            }
        };
        // SAFETY: The host outlives this.
        unsafe { (self.ffi.set_timer)(self.ffi.host, number, delay.to_nanoseconds()) };
    }

    pub fn unschedule(&self, timer: Timer) {
        let Some(number) = self.timer_numbers.borrow().number_of_timer.get(&timer).copied() else {
            return;
        };
        // SAFETY: The host outlives this.
        unsafe { (self.ffi.cancel_timer)(self.ffi.host, number) };
    }

    /// Forgets the timers that match, which are not set again.
    pub fn destroy_timers(&self, matches: impl Fn(&Timer) -> bool) {
        let numbers: Vec<u64> = {
            let mut timer_numbers = self.timer_numbers.borrow_mut();
            let TimerNumbers {
                number_of_timer,
                timer_of_number,
                ..
            } = &mut *timer_numbers;
            let numbers: Vec<u64> = timer_of_number
                .iter()
                .filter(|(_, timer)| matches(timer))
                .map(|(&number, _)| number)
                .collect();
            for number in &numbers {
                if let Some(timer) = timer_of_number.remove(number) {
                    number_of_timer.remove(&timer);
                }
            }
            numbers
        };
        for number in numbers {
            // SAFETY: The host outlives this.
            unsafe { (self.ffi.destroy_timer)(self.ffi.host, number) };
        }
    }

    pub fn timer_of_number(&self, number: u64) -> Option<Timer> {
        self.timer_numbers.borrow().timer_of_number.get(&number).copied()
    }

    /// Answers which contexts draw the image.
    pub fn replace_pixels_of_image(
        &self,
        client_id: WebContentClientId,
        id: u64,
        frame: Option<&ImageFrameHandle>,
        forgets_images_of_old_pixels: bool,
    ) -> Vec<CompositorContextId> {
        unsafe extern "C" fn receive(receiver: *mut c_void, context_ids: ak::Span<'_, u64>) {
            // SAFETY: The receiver is the list below.
            let receiver = unsafe { &mut *receiver.cast::<Vec<CompositorContextId>>() };
            receiver.extend(context_ids.as_slice().iter().copied().map(CompositorContextId));
        }
        let mut context_ids: Vec<CompositorContextId> = Vec::new();
        // SAFETY: The host outlives this, copies the frame, and calls back during the call.
        unsafe {
            (self.ffi.replace_pixels_of_image)(
                self.ffi.host,
                client_id.0,
                id,
                frame.map_or(std::ptr::null(), ImageFrameHandle::as_raw),
                forgets_images_of_old_pixels,
                (&raw mut context_ids).cast(),
                receive,
            );
        }
        context_ids
    }

    pub fn overlay_label_shaper(&self, context_id: CompositorContextId) -> ContextOverlayLabelShaper<'_> {
        ContextOverlayLabelShaper { host: self, context_id }
    }
}

pub struct ContextOverlayLabelShaper<'a> {
    host: &'a Host,
    context_id: CompositorContextId,
}

impl OverlayLabelShaper for ContextOverlayLabelShaper<'_> {
    fn shape_overlay_label(
        &self,
        font_family: Option<&str>,
        font_size_in_points: f32,
        device_pixel_ratio: f64,
        text: &str,
    ) -> Option<OverlayLabel> {
        unsafe extern "C" fn receive(receiver: *mut c_void, label: *const FfiOverlayLabel<'_>) {
            // SAFETY: The receiver is the label below, and the host lends the shaped label for the call.
            let (receiver, label) = unsafe { (&mut *receiver.cast::<Option<OverlayLabel>>(), &*label) };
            *receiver = Some(OverlayLabel {
                font_id: label.font_id,
                glyph_ids: label.glyph_ids.as_slice().to_vec(),
                glyph_x_positions: label.glyph_x_positions.as_slice().to_vec(),
                width: label.width,
                ascent: label.ascent,
                descent: label.descent,
                font_ascent: label.font_ascent,
            });
        }
        let mut label: Option<OverlayLabel> = None;
        // SAFETY: The host outlives this, shapes synchronously and never calls back into the core.
        unsafe {
            (self.host.ffi.shape_overlay_label)(
                self.host.ffi.host,
                self.context_id.0,
                font_family.is_some(),
                ak::Span::new(font_family.unwrap_or_default().as_bytes()),
                font_size_in_points,
                device_pixel_ratio,
                ak::Span::new(text.as_bytes()),
                (&raw mut label).cast(),
                receive,
            );
        }
        label
    }
}
