/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image decoder of each WebContent process, which the core asks for the images that the process registered. The process
//! hands over a channel to it once the core has something to decode, and another one after losing the decoder.

use super::CompositorCore;
use super::animated_image::FRAMES_PER_REQUEST;
use crate::host::{Host, WebContentClientId};
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::RequestImageDecoderChannel;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::core_event_loop::CoreEventLoop;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::{Client, DecodeFailure, DecodedImage};
use libimagedecoderclient_rust::frame::DecodedImageFrame;
use libimagedecoderclient_rust::image::IntSize as SizeForDecoder;
use libipc_rust::CallId;
use libipc_rust::transport::Transport;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub enum ImageDecoderEvent {
    /// Whatever the decoder was asked for ends without an answer.
    DecoderIsGone,
    StillImageWasDecoded {
        id: u64,
        /// The size it was to be decoded at.
        size: IntSize,
        image: Result<DecodedImage, DecodeFailure>,
    },
    AnimationFramesWereDecoded {
        id: u64,
        frames: Result<Vec<DecodedImageFrame>, DecodeFailure>,
    },
}

/// Hears of the events on turns of the event loop of their own.
pub type ImageDecoderEventReceiver = Rc<dyn Fn(ImageDecoderEvent)>;

struct ConnectedDecoder {
    client: Rc<Client>,
    event_receiver: ImageDecoderEventReceiver,
    has_answered: bool,
    decodes_of_still_images: HashMap<u64, Option<CallId>>,
    /// The animations that the decoder has open, each with the last frames that it was asked for.
    open_animations: HashMap<u64, Option<CallId>>,
}

#[derive(Default)]
pub(super) struct ImageDecoders {
    /// None for a client that was asked for a channel to its decoder.
    decoders: RefCell<HashMap<WebContentClientId, Option<ConnectedDecoder>>>,
}

fn size_for_decoder(size: IntSize) -> SizeForDecoder {
    SizeForDecoder {
        width: size.width,
        height: size.height,
    }
}

/// The size of an image decoded at 1/`reduction_denominator` of `natural_size`.
pub(super) fn reduced_size(natural_size: IntSize, reduction_denominator: u8) -> IntSize {
    let SizeForDecoder { width, height } = size_for_decoder(natural_size).reduced(reduction_denominator);
    IntSize { width, height }
}

/// The denominator of the reduction that decodes an image of the natural size to pixels of the size, if one does.
pub(super) fn reduction_denominator_giving(size_of_pixels: IntSize, natural_size: IntSize) -> Option<u8> {
    size_for_decoder(natural_size).reduction_denominator_giving(size_for_decoder(size_of_pixels))
}

impl ImageDecoders {
    /// Calls `ask` with the decoder of the client. If there is none, asks the client for a channel to one, whose arrival has
    /// the core look at the images of the client again.
    fn ask_decoder(&self, client: WebContentClientId, host: &Host, ask: impl FnOnce(&mut ConnectedDecoder)) -> bool {
        let mut decoders = self.decoders.borrow_mut();
        let decoder = decoders.entry(client).or_insert_with(|| {
            host.post_to_web_content(client, RequestImageDecoderChannel {});
            None
        });
        decoder.as_mut().map(ask).is_some()
    }

    /// Answers whether there is a decoder that was asked.
    #[must_use]
    pub(super) fn decode_still_image(
        &self,
        client: WebContentClientId,
        host: &Host,
        id: u64,
        encoded_data: &AnonymousBuffer,
        size: IntSize,
    ) -> bool {
        self.ask_decoder(client, host, |decoder| {
            let event_receiver = decoder.event_receiver.clone();
            let call = decoder.client.decode_image(
                encoded_data.share(),
                Some(size_for_decoder(size)),
                None,
                true,
                move |image| {
                    event_receiver(ImageDecoderEvent::StillImageWasDecoded { id, size, image });
                },
            );
            decoder.decodes_of_still_images.insert(id, call);
        })
    }

    /// The core hears nothing more of the decode it asked for.
    pub(super) fn cancel_decode_of_still_image(&self, client: WebContentClientId, id: u64) {
        self.with_connected(client, |decoder| {
            if let Some(call) = decoder.decodes_of_still_images.remove(&id).flatten() {
                decoder.client.cancel(call);
            }
        });
    }

    /// Opens the animation if it is not open. Answers whether there is a decoder that was asked.
    #[must_use]
    pub(super) fn decode_frames_of_animated_image(
        &self,
        client: WebContentClientId,
        host: &Host,
        id: u64,
        encoded_data: &AnonymousBuffer,
        start_frame_index: u32,
        reduction_denominator: u8,
    ) -> bool {
        self.ask_decoder(client, host, |decoder| {
            let last_call = decoder.open_animations.entry(id).or_insert_with(|| {
                decoder.client.open_animation(id, encoded_data.share());
                None
            });
            let event_receiver = decoder.event_receiver.clone();
            *last_call = decoder.client.decode_animation_frames(
                id,
                start_frame_index,
                FRAMES_PER_REQUEST,
                reduction_denominator,
                move |frames| event_receiver(ImageDecoderEvent::AnimationFramesWereDecoded { id, frames }),
            );
        })
    }

    /// The core hears nothing more of the frames it asked for.
    pub(super) fn close_animation(&self, client: WebContentClientId, id: u64) {
        self.with_connected(client, |decoder| {
            if let Some(last_call) = decoder.open_animations.remove(&id) {
                if let Some(call) = last_call {
                    decoder.client.cancel(call);
                }
                decoder.client.close_animation(id);
            }
        });
    }

    pub(super) fn has_animation_open(&self, client: WebContentClientId, id: u64) -> bool {
        self.with_connected(client, |decoder| decoder.open_animations.contains_key(&id))
            .unwrap_or(false)
    }

    pub(super) fn is_in_use(&self, client: WebContentClientId) -> bool {
        self.with_connected(client, |decoder| {
            !decoder.decodes_of_still_images.is_empty() || !decoder.open_animations.is_empty()
        })
        .unwrap_or(false)
    }

    pub(super) fn forget_client(&self, client: WebContentClientId) {
        self.decoders.borrow_mut().remove(&client);
    }

    fn with_connected<R>(
        &self,
        client: WebContentClientId,
        callback: impl FnOnce(&mut ConnectedDecoder) -> R,
    ) -> Option<R> {
        let mut decoders = self.decoders.borrow_mut();
        Some(callback(decoders.get_mut(&client)?.as_mut()?))
    }
}

/// The decoder parses untrusted data, so its answer is only taken for what it was asked for.
fn frame_of_still_image(
    image: Result<DecodedImage, DecodeFailure>,
    size: IntSize,
) -> Result<ImageFrameHandle, DecodeFailure> {
    let image = image?;
    let frame = image.first_frame.filter(|_| image.frame_durations.len() == 1);
    let frame = frame.ok_or(DecodeFailure::Failed("Not a still image".into()))?;
    let frame =
        ImageFrameHandle::receive(frame).ok_or(DecodeFailure::Failed("Not a frame that can be shown".into()))?;
    if frame.size() != size {
        return Err(DecodeFailure::Failed("Not of the size asked for".into()));
    }
    Ok(frame)
}

impl CompositorCore {
    /// The channel replaces the one that the client handed over before.
    pub fn connect_image_decoder(
        &self,
        client: WebContentClientId,
        transport: std::io::Result<Transport>,
        event_receiver: ImageDecoderEventReceiver,
    ) {
        let _entered = self.enter();

        let transport = match transport {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("Compositor: Could not take up an image decoder channel: {error}");
                // The core may ask for another one.
                let mut decoders = self.image_decoders.decoders.borrow_mut();
                decoders.retain(|&other_client, decoder| other_client != client || decoder.is_some());
                return;
            }
        };
        let on_death = event_receiver.clone();
        let decoder = Client::new(transport, CoreEventLoop::current(), move || {
            on_death(ImageDecoderEvent::DecoderIsGone);
        });
        self.set_image_decoder(
            client,
            Some(ConnectedDecoder {
                client: decoder,
                event_receiver,
                has_answered: false,
                decodes_of_still_images: HashMap::new(),
                open_animations: HashMap::new(),
            }),
        );
    }

    fn set_image_decoder(&self, client: WebContentClientId, connected: Option<ConnectedDecoder>) {
        let last_one = {
            let mut decoders = self.image_decoders.decoders.borrow_mut();
            match connected {
                Some(connected) => decoders.insert(client, Some(connected)),
                None => decoders.remove(&client),
            }
            .flatten()
        };
        self.animated_images_lose_decoder(client);
        self.still_images_lose_decoder(client, last_one.is_some_and(|last_one| last_one.has_answered));
    }

    pub fn apply_image_decoder_event(&self, client: WebContentClientId, event: ImageDecoderEvent, now: MonotonicTime) {
        // Losing the decoder ends all of its decodes together.
        if let ImageDecoderEvent::StillImageWasDecoded {
            image: Err(DecodeFailure::Disconnected),
            ..
        }
        | ImageDecoderEvent::AnimationFramesWereDecoded {
            frames: Err(DecodeFailure::Disconnected),
            ..
        } = event
        {
            return;
        }
        let _entered = self.enter();

        match event {
            ImageDecoderEvent::DecoderIsGone => self.set_image_decoder(client, None),
            ImageDecoderEvent::StillImageWasDecoded { id, size, image } => {
                self.image_decoders.with_connected(client, |decoder| {
                    decoder.has_answered = true;
                    decoder.decodes_of_still_images.remove(&id);
                });
                let frame = frame_of_still_image(image, size)
                    .inspect_err(|error| ak::dbgln!("Compositor: Could not decode a still image: {error}"))
                    .ok();
                if self.still_image_was_decoded(client, id, frame.is_some())
                    && let Some(frame) = &frame
                {
                    self.show_pixels_of_image(client, id, frame, true, now);
                }
            }
            ImageDecoderEvent::AnimationFramesWereDecoded { id, frames } => {
                self.image_decoders
                    .with_connected(client, |decoder| decoder.has_answered = true);
                let frames = frames.unwrap_or_default().into_iter();
                let frames = frames.map_while(ImageFrameHandle::receive).collect();
                self.animated_image_frames_decoded(client, id, frames, now);
            }
        }
        self.finish_entry(now);
    }

    /// Images made from the pixels that the image had can be forgotten, where none is about to take their place.
    pub(super) fn show_pixels_of_image(
        &self,
        client: WebContentClientId,
        id: u64,
        frame: &ImageFrameHandle,
        forgets_images_of_old_pixels: bool,
        now: MonotonicTime,
    ) {
        for context_id in self
            .raster
            .replace_pixels_of_image(client, id, Some(frame), forgets_images_of_old_pixels)
        {
            self.present_changed_live_content(context_id, now);
        }
    }
}
