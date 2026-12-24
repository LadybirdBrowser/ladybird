/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection of an agent to its image decoder, a process of its own that parses untrusted images. Many agents never
//! decode an image, so the Browser connects one to a decoder when it first has an image to decode, and again when it has
//! one after its decoder is gone.

use ak::time::Duration;
use core::ffi::c_void;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, RawSharedMemoryHandle};
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::{Client, DecodeFailure, DecodedImage, ServerEnd};
use libimagedecoderclient_rust::frame::DecodedImageFrame;
use libimagedecoderclient_rust::image::IntSize;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi, with_transport_handle_for_cpp};
use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

// The functions of Platform/ImageDecoder.cpp.
unsafe extern "C" {
    /// Has the Browser connect the end of a channel to a decoder.
    fn web_image_decoder_connect(end: FfiTransportHandle);
    /// Tells the Browser that the agent let go of its decoder, so that the decoder can end.
    fn web_image_decoder_release();
    /// Asks whether the frame client uses the decoder, and calls web_rust_image_decoder_frame_client_answered() with the
    /// answer.
    fn web_image_decoder_ask_whether_frame_client_is_in_use();
    /// Calls the callback with the image, or with null for one that could not be decoded.
    fn web_image_decoder_call(on_decoded: *mut c_void, image: Option<&FfiDecodedImage<'_>>);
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
                        unsafe { web_image_decoder_ask_whether_frame_client_is_in_use() };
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

/// Has an image decoded for the agent, and tells it on a later turn. One that can be decoded at reduced sizes is decoded at the
/// smallest that still covers the ideal size. With a limit, a still image whose frame would take up that many bytes or more
/// comes without its frame.
pub fn decode_image(
    encoded_data: AnonymousBuffer,
    ideal_size: Option<IntSize>,
    still_frame_byte_limit: Option<u64>,
    on_decoded: impl FnOnce(Result<DecodedImage, DecodeFailure>) + 'static,
) {
    let decoder = ImageDecoder::of_this_agent();
    let Some(client) = decoder.ensure_client() else {
        decoder
            .event_loop
            .deferred_invoke_local(|| on_decoded(Err(DecodeFailure::Disconnected)));
        return;
    };
    let decoder = decoder.this.clone();
    client.decode_image(encoded_data, ideal_size, still_frame_byte_limit, move |image| {
        if let Err(error) = &image {
            ak::dbgln!("Could not decode an image: {error}");
        }
        on_decoded(image);
        if let Some(decoder) = decoder.upgrade() {
            decoder.may_have_become_idle();
        }
    });
}

/// Decodes the first frame of an image at its full size while the caller waits, for one that needs the pixels of an image it
/// does not have, or not at that size.
pub(crate) fn decode_first_frame_synchronously(
    encoded_data: AnonymousBuffer,
) -> Result<DecodedImageFrame, DecodeFailure> {
    let decoder = ImageDecoder::of_this_agent();
    let client = decoder.ensure_client().ok_or(DecodeFailure::Disconnected)?;
    let frame = client.decode_first_frame_synchronously(encoded_data);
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

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_image_decoder_frame_client_answered(is_in_use: bool) {
    if let Some(decoder) = ImageDecoder::of_this_agent_if_any() {
        decoder.frame_client_answered(is_in_use);
    }
}

/// Changes when the decoder is replaced, which takes its frame client with it.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_image_decoder_generation() -> u64 {
    ImageDecoder::of_this_agent().generation.get()
}

/// Has the decoder take the end of a channel as a further client, which goes along with the connection of the agent.
///
/// # Safety
///
/// The caller hands over what the handle owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_image_decoder_connect_frame_client(frame_client: FfiTransportHandle) {
    // SAFETY: Guaranteed by the caller.
    let frame_client = unsafe { transport_handle_from_ffi(frame_client) };
    let decoder = ImageDecoder::of_this_agent();
    if let Some(client) = decoder.ensure_client() {
        client.connect_frame_client(frame_client.into());
        // NB: This may have made a connection that has nothing to do, which must be let go of like any other.
        decoder.may_have_become_idle();
    }
}

/// Mirrors `Web::Platform::DecodedImage`.
#[repr(C)]
struct FfiDecodedImage<'a> {
    first_frame: *const c_void,
    frame_durations: ak::Span<'a, u32>,
    loop_count: u32,
    natural_size: libgfx_rust::IntSize,
    can_decode_at_reduced_sizes: bool,
}

/// The function that C++ hands over to hear of an image.
struct CppCallback(NonNull<c_void>);

impl CppCallback {
    fn call(&self, image: Result<DecodedImage, DecodeFailure>) {
        let Ok(image) = image else {
            // SAFETY: This owns the callback.
            unsafe { web_image_decoder_call(self.0.as_ptr(), None) };
            return;
        };
        let has_frame = image.first_frame.is_some();
        let first_frame = image.first_frame.and_then(ImageFrameHandle::receive);
        let ffi_image = FfiDecodedImage {
            first_frame: first_frame.as_ref().map_or(std::ptr::null(), ImageFrameHandle::as_raw),
            frame_durations: ak::Span::new(&image.frame_durations),
            loop_count: image.loop_count,
            natural_size: libgfx_rust::IntSize {
                width: image.natural_size.width,
                height: image.natural_size.height,
            },
            can_decode_at_reduced_sizes: image.can_decode_at_reduced_sizes,
        };
        let is_usable = first_frame.is_some() == has_frame;
        // SAFETY: This owns the callback, and the image is lent for the call.
        unsafe { web_image_decoder_call(self.0.as_ptr(), is_usable.then_some(&ffi_image)) };
    }
}

impl Drop for CppCallback {
    fn drop(&mut self) {
        // SAFETY: This owns the callback.
        unsafe { web_image_decoder_destroy_callback(self.0.as_ptr()) };
    }
}

/// decode_image() for C++. The ideal size and the limit are null for none.
///
/// # Safety
///
/// The caller must lend the encoded data for the call and hand over the callback, and what the pointers point to must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_image_decoder_decode_image(
    encoded_data: RawSharedMemoryHandle,
    encoded_data_size: u64,
    ideal_size: Option<&libgfx_rust::IntSize>,
    still_frame_byte_limit: Option<&u64>,
    on_decoded: NonNull<c_void>,
) {
    let on_decoded = CppCallback(on_decoded);
    // SAFETY: Guaranteed by the caller.
    let encoded_data = unsafe { AnonymousBuffer::share_lent(encoded_data, encoded_data_size) };
    let ideal_size = ideal_size.map(|size| IntSize {
        width: size.width,
        height: size.height,
    });
    decode_image(
        encoded_data,
        ideal_size,
        still_frame_byte_limit.copied(),
        move |image| on_decoded.call(image),
    );
}
