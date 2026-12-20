/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::camera_picture_client::{self, messages};
use crate::ipc_types::camera_picture_server::{self, messages::ReleaseFrame};
use crate::live_picture_source::{LivePictureBuffer, LivePictureSource, MappedPicture, PlanePacking};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatcherSlot, TransportHandle};
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

// The CameraServer converts RGB into limited range by the BT.601 matrix, and YUV from a camera is taken to be the same.
const CAMERA_PICTURE_CODE_POINTS: CodingIndependentCodePoints = CodingIndependentCodePoints::new(
    ColorPrimaries::Unspecified,
    TransferCharacteristics::Unspecified,
    MatrixCoefficients::BT601,
    VideoFullRangeFlag::Studio,
);

const MAXIMUM_BUFFERS: usize = 8;

type CameraConnection = Connection<camera_picture_client::Endpoint, camera_picture_server::Endpoint>;
type CameraDispatcher = DispatcherSlot<camera_picture_client::Endpoint, camera_picture_server::Endpoint>;

pub(crate) struct CameraFeed {
    source: Weak<LivePictureSource>,
    connection: Arc<CameraConnection>,
    dispatcher: CameraDispatcher,
    buffers: RefCell<Option<Vec<MappedPicture>>>,
}

impl CameraFeed {
    pub(crate) fn connect(
        event_loop: EventLoopHandle,
        pictures: TransportHandle,
        source: Weak<LivePictureSource>,
    ) -> Option<Rc<Self>> {
        let transport = match Transport::from_handle(pictures.0) {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("MediaServer: Unable to connect to a camera stream: {}", error);
                return None;
            }
        };
        Some(Rc::new_cyclic(|feed| {
            let feed = LoopBoundWeak::<Self>::new(event_loop, feed.clone());
            let (connection, dispatcher) = CameraDispatcher::connect(transport, move || {
                feed.post(|feed| {
                    feed.dispatcher.dispatch_arrived(&mut feed.clone());
                });
            });
            Self {
                source,
                connection,
                dispatcher,
                buffers: RefCell::default(),
            }
        }))
    }
}

impl camera_picture_client::Handler for Rc<CameraFeed> {
    fn stream_started(&mut self, message: messages::StreamStarted) -> Result<(), Misbehavior> {
        if self.buffers.borrow().is_some() {
            return Err(Misbehavior("Camera stream started twice"));
        }
        if message.buffers.is_empty() || message.buffers.len() > MAXIMUM_BUFFERS {
            return Err(Misbehavior("Invalid camera buffer count"));
        }
        let metadata = VideoFrameMetadata {
            size: IntSize::new(message.width as i32, message.height as i32),
            bit_depth: 8,
            subsampling: Subsampling::yuv420(),
            color_metadata: ColorMetadata {
                cicp: CAMERA_PICTURE_CODE_POINTS,
                ..Default::default()
            },
            ..Default::default()
        };
        if !metadata.is_valid() {
            return Err(Misbehavior("Invalid camera picture size"));
        }
        let mut buffers = Vec::with_capacity(message.buffers.len());
        for pixels in message.buffers {
            buffers.push(LivePictureBuffer::new(&metadata, pixels, PlanePacking::Adjacent)?.map()?);
        }
        self.buffers.replace(Some(buffers));
        Ok(())
    }

    fn frame_captured(&mut self, message: messages::FrameCaptured) -> Result<(), Misbehavior> {
        let buffers = self.buffers.borrow();
        let buffers = buffers
            .as_ref()
            .ok_or(Misbehavior("Camera picture before stream start"))?;
        let picture = buffers
            .get(message.buffer_index as usize)
            .ok_or(Misbehavior("Invalid camera buffer index"))?;
        if let Some(source) = self.source.upgrade() {
            source.add_picture(message.captured_at, picture);
        }
        let _ = self.connection.post(ReleaseFrame {
            buffer_index: message.buffer_index,
        });
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.buffers.take();
    }
}
