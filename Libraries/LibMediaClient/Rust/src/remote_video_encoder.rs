/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::{Client, HeldPicture};
use crate::ipc_types::media_server::messages;
use ak::time::MonotonicTime;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use std::cell::RefCell;
use std::rc::Rc;

pub type FrameCallback = Box<dyn Fn(bool, MonotonicTime, &[u8])>;

pub struct RemoteVideoEncoder {
    client: RefCell<Option<Rc<Client>>>,
    id: u64,
    on_frame: FrameCallback,
}

impl RemoteVideoEncoder {
    pub fn create(client: Rc<Client>, codec_id: CodecID, on_frame: FrameCallback) -> Rc<Self> {
        let id = client.allocate_id();
        let encoder = Rc::new(Self {
            client: RefCell::new(Some(client.clone())),
            id,
            on_frame,
        });
        client.register_video_encoder(&encoder);
        client.post(messages::CreateVideoEncoder {
            encoder_id: id,
            codec_id,
        });
        encoder
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn encode(
        &self,
        captured_at: MonotonicTime,
        as_keyframe: bool,
        metadata: VideoFrameMetadata,
        pixels: AnonymousBuffer,
        held_picture: HeldPicture,
    ) {
        let client = self.client.borrow().clone();
        let Some(client) = client.filter(|client| client.is_open()) else {
            return;
        };
        client.post_held_picture(held_picture, |picture_id| messages::EncodeVideoPicture {
            encoder_id: self.id,
            picture_id,
            captured_at,
            as_keyframe,
            metadata,
            pixels,
        });
    }

    pub(crate) fn frame_encoded(&self, is_keyframe: bool, captured_at: MonotonicTime, data: &[u8]) {
        (self.on_frame)(is_keyframe, captured_at, data);
    }

    pub(crate) fn connection_lost(&self) {
        self.client.borrow_mut().take();
    }

    pub fn has_lost_connection(&self) -> bool {
        self.client.borrow().as_ref().is_none_or(|client| !client.is_open())
    }
}

impl Drop for RemoteVideoEncoder {
    fn drop(&mut self) {
        if let Some(client) = self.client.get_mut().take() {
            client.unregister_video_encoder(self.id);
            if client.is_open() {
                client.post(messages::DestroyVideoEncoder { encoder_id: self.id });
            }
        }
    }
}
