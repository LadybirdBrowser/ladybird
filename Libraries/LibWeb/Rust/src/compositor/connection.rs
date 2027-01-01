/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection of a thread to the Compositor. A pointer to it is the `Web::Compositor::CompositorConnection` of C++.

use super::Poster;
use super::ffi::FfiCompositorConnectionHost;
use super::registered_resources::{
    register_encoded_image, register_fonts_and_image_frames, start_registering, stop_registering,
};
use super::scroll_updates::ScrollUpdates;
use crate::image_decoder;
use crate::paint_stage;
use crate::painting::drawn_image::EncodedImageHandle;
use ak::Span;
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::compositor_web_content_client::{self, messages::*};
use libcompositing_rust::ipc_types::compositor_web_content_server::{self, messages as requests};
use libcompositing_rust::scrolling::{CompositorContextId, PendingAsyncScrollUpdates};
use libgfx_rust::image_frame::ImageFrameHandle;
use libipc_rust::cpp_connection::encode_for_cpp;
use libipc_rust::hosted_connection::HostedConnection;
use libipc_rust::wire::{AsyncMessage, EndpointMessage, Misbehavior, SyncMessage};
use libipc_rust::{CancellableWait, Endpoint, Reply};
use libmediaclient_rust::client as media_client;
use std::cell::{Cell, RefCell};
use std::io;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

type Server = compositor_web_content_server::Endpoint;
pub(super) type ClientEnd = <compositor_web_content_client::Endpoint as Endpoint>::End;

/// Whether a reader of the scroll updates needs those that the compositor has not pushed yet.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncScrollUpdateFreshness {
    /// What the compositor has pushed so far, as a rendering update adopts it.
    Pushed,
    /// The compositor's state as of this instant.
    FromCompositor,
}

pub struct CompositorConnection {
    this: Weak<Self>,
    connection: Rc<HostedConnection<compositor_web_content_client::Endpoint, Server>>,
    /// Names the connection. A later one has a higher number.
    serial: u64,
    /// None once it has heard that the compositor is lost, or no longer wants to hear anything.
    host: Cell<Option<FfiCompositorConnectionHost>>,
    has_lost_compositor: Cell<bool>,
    scroll_updates: RefCell<ScrollUpdates>,
    last_snapshot_token: Cell<u64>,
    /// The image decoder that the compositor has a channel to.
    image_decoder_generation: Cell<Option<u64>>,
    /// The media server that the Browser was asked to connect to the compositor.
    media_server_generation: Cell<Option<u64>>,
}

impl CompositorConnection {
    pub(super) fn new(end: ClientEnd, host: FfiCompositorConnectionHost, registration: u64) -> io::Result<Rc<Self>> {
        static LAST_SERIAL: AtomicU64 = AtomicU64::new(0);
        let transport = end.into_transport()?;
        let this = Rc::new_cyclic(|this: &Weak<Self>| Self {
            this: this.clone(),
            connection: HostedConnection::new(transport, {
                let this = this.clone();
                move |mut messages| {
                    if let Some(this) = this.upgrade() {
                        let handler: &mut dyn compositor_web_content_client::Handler =
                            &mut MessagesFromCompositor(this);
                        while messages.dispatch_next(handler) {}
                    }
                }
            }),
            serial: LAST_SERIAL.fetch_add(1, Ordering::Relaxed) + 1,
            host: Cell::new(Some(host)),
            has_lost_compositor: Cell::new(false),
            scroll_updates: RefCell::default(),
            last_snapshot_token: Cell::new(0),
            image_decoder_generation: Cell::new(None),
            media_server_generation: Cell::new(None),
        });
        if registration != 0 {
            this.post(requests::AfterContextRegistration { registration });
        }
        start_registering(this.unchecked_poster());
        Ok(this)
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// The connection behind a pointer that C++ hands over with a reference, or None for null.
    ///
    /// # Safety
    ///
    /// The pointer must be null or one to a connection, a reference to which the caller gives up.
    pub unsafe fn adopt(connection: *const Self) -> Option<Rc<Self>> {
        // SAFETY: Guaranteed by the caller.
        (!connection.is_null()).then(|| unsafe { Rc::from_raw(connection) })
    }

    pub(crate) fn shared(&self) -> Rc<Self> {
        self.this.upgrade().expect("a connection that is lent is alive")
    }

    pub fn is_open(&self) -> bool {
        self.connection.connection().is_open()
    }

    pub(super) fn stop_telling_host(&self) {
        self.host.set(None);
    }

    pub fn can_reach_compositor(&self) -> bool {
        !self.has_lost_compositor.get() && self.is_open()
    }

    fn unchecked_poster(&self) -> Poster {
        Poster(self.connection.connection().clone())
    }

    pub fn poster(&self) -> Option<Poster> {
        self.can_reach_compositor().then(|| self.unchecked_poster())
    }

    /// Has the Paint thread present frames through this connection from now on.
    pub(super) fn present_frames(&self) {
        paint_stage::present_through(self.unchecked_poster());
    }

    /// Drops the message and answers false where the compositor cannot be reached.
    pub fn post<M: EndpointMessage<Endpoint = Server>>(&self, message: M) -> bool {
        self.poster().is_some_and(|poster| poster.post(message))
    }

    /// As `post()`, but closes the connection where the message could not be sent.
    pub fn post_or_lose_compositor<M: EndpointMessage<Endpoint = Server>>(&self, message: M) -> bool {
        let Some(poster) = self.poster() else {
            return false;
        };
        let was_posted = poster.post(message);
        if !was_posted {
            self.lose_compositor();
        }
        was_posted
    }

    /// Answers whether the compositor could be reached.
    pub fn register_image_frames(&self, image_frames: &[&ImageFrameHandle]) -> bool {
        self.poster()
            .is_some_and(|poster| register_fonts_and_image_frames(&poster, &[], image_frames))
    }

    /// Waits for the response without handling any message meanwhile. None where the compositor cannot be reached, or
    /// is lost while this waits.
    pub fn request<M: SyncMessage<Endpoint = Server>>(&self, message: M) -> Option<M::Response> {
        if !self.can_reach_compositor() {
            return None;
        }
        let response = self
            .connection
            .connection()
            .request_cancellable(message, CancellableWait::begin);
        response.inspect_err(|_| self.lose_compositor()).ok()
    }

    /// As above, but gives up on the response at the deadline.
    pub(super) fn request_until<M: SyncMessage<Endpoint = Server>>(&self, message: M, deadline: MonotonicTime) {
        if self.can_reach_compositor()
            && self.connection.connection().request_until(message, deadline).is_err()
            && !self.is_open()
        {
            self.lose_compositor();
        }
    }

    /// Hears None if the compositor cannot be reached, or is lost before it answers.
    pub(super) fn call<M: AsyncMessage<Endpoint = Server>>(
        &self,
        message: M,
        on_response: impl FnOnce(Option<M::Response>) + 'static,
    ) {
        if !self.can_reach_compositor() {
            return on_response(None);
        }
        let connection = self.connection.connection();
        if let Err(unsent) = connection.call_local(message, |response| on_response(response.ok())) {
            unsent.fail();
        }
    }

    /// Has the compositor decode the image, at the reduction unless a display list draws it, and answers whether it could.
    pub(crate) fn decode_still_image(
        &self,
        image: &EncodedImageHandle,
        reduction_denominator: u8,
        on_answer: impl FnOnce(bool) + 'static,
    ) {
        // NB: A compositor that is lost says nothing of the image, which the next one decodes once it is drawn.
        if !self
            .poster()
            .is_some_and(|poster| register_encoded_image(&poster, image))
        {
            return on_answer(true);
        }
        let request = requests::DecodeStillImage {
            image_id: image.resource_id(),
            reduction_denominator,
        };
        self.call(request, |response| {
            on_answer(response.is_none_or(|response| response.is_decoded));
        });
    }

    /// Closes the connection to a compositor that cannot be reached any more, once.
    pub fn lose_compositor(&self) {
        if self.has_lost_compositor.replace(true) {
            return;
        }
        // The host can let go of the connection when it hears of this.
        let _kept = self.this.upgrade();
        stop_registering(&self.unchecked_poster());
        // The page hears of the loss first, since what waits for an answer checks for it.
        if let Some(host) = self.host.take() {
            (host.compositor_was_lost)(host.client);
        }
        self.connection.close();
    }

    pub(super) fn destroy_context(&self, context_id: CompositorContextId) {
        self.scroll_updates.borrow_mut().forget_context(context_id);
        self.post(requests::DestroyContext { context_id });
    }

    /// What the compositor scrolled in the context since this was asked last, if it did.
    pub fn take_scroll_updates(
        &self,
        context_id: CompositorContextId,
        freshness: AsyncScrollUpdateFreshness,
    ) -> Option<PendingAsyncScrollUpdates> {
        // The compositor pushes its scroll updates as it makes them, in order with the input events it forwards, so a
        // rendering update finds the latest ones here. A reader that needs the compositor's state as of this instant
        // asks for what it has not pushed yet, and first merges the pushes that arrived ahead of that answer but were
        // not dispatched during the wait.
        if freshness == AsyncScrollUpdateFreshness::FromCompositor && self.can_reach_compositor() {
            let response = self.request(requests::TakePendingAsyncScrollUpdates { context_id });
            // The pushes and the answer are publications of the same queue. They merge in the order the compositor
            // published them, whatever order the transport handed them over in, so a gesture state settles as the
            // newest publication says.
            let connection = self.connection.connection();
            let has_arrived = Some(MonotonicTime::now());
            let mut arrivals: Vec<_> =
                std::iter::from_fn(|| connection.wait_for_message::<AsyncScrollUpdates>(has_arrived).ok()).collect();
            arrivals.extend(response.map(|response| AsyncScrollUpdates {
                context_id,
                updates: response.updates,
            }));
            arrivals.sort_by_key(|arrival| arrival.updates.sequence);
            let mut scroll_updates = self.scroll_updates.borrow_mut();
            for arrival in arrivals {
                scroll_updates.merge(arrival.context_id, arrival.updates);
            }
        }
        self.scroll_updates.borrow_mut().take(context_id)
    }

    pub(super) fn add_video_sink(&self, sink: requests::AddVideoSink) {
        if self.can_reach_compositor() {
            self.ensure_video_presentation_channel();
            self.post(sink);
        }
    }

    /// Acquiring the client has the Browser connect this process to a media server, which the Browser then connects to
    /// the compositor on request. A replacement server needs a channel of its own.
    fn ensure_video_presentation_channel(&self) {
        let Some(host) = self.host.get() else {
            return;
        };
        match media_client::Client::acquire() {
            Ok(client) if self.media_server_generation.get() != Some(client.generation()) => {
                (host.request_video_presentation_channel)(host.client);
                self.media_server_generation.set(Some(client.generation()));
            }
            Ok(_) => {}
            Err(error) => ak::dbgln!("Failed to reach the media server for a video presentation channel: {error}"),
        }
    }

    /// Gives the compositor a connection of its own to the image decoder of this thread, so that it can have images
    /// decoded while the thread is busy.
    pub fn ensure_image_decoder_channel(&self) {
        if self.image_decoder_generation.get() == Some(image_decoder::generation()) {
            return;
        }
        match image_decoder::connect_frame_client() {
            Ok(end) => {
                self.post(requests::ConnectToImageDecoder { end });
                self.image_decoder_generation.set(Some(image_decoder::generation()));
            }
            Err(error) => ak::dbgln!("Failed to create an image decoder channel for the Compositor: {error}"),
        }
    }

    /// Tells the image decoder of this thread whether the compositor decodes anything over that channel. A compositor
    /// that is lost does not.
    pub(crate) fn ask_whether_image_decoder_is_in_use(&self) {
        self.call(requests::ImageDecoderIsInUse, |response| {
            image_decoder::frame_client_answered(response.is_some_and(|response| response.is_in_use));
        });
    }

    /// Names a snapshot that the compositor is asked to keep.
    pub(crate) fn next_snapshot_token(&self) -> u64 {
        self.last_snapshot_token.set(self.last_snapshot_token.get() + 1);
        self.last_snapshot_token.get()
    }
}

impl Drop for CompositorConnection {
    fn drop(&mut self) {
        stop_registering(&self.unchecked_poster());
    }
}

struct MessagesFromCompositor(Rc<CompositorConnection>);

impl MessagesFromCompositor {
    fn tell(&self, tell: impl FnOnce(&FfiCompositorConnectionHost)) {
        if let Some(host) = self.0.host.get() {
            tell(&host);
        }
    }
}

impl compositor_web_content_client::Handler for MessagesFromCompositor {
    fn mouse_event(&mut self, message: MouseEvent) -> Result<(), Misbehavior> {
        let (event, _) = encode_for_cpp(message.event).expect("what was decoded encodes");
        self.tell(|host| (host.mouse_event)(host.client, message.page_id, Span::new(&event)));
        Ok(())
    }

    fn did_finish_keyboard_scroll(&mut self, message: DidFinishKeyboardScroll) -> Result<(), Misbehavior> {
        self.tell(|host| {
            (host.did_finish_keyboard_scroll)(
                host.client,
                message.dispatch_id,
                message.performed_default_action,
                message.user_input_scroll_count_with_nothing_to_scroll.as_ref(),
            );
        });
        Ok(())
    }

    fn pinch_event(&mut self, message: PinchEvent) -> Result<(), Misbehavior> {
        let (event, _) = encode_for_cpp(message.event).expect("what was decoded encodes");
        self.tell(|host| (host.pinch_event)(host.client, message.page_id, Span::new(&event)));
        Ok(())
    }

    fn request_rendering_update(&mut self, _: RequestRenderingUpdate) -> Result<(), Misbehavior> {
        self.tell(|host| (host.request_rendering_update)());
        Ok(())
    }

    fn rendering_opportunity(&mut self, message: RenderingOpportunity) -> Result<(), Misbehavior> {
        self.tell(|host| {
            (host.rendering_opportunity)(
                message.context_id.0,
                message.frame_time_nanoseconds,
                message.frame_interval_milliseconds,
                message.display_interval_milliseconds,
                message.frame_time_kind as u8,
            );
        });
        Ok(())
    }

    fn async_scroll_updates(&mut self, message: AsyncScrollUpdates) -> Result<(), Misbehavior> {
        let mut scroll_updates = self.0.scroll_updates.borrow_mut();
        scroll_updates.merge(message.context_id, message.updates);
        Ok(())
    }

    fn animated_content_moved_under_pointer(
        &mut self,
        message: AnimatedContentMovedUnderPointer,
    ) -> Result<(), Misbehavior> {
        self.tell(|host| {
            (host.animated_content_moved_under_pointer)(message.context_id.0, message.frame_time_nanoseconds);
        });
        Ok(())
    }

    fn overlay_scrollbar_visibilities_changed(
        &mut self,
        message: OverlayScrollbarVisibilitiesChanged,
    ) -> Result<(), Misbehavior> {
        self.tell(|host| {
            for visibility in &message.visibilities {
                let scroller = visibility.scroller_stable_node_id;
                (host.overlay_scrollbar_visibility_changed)(
                    scroller.node_id.0,
                    scroller.kind as u8,
                    scroller.pseudo_element_type,
                    visibility.vertical,
                    visibility.hidden,
                );
            }
        });
        Ok(())
    }

    fn request_image_decoder_channel(&mut self, _: RequestImageDecoderChannel) -> Result<(), Misbehavior> {
        // NB: The channel the compositor had, if any, is gone.
        self.0.image_decoder_generation.set(None);
        self.0.ensure_image_decoder_channel();
        Ok(())
    }

    fn paint_contexts_for_screenshot(
        &mut self,
        message: PaintContextsForScreenshot,
        reply: Reply<PaintContextsForScreenshotResponse>,
    ) -> Result<(), Misbehavior> {
        let context_ids: Vec<u64> = message.context_ids.iter().map(|context_id| context_id.0).collect();
        self.tell(|host| (host.paint_contexts_for_screenshot)(Span::new(&context_ids)));
        reply.send(PaintContextsForScreenshotResponse);
        Ok(())
    }

    fn did_lose_compositor(&mut self, _: DidLoseCompositor) -> Result<(), Misbehavior> {
        self.0.lose_compositor();
        Ok(())
    }

    fn did_lose_webgl_context(&mut self, message: DidLoseWebglContext) -> Result<(), Misbehavior> {
        self.tell(|host| (host.did_lose_webgl_context)(message.canvas_id.0));
        Ok(())
    }

    fn placeholder_canvas_committed(&mut self, message: PlaceholderCanvasCommitted) -> Result<(), Misbehavior> {
        let PlaceholderCanvasCommitted {
            token,
            size,
            origin_clean,
        } = message;
        self.tell(|host| (host.placeholder_canvas_committed)(token.high, token.low, size, origin_clean));
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.0.lose_compositor();
    }
}
