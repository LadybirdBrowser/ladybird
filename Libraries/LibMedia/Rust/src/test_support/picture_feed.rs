/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::Size;
use crate::ipc_types::picture_feed_client;
use crate::ipc_types::picture_feed_client::messages::{FrameCapturedResponse, StreamStarted};
use crate::picture_feed::i420_planes::tight_i420_layout;
use ak::time::MonotonicTime;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{Endpoint, EndpointMessage, MessageHeader, set_request_id};

// A frame that the producer lent. The id is the number of the request that lent it.
pub struct LentFrame {
    pub frame_id: u64,
    pub buffer_index: u32,
    pub captured_at: MonotonicTime,
}

// MediaServer's end of a picture feed, which keeps what the producer sent and releases what a test asks it to.
pub struct PictureFeedReader {
    pub transport: Transport,
    pub starts: Vec<StreamStarted>,
    // The buffers of the last start.
    pub buffers: Vec<SharedMemoryMapping>,
    pub frames: Vec<LentFrame>,
    pub is_disconnected: bool,
}

impl PictureFeedReader {
    pub fn new(transport: Transport) -> Self {
        Self {
            transport,
            starts: Vec::new(),
            buffers: Vec::new(),
            frames: Vec::new(),
            is_disconnected: false,
        }
    }

    pub fn read_arrived(&mut self) {
        self.transport.wait_until_incoming_is_current();
        self.take_incoming(|reader, frame| reader.frames.push(frame));
    }

    // A resize can replace the buffers between two frames in one batch. Inspect each frame while its set is mapped.
    pub fn take_incoming(&mut self, mut on_frame: impl FnMut(&mut Self, LentFrame)) {
        let (messages, is_disconnected) = self.transport.take_incoming();
        self.is_disconnected |= is_disconnected;
        for message in messages {
            let (bytes, attachments) = message.into_parts();
            let frame_id = MessageHeader::read(bytes.as_ref()).unwrap().request_id;
            match picture_feed_client::Endpoint::decode(bytes.as_ref(), attachments).unwrap() {
                picture_feed_client::Message::StreamStarted(started) => {
                    self.buffers = started
                        .buffers
                        .iter()
                        .map(|buffer| buffer.map_read_only().unwrap())
                        .collect();
                    self.starts.push(started);
                }
                picture_feed_client::Message::FrameCaptured(frame) => {
                    let frame = LentFrame {
                        frame_id,
                        buffer_index: frame.buffer_index,
                        captured_at: frame.captured_at,
                    };
                    on_frame(self, frame);
                }
                picture_feed_client::Message::FrameCapturedResponse(_) => unreachable!(),
            }
        }
    }

    // Does nothing once the producer has let go of the reader.
    pub fn release(&self, frame_id: u64) {
        let (mut bytes, attachments) = FrameCapturedResponse.encode_message().unwrap();
        set_request_id(&mut bytes, frame_id);
        let _ = self.transport.post_message(bytes, attachments);
    }

    // The tight I420 picture of the frame, of the size of the last start.
    pub fn picture(&self, frame: &LentFrame) -> Vec<u8> {
        let start = self.starts.last().unwrap();
        let layout = tight_i420_layout(Size::new(start.width, start.height)).unwrap();
        let mut picture = vec![0; layout.byte_count];
        self.buffers[frame.buffer_index as usize]
            .copy_to(0, &mut picture)
            .unwrap();
        picture
    }

    pub fn first_sample(&self, frame: &LentFrame) -> u8 {
        let mut sample = [0u8];
        self.buffers[frame.buffer_index as usize]
            .copy_to(0, &mut sample)
            .unwrap();
        sample[0]
    }
}
