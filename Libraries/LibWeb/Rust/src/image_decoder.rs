/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection of an agent to its image decoder, a process of its own that parses untrusted images. Many agents never
//! decode an image, so the Browser connects one to a decoder when it first has an image to decode, and again when it has
//! one after its decoder is gone.

use crate::compositor::connection::CompositorConnection;
use ak::time::Duration;
use core::ffi::c_void;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::{Client, DecodeFailure, DecodedImage, ServerEnd, share_encoded_data};
use libimagedecoderclient_rust::frame::DecodedImageFrame;
use libimagedecoderclient_rust::image::IntSize;
use libimagedecoderclient_rust::ipc_types::image_decoder_client;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};
use libipc_rust::{Endpoint, TransportHandle};
use std::cell::{Cell, RefCell};
use std::io;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

type ClientEnd = <image_decoder_client::Endpoint as Endpoint>::End;

// The functions of Platform/ImageDecoder.cpp.
#[expect(improper_ctypes, reason = "C++ holds the connection opaque, by pointer")]
unsafe extern "C" {
    /// Has the Browser connect the end of a channel to a decoder.
    fn web_image_decoder_connect(end: FfiTransportHandle);
    /// Tells the Browser that the agent let go of its decoder, so that the decoder can end.
    fn web_image_decoder_release();
    /// The connection to the compositor of this thread that a frame client was made for, or null.
    fn web_image_decoder_connection_to_frame_client() -> *const CompositorConnection;
    /// Calls the callback with the Gfx::DecodedImageFrame, or with null for an image that could not be decoded.
    fn web_image_decoder_call(on_decoded: *mut c_void, frame: *const c_void);
    fn web_image_decoder_destroy_callback(on_decoded: *mut c_void);
}

/// A decoder is a process of its own, with the memory it keeps, while connecting to a new one when the next image comes along
/// takes a few milliseconds. So one that has had nothing to do for this long is let go of.
const IDLE_TIME_BEFORE_RELEASE: Duration = Duration::from_seconds(30);

struct ImageDecoder {
    this: Weak<Self>,
    event_loop: EventLoopHandle,
    client: RefCell<Option<Rc<Client>>>,
    /// Changes when the decoder is replaced, which takes its frame client with it.
    generation: Cell<u64>,
    idle_timer: Timer,
}

thread_local! {
    // NB: An agent of a worker shuts its connection down. That of the main thread ends with the process, when nothing that the
    //     pending decodes reach can be relied on anymore, so it is not dropped.
    static IMAGE_DECODER: RefCell<ManuallyDrop<Option<Rc<ImageDecoder>>>> =
        const { RefCell::new(ManuallyDrop::new(None)) };
}

impl ImageDecoder {
    fn new() -> Rc<Self> {
        let event_loop = CoreEventLoop::current();
        Rc::new_cyclic(|this| {
            let weak = LoopBoundWeak::new(event_loop.clone(), this.clone());
            Self {
                this: this.clone(),
                event_loop: event_loop.clone(),
                client: RefCell::new(None),
                generation: Cell::new(0),
                idle_timer: Timer::create_single_shot(event_loop, IDLE_TIME_BEFORE_RELEASE, move || {
                    if weak.upgrade().is_some_and(|decoder| decoder.client.borrow().is_some()) {
                        // SAFETY: The call has no preconditions.
                        match unsafe { web_image_decoder_connection_to_frame_client().as_ref() } {
                            Some(connection) => connection.ask_whether_image_decoder_is_in_use(),
                            None => frame_client_answered(false),
                        }
                    }
                }),
            }
        })
    }

    fn of_this_agent_if_any() -> Option<Rc<Self>> {
        IMAGE_DECODER.with_borrow(|decoder| (**decoder).clone())
    }

    fn of_this_agent() -> Rc<Self> {
        IMAGE_DECODER.with_borrow_mut(|decoder| decoder.get_or_insert_with(Self::new).clone())
    }

    fn change_generation(&self) {
        self.generation.set(self.generation.get() + 1);
    }

    fn ensure_client(&self) -> Option<Rc<Client>> {
        if let Some(client) = &*self.client.borrow() {
            return Some(client.clone());
        }
        let (transport, decoder_end) = ServerEnd::with_transport_of_peer()
            .inspect_err(|error| ak::dbgln!("Could not make a channel to an image decoder: {error}"))
            .ok()?;
        with_transport_handle_for_cpp(decoder_end.into(), |end| {
            // SAFETY: C++ takes over what the handle owns.
            unsafe { web_image_decoder_connect(end) };
        });

        let this = self.this.clone();
        let client = Client::new(transport, self.event_loop.clone(), move || {
            if let Some(this) = this.upgrade() {
                this.client.take();
                this.change_generation();
                this.idle_timer.stop();
            }
        });
        self.client.replace(Some(client.clone()));
        // NB: The generation also changes here, for a frame client that was given up on while no channel could be had.
        self.change_generation();
        Some(client)
    }

    // NB: The decoder can be gone before the agent hears of it, or be brought down by another image, so an image that it did
    //     not answer for is asked of the next one. It is only asked once more, as it may be what brings decoders down.
    fn decode_image(
        &self,
        encoded_data: AnonymousBuffer,
        ideal_size: Option<IntSize>,
        still_frame_byte_limit: Option<u64>,
        premultiply_alpha: bool,
        asks_another_decoder: AsksAnotherDecoder,
        on_decoded: Box<dyn FnOnce(Result<DecodedImage, DecodeFailure>)>,
    ) {
        let Some(client) = self.ensure_client() else {
            self.event_loop
                .deferred_invoke_local(|| on_decoded(Err(DecodeFailure::Disconnected)));
            return;
        };
        let data_for_another_decoder = (asks_another_decoder == AsksAnotherDecoder::Yes).then(|| encoded_data.share());
        let this = self.this.clone();
        let generation = self.generation.get();
        client.decode_image(
            encoded_data,
            ideal_size,
            still_frame_byte_limit,
            premultiply_alpha,
            move |image| {
                // NB: The decodes of an agent that goes away are not asked for again.
                let this = this.upgrade();
                if let (Err(DecodeFailure::Disconnected), Some(this), Some(encoded_data)) =
                    (&image, &this, data_for_another_decoder)
                {
                    // NB: A request that could not be sent fails before the agent hears that the decoder is gone.
                    if this.generation.get() == generation {
                        this.disconnect();
                    }
                    this.decode_image(
                        encoded_data,
                        ideal_size,
                        still_frame_byte_limit,
                        premultiply_alpha,
                        AsksAnotherDecoder::No,
                        on_decoded,
                    );
                    return;
                }
                if let Err(error) = &image {
                    ak::dbgln!("Could not decode an image: {error}");
                }
                on_decoded(image);
                if let Some(this) = this {
                    this.may_have_become_idle();
                }
            },
        );
    }

    fn is_idle(&self) -> bool {
        self.client.borrow().as_ref().is_some_and(|client| client.is_idle())
    }

    fn may_have_become_idle(&self) {
        if self.is_idle() {
            self.idle_timer.restart();
        }
    }

    /// Gives up the connection, as if the decoder had crashed. The next image to decode makes a new one.
    fn disconnect(&self) {
        let client = self.client.borrow().clone();
        if let Some(client) = client {
            client.shutdown();
        }
    }

    // NB: Only this agent asks its decoder for anything through the connection, so letting go of one that is idle loses nothing.
    fn frame_client_answered(&self, is_in_use: bool) {
        // NB: The connection may have been used while the frame client was asked, which starts the timer once it is idle again.
        if !self.is_idle() || self.idle_timer.is_active() {
            return;
        }
        if is_in_use {
            self.idle_timer.restart();
            return;
        }
        self.disconnect();
        // SAFETY: The call has no preconditions.
        unsafe { web_image_decoder_release() };
    }
}

/// Whether a decode whose decoder goes away before it answers is asked of another one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AsksAnotherDecoder {
    Yes,
    No,
}

/// Has an image decoded for the agent, and tells it on a later turn. One that can be decoded at reduced sizes is decoded at the
/// smallest that still covers the ideal size. With a limit, a still image whose frame would take up that many bytes or more
/// comes without its frame.
pub fn decode_image(
    encoded_data: AnonymousBuffer,
    ideal_size: Option<IntSize>,
    still_frame_byte_limit: Option<u64>,
    premultiply_alpha: bool,
    on_decoded: impl FnOnce(Result<DecodedImage, DecodeFailure>) + 'static,
) {
    ImageDecoder::of_this_agent().decode_image(
        encoded_data,
        ideal_size,
        still_frame_byte_limit,
        premultiply_alpha,
        AsksAnotherDecoder::Yes,
        Box::new(on_decoded),
    );
}

/// Decodes the first frame of an image at its full size while the caller waits, for one that needs the pixels of an image it
/// does not have, or not at that size.
pub(crate) fn decode_first_frame_synchronously(
    encoded_data: AnonymousBuffer,
    premultiply_alpha: bool,
) -> Result<DecodedImageFrame, DecodeFailure> {
    let decoder = ImageDecoder::of_this_agent();
    let client = decoder.ensure_client().ok_or(DecodeFailure::Disconnected)?;
    let frame = client.decode_first_frame_synchronously(encoded_data, premultiply_alpha);
    decoder.may_have_become_idle();
    frame
}

/// Drops the connection of an agent that goes away, and with it the decodes that hold on to its heap.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_image_decoder_shut_down() {
    let decoder = IMAGE_DECODER.with_borrow_mut(|decoder| decoder.take());
    drop(decoder);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_image_decoder_disconnect() {
    if let Some(decoder) = ImageDecoder::of_this_agent_if_any() {
        decoder.disconnect();
    }
}

/// Hears whether the compositor decodes anything over the channel that it was given.
pub(crate) fn frame_client_answered(is_in_use: bool) {
    if let Some(decoder) = ImageDecoder::of_this_agent_if_any() {
        decoder.frame_client_answered(is_in_use);
    }
}

/// Changes when the decoder is replaced, which takes its frame client with it.
pub(crate) fn generation() -> u64 {
    ImageDecoder::of_this_agent().generation.get()
}

/// Has the decoder take a further client, which goes along with the connection of the agent, and hands out the end of
/// that client.
pub(crate) fn connect_frame_client() -> io::Result<ClientEnd> {
    let (transport, frame_client) = ServerEnd::with_transport_of_peer()?;
    let client_end = TransportHandle(transport.release_for_transfer()?);
    let decoder = ImageDecoder::of_this_agent();
    if let Some(client) = decoder.ensure_client() {
        client.connect_frame_client(frame_client);
        // NB: This may have made a connection that has nothing to do, which must be let go of like any other.
        decoder.may_have_become_idle();
    }
    Ok(client_end.into())
}

/// The function that C++ hands over to hear of a frame.
struct CppCallback(NonNull<c_void>);

impl CppCallback {
    // NB: A closure that calls this holds the callback, rather than only the pointer in it.
    fn call(&self, frame: Option<&ImageFrameHandle>) {
        let frame = frame.map_or(std::ptr::null(), ImageFrameHandle::as_raw);
        // SAFETY: This owns the callback, and the frame is lent for the call.
        unsafe { web_image_decoder_call(self.0.as_ptr(), frame) };
    }
}

impl Drop for CppCallback {
    fn drop(&mut self) {
        // SAFETY: This owns the callback.
        unsafe { web_image_decoder_destroy_callback(self.0.as_ptr()) };
    }
}

/// Has an image decoded at its full size, and calls back with its first frame on a later turn.
///
/// # Safety
///
/// The caller must hand over the callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_image_decoder_decode_first_frame(
    encoded_data: ak::Span<'_, u8>,
    on_decoded: NonNull<c_void>,
) {
    let on_decoded = CppCallback(on_decoded);
    decode_image(
        share_encoded_data(encoded_data.as_slice()),
        None,
        None,
        true,
        move |image| {
            let frame = image
                .ok()
                .and_then(|image| ImageFrameHandle::receive(image.first_frame?));
            on_decoded.call(frame.as_ref());
        },
    );
}
