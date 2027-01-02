/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connections that the core owns, and takes the messages of.

use super::CompositorCore;
use super::messages::{MessagesFromControl, MessagesFromPresentation, MessagesFromWebContent};
use super::presenting::PresentationCapabilities;
use super::registrations::Source;
use crate::host::{PresentationId, WebContentClientId};
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::compositor_control_client::messages::GpuDeviceReported;
use libcompositing_rust::ipc_types::{
    compositor_control_client, compositor_control_server, compositor_presentation_server, render_clock_server,
};
use libimagedecoderclient_rust::ipc_types::image_decoder_client;
use libipc_rust::Endpoint;
use libipc_rust::hosted_connection::HostedConnection;
use libipc_rust::startup_transport::take_over_startup_transport;
use libmedia_rust::ipc_types::video_presentation_client;
use std::rc::Rc;

pub(super) type BrowserConnection =
    Rc<HostedConnection<compositor_control_server::Endpoint, compositor_control_client::Endpoint>>;

impl CompositorCore {
    pub(super) fn complete_registration(&mut self, registration: u64) {
        self.registrations
            .complete(registration, |source| self.host.resume_after_registration(source));
    }

    /// Has `take_next` take one message after another, each at its own time, until it answers that none is left.
    ///
    /// # Safety
    ///
    /// The core must be alive, and nothing else may use it meanwhile. `take_next` must not keep it.
    pub(super) unsafe fn take_messages(
        core: *mut Self,
        mut take_next: impl FnMut(&'static mut Self, MonotonicTime) -> bool,
    ) {
        loop {
            let now = MonotonicTime::now();
            // SAFETY: The caller makes sure of this.
            if !take_next(unsafe { &mut *core }, now) {
                return;
            }
            // SAFETY: As above.
            unsafe { &*core }.finish_message(now);
        }
    }

    /// Takes over the connection to the Browser that the process was started with, and ends with, and tells the Browser of
    /// the GPU.
    ///
    /// # Safety
    ///
    /// The core must be there for as long as the process, and nothing may use it while the event loop takes a message.
    pub unsafe fn connect_to_browser(
        core: *mut Self,
        mach_server_name: &str,
        gpu_device: GpuDeviceReported,
    ) -> Result<(), String> {
        let transport = take_over_startup_transport(mach_server_name)?;
        let connection =
            HostedConnection::<compositor_control_server::Endpoint, _>::new(transport, move |mut messages| {
                // SAFETY: The caller keeps the core, and nothing else uses it meanwhile.
                unsafe {
                    Self::take_messages(core, |core, now| {
                        messages.dispatch_next(&mut MessagesFromControl { core, now })
                    });
                }
            });
        connection.post(gpu_device);
        // SAFETY: As above.
        unsafe { &*core }.browser.replace(Some(connection));
        Ok(())
    }

    /// The channel replaces the one that the client had before.
    pub(super) fn connect_video_presentation_of_client(
        &self,
        client_id: WebContentClientId,
        end: <video_presentation_client::Endpoint as Endpoint>::End,
    ) {
        if !self.display_list_chunk_stores.has_client(client_id) {
            return;
        }
        let transport = match end.into_transport() {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("Compositor: Could not take up a video presentation channel: {error}");
                return;
            }
        };
        let core: *const Self = self;
        let effect_receiver = Box::new(move |effect| {
            // SAFETY: The core owns the channel, which hands over its effects on turns of the event loop of its own, and
            // none once the core is gone.
            unsafe { &*core }.apply_video_presentation_effect(client_id, effect, MonotonicTime::now());
        });
        self.connect_video_presentation(client_id, transport, effect_receiver);
    }

    /// The channel replaces the one that the client had before.
    pub(super) fn connect_image_decoder_of_client(
        &self,
        client_id: WebContentClientId,
        end: <image_decoder_client::Endpoint as Endpoint>::End,
    ) {
        let core: *const Self = self;
        let event_receiver = Rc::new(move |event| {
            // SAFETY: The core owns the client of the decoder, which tells of its events on turns of the event loop of
            // their own, and of none once the core is gone.
            unsafe { &*core }.apply_image_decoder_event(client_id, event, MonotonicTime::now());
        });
        self.connect_image_decoder(client_id, end.into_transport(), event_receiver);
    }

    /// A new channel replaces the one before it, whose requests were for the contexts the process armed then.
    pub(super) fn connect_render_clock(
        &mut self,
        client_id: WebContentClientId,
        end: <render_clock_server::Endpoint as Endpoint>::End,
    ) {
        if !self.display_list_chunk_stores.has_client(client_id) {
            return;
        }
        let core: *mut Self = self;
        let connection = HostedConnection::<render_clock_server::Endpoint, _>::take_up(end, move |mut messages| {
            // SAFETY: The core keeps the connection, whose messages are no longer taken once it is gone, and are taken on
            // turns of the event loop of their own.
            unsafe {
                Self::take_messages(core, |core, now| {
                    if core
                        .registrations
                        .waiting(Source::RenderClock(client_id), messages.peer_is_gone())
                    {
                        messages.leave_messages();
                        return false;
                    }
                    messages.dispatch_next(&mut MessagesFromWebContent { core, client_id, now })
                });
            }
        });
        match connection {
            Ok(connection) => self.host.set_render_clock_of_web_content(client_id, connection),
            Err(error) => ak::dbgln!("Compositor: Could not take up a render clock channel: {error}"),
        }
    }

    /// The capabilities come with the connection, so the first backing stores of a context bound to it match them.
    pub(super) fn create_presentation_connection(
        &mut self,
        end: <compositor_presentation_server::Endpoint as Endpoint>::End,
        capabilities: PresentationCapabilities,
    ) -> PresentationId {
        let presentation_id = PresentationId(self.last_presentation_id.get() + 1);
        self.last_presentation_id.set(presentation_id.0);
        let core: *mut Self = self;
        let connection =
            HostedConnection::<compositor_presentation_server::Endpoint, _>::take_up(end, move |mut messages| {
                // SAFETY: As for a render clock.
                unsafe {
                    Self::take_messages(core, |core, now| {
                        if core
                            .registrations
                            .waiting(Source::Presentation(presentation_id), messages.peer_is_gone())
                        {
                            messages.leave_messages();
                            return false;
                        }
                        messages.dispatch_next(&mut MessagesFromPresentation {
                            core,
                            presentation_id,
                            now,
                        })
                    });
                }
            });
        self.host.add_presentation(
            presentation_id,
            connection.expect("the Browser hands over the end of a channel"),
        );
        self.register_presentation(presentation_id, capabilities);
        presentation_id
    }
}
