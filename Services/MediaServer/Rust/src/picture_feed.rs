/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::picture_feed_client::{self, messages};
use crate::ipc_types::picture_feed_server;
use crate::live_picture_source::{LivePictureSource, MappedPicture, PicturePacking};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::wire::Misbehavior;
use libipc_rust::{ChannelEnd, DispatcherSlot, Reply};
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::picture_feed::picture_format::{PictureColor, PictureLayout};
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

const MAXIMUM_BUFFERS: usize = 8;

type FeedDispatcher = DispatcherSlot<picture_feed_client::Endpoint, picture_feed_server::Endpoint>;

pub(crate) struct PictureFeed {
    dispatcher: FeedDispatcher,
    handler: RefCell<FeedHandler>,
}

struct FeedHandler {
    source: Weak<LivePictureSource>,
    buffers: Option<Vec<MappedPicture>>,
}

impl PictureFeed {
    pub(crate) fn connect(
        event_loop: EventLoopHandle,
        pictures: ChannelEnd<{ picture_feed_client::ENDPOINT_MAGIC }>,
        source: Weak<LivePictureSource>,
    ) -> Option<Rc<Self>> {
        let transport = match pictures.into_transport() {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("MediaServer: Unable to connect to a picture feed: {}", error);
                return None;
            }
        };
        Some(Rc::new_cyclic(|feed| {
            let feed = LoopBoundWeak::<Self>::new(event_loop, feed.clone());
            let (_, dispatcher) = FeedDispatcher::connect(transport, move || {
                feed.post(|feed| {
                    feed.dispatcher.dispatch_arrived(&mut *feed.handler.borrow_mut());
                });
            });
            Self {
                dispatcher,
                handler: RefCell::new(FeedHandler { source, buffers: None }),
            }
        }))
    }
}

impl picture_feed_client::Handler for FeedHandler {
    fn stream_started(&mut self, message: messages::StreamStarted) -> Result<(), Misbehavior> {
        if message.buffers.is_empty() || message.buffers.len() > MAXIMUM_BUFFERS {
            return Err(Misbehavior("Invalid picture buffer count"));
        }
        // The CameraServer converts RGB into limited range by the BT.601 matrix, and YUV from a camera is taken to be the
        // same. BGRA is kept as planes of full-range RGB, so that the picture loses nothing unless it is encoded.
        let (packing, subsampling, matrix_coefficients, range) = match message.layout {
            PictureLayout::I420 if message.pitch == 0 => (
                PicturePacking::Adjacent,
                Subsampling::yuv420(),
                MatrixCoefficients::BT601,
                VideoFullRangeFlag::Studio,
            ),
            PictureLayout::I420 => return Err(Misbehavior("I420 picture with a pitch")),
            PictureLayout::Bgra => (
                PicturePacking::Bgra {
                    pitch: message.pitch as usize,
                },
                Subsampling::yuv444(),
                MatrixCoefficients::Identity,
                VideoFullRangeFlag::Full,
            ),
        };
        let (color_primaries, transfer_characteristics) = match message.color {
            PictureColor::Unspecified => (ColorPrimaries::Unspecified, TransferCharacteristics::Unspecified),
            PictureColor::Srgb => (ColorPrimaries::BT709, TransferCharacteristics::SRGB),
        };
        let metadata = VideoFrameMetadata {
            size: IntSize::new(message.width as i32, message.height as i32),
            bit_depth: 8,
            subsampling,
            color_metadata: ColorMetadata {
                cicp: CodingIndependentCodePoints::new(
                    color_primaries,
                    transfer_characteristics,
                    matrix_coefficients,
                    range,
                ),
                ..Default::default()
            },
            ..Default::default()
        };
        if !metadata.is_valid() {
            return Err(Misbehavior("Invalid picture size"));
        }
        let mut buffers = Vec::with_capacity(message.buffers.len());
        for pixels in message.buffers {
            buffers.push(MappedPicture::new(&metadata, pixels, packing)?);
        }
        self.buffers = Some(buffers);
        Ok(())
    }

    fn frame_captured(
        &mut self,
        message: messages::FrameCaptured,
        reply: Reply<messages::FrameCapturedResponse>,
    ) -> Result<(), Misbehavior> {
        let buffers = self
            .buffers
            .as_ref()
            .ok_or(Misbehavior("Picture before stream start"))?;
        let picture = buffers
            .get(message.buffer_index as usize)
            .ok_or(Misbehavior("Invalid picture buffer index"))?;
        if let Some(source) = self.source.upgrade() {
            source.add_picture(message.captured_at, picture);
        }
        reply.send(messages::FrameCapturedResponse);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.buffers.take();
    }
}
