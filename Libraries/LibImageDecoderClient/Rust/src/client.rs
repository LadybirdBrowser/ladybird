/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A connection to an ImageDecoder, which has it decode images for the thread that made it.
//!
//! The decoder parses untrusted images, so what it answers is checked rather than trusted.

use crate::frame::DecodedImageFrame;
use crate::image::IntSize;
use crate::ipc_types::image_decoder_server::messages;
use crate::ipc_types::{
    IPC_BufferCopiedOnReceipt, ImageDecoder_FrameResult, ImageDecoder_ImageData, ImageDecoder_ImageResult,
    image_decoder_client, image_decoder_server,
};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::Transport;
use libipc_rust::wire::{AsyncMessage, EndpointMessage, Utf8String};
use libipc_rust::{CallError, CallId, ChannelEnd, Connection, DispatcherSlot};
use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub type DecodedImage = ImageDecoder_ImageData;

/// The end of a channel that the decoder takes up.
pub type ServerEnd = ChannelEnd<{ image_decoder_server::ENDPOINT_MAGIC }>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeFailure {
    /// The decoder is gone, and with it everything it was asked for.
    Disconnected,
    /// What the decoder said, or what is wrong with its answer.
    Failed(Cow<'static, str>),
}

impl fmt::Display for DecodeFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => formatter.write_str("The image decoder is gone"),
            Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

impl image_decoder_client::Handler for Rc<Client> {
    fn peer_disconnected(&mut self) {
        self.die();
    }
}

/// A copy of the bytes of an image file for the decoder, which holds nothing if there is no memory for them. The decoder refuses
/// such a buffer.
pub fn share_encoded_data(bytes: &[u8]) -> AnonymousBuffer {
    AnonymousBuffer::create_with_bytes(bytes).unwrap_or_else(|error| {
        ak::dbgln!("Could not share the data of an image: {error}");
        AnonymousBuffer::empty()
    })
}

pub struct Client {
    connection: Arc<Connection<image_decoder_client::Endpoint, image_decoder_server::Endpoint>>,
    dispatcher: DispatcherSlot<image_decoder_client::Endpoint, image_decoder_server::Endpoint>,
    event_loop: EventLoopHandle,
    on_death: Cell<Option<Box<dyn FnOnce()>>>,
}

impl Client {
    /// `on_death` is called once the decoder is gone, before the decodes it was asked for fail. A client that is dropped
    /// calls nothing anymore.
    pub fn new(transport: Transport, event_loop: EventLoopHandle, on_death: impl FnOnce() + 'static) -> Rc<Self> {
        Rc::new_cyclic(|client: &Weak<Self>| {
            let client = LoopBoundWeak::new(event_loop.clone(), client.clone());
            let (connection, dispatcher) = DispatcherSlot::connect(transport, move || {
                client.post(|client| {
                    let mut handler = Rc::clone(&client);
                    client.dispatcher.dispatch_arrived(&mut handler);
                });
            });
            Self {
                connection,
                dispatcher,
                event_loop,
                on_death: Cell::new(Some(Box::new(on_death))),
            }
        })
    }

    /// Closes the connection, as if the decoder was gone.
    pub fn shutdown(&self) {
        self.die();
        self.dispatcher.close();
    }

    fn die(&self) {
        if let Some(on_death) = self.on_death.take() {
            on_death();
        }
    }

    /// Whether the decoder has answered everything it was asked for.
    pub fn is_idle(&self) -> bool {
        self.connection.unanswered_request_count() == 0
    }

    fn post<M: EndpointMessage<Endpoint = image_decoder_server::Endpoint>>(&self, message: M) {
        // One that cannot be sent is for a decoder that is gone.
        let _ = self.connection.post(message);
    }

    /// Has `on_response` hear of the answer on a later turn, unless the call is cancelled.
    fn call<Request: AsyncMessage<Endpoint = image_decoder_server::Endpoint>>(
        &self,
        request: Request,
        on_response: impl FnOnce(Result<Request::Response, CallError>) + 'static,
    ) -> Option<CallId> {
        match self.connection.call_local(request, on_response) {
            Ok(call) => Some(call),
            Err(unsent_call) => {
                self.event_loop.deferred_invoke_local(move || unsent_call.fail());
                None
            }
        }
    }

    /// The decoder and `on_response` hear nothing more of the request.
    pub fn cancel(&self, call: CallId) {
        self.connection.cancel_call(call);
    }

    /// An image that can be decoded at reduced sizes is decoded at the smallest one that still covers the ideal size, if
    /// there is one. With a limit, a still image whose frame would take up that many bytes or more is answered from its
    /// header, without its frame.
    pub fn decode_image(
        &self,
        encoded_data: AnonymousBuffer,
        ideal_size: Option<IntSize>,
        still_frame_byte_limit: Option<u64>,
        premultiply_alpha: bool,
        on_decoded: impl FnOnce(Result<DecodedImage, DecodeFailure>) + 'static,
    ) -> Option<CallId> {
        let request = messages::DecodeImage {
            data: IPC_BufferCopiedOnReceipt::ToSend(encoded_data),
            ideal_size,
            still_frame_byte_limit,
            premultiply_alpha,
        };
        self.call(request, move |response| {
            on_decoded(
                response
                    .map_err(|_| DecodeFailure::Disconnected)
                    .and_then(|response| checked_image(response.result, still_frame_byte_limit.is_some())),
            );
        })
    }

    /// Waits for the first frame of an image at its full size.
    pub fn decode_first_frame_synchronously(
        &self,
        encoded_data: AnonymousBuffer,
        premultiply_alpha: bool,
    ) -> Result<DecodedImageFrame, DecodeFailure> {
        let request = messages::DecodeFirstFrameSynchronously {
            premultiply_alpha,
            data: IPC_BufferCopiedOnReceipt::ToSend(encoded_data),
        };
        let response = self
            .connection
            .request(request)
            .map_err(|_| DecodeFailure::Disconnected)?;
        checked_image(response.result, false)?.first_frame.ok_or(MALFORMED)
    }

    pub fn open_animation(&self, animation_id: u64, encoded_data: AnonymousBuffer) {
        self.post(messages::OpenAnimation {
            animation_id,
            data: IPC_BufferCopiedOnReceipt::ToSend(encoded_data),
        });
    }

    pub fn close_animation(&self, animation_id: u64) {
        self.post(messages::CloseAnimation { animation_id });
    }

    /// The frames come at 1/reduction_denominator of the size of the image, see `IntSize::reduced()`. There can be fewer of
    /// them than were asked for.
    pub fn decode_animation_frames(
        &self,
        animation_id: u64,
        start_frame_index: u32,
        count: u32,
        reduction_denominator: u8,
        on_decoded: impl FnOnce(Result<Vec<DecodedImageFrame>, DecodeFailure>) + 'static,
    ) -> Option<CallId> {
        let request = messages::DecodeAnimationFrames {
            animation_id,
            start_frame_index,
            count,
            reduction_denominator,
        };
        self.call(request, move |response| {
            on_decoded(
                response
                    .map_err(|_| DecodeFailure::Disconnected)
                    .and_then(|response| match response.result {
                        ImageDecoder_FrameResult::Decoded(frames) => Ok(frames),
                        ImageDecoder_FrameResult::Failed(reason) => Err(failure_told_by_decoder(&reason)),
                    }),
            );
        })
    }

    /// Has the decoder take the end of the channel as a further client, which goes along with this one.
    pub fn connect_frame_client(&self, client: ServerEnd) {
        self.post(messages::ConnectFrameClient { client });
    }
}

const MALFORMED: DecodeFailure = DecodeFailure::Failed(Cow::Borrowed("The image decoder gave a malformed answer"));

fn failure_told_by_decoder(reason: &Utf8String) -> DecodeFailure {
    DecodeFailure::Failed(String::from_utf8_lossy(reason.as_bytes()).into_owned().into())
}

/// Every image has a frame, and only that of a still image is left out.
fn checked_image(result: ImageDecoder_ImageResult, may_leave_out_frame: bool) -> Result<DecodedImage, DecodeFailure> {
    let image = match result {
        ImageDecoder_ImageResult::Decoded(image) => image,
        ImageDecoder_ImageResult::Failed(reason) => return Err(failure_told_by_decoder(&reason)),
    };
    let is_well_formed = match image.first_frame {
        Some(_) => !image.frame_durations.is_empty(),
        None => {
            may_leave_out_frame
                && image.frame_durations.len() == 1
                && image.natural_size.byte_count_of_bitmap().is_some()
        }
    };
    if is_well_formed { Ok(image) } else { Err(MALFORMED) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_frame_of_a_still_image_is_left_out_and_only_if_it_may() {
        let is_accepted = |frame_durations: &[u32], size: i32, may_leave_out_frame| {
            let image = DecodedImage {
                first_frame: None,
                frame_durations: frame_durations.to_vec(),
                loop_count: 0,
                natural_size: IntSize {
                    width: size,
                    height: size,
                },
                can_decode_at_reduced_sizes: false,
            };
            checked_image(ImageDecoder_ImageResult::Decoded(image), may_leave_out_frame).is_ok()
        };
        assert!(is_accepted(&[0], 100, true));
        assert!(!is_accepted(&[0], 100, false));
        assert!(!is_accepted(&[10, 20], 100, true));
        assert!(!is_accepted(&[], 100, true));
        for size_that_no_bitmap_has in [0, 50_000, 70_000] {
            assert!(!is_accepted(&[0], size_that_no_bitmap_has, true));
        }
    }
}
