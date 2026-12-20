/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::Client;
use crate::ipc_types::media_server::messages;
use crate::remote_live_picture_source::RemoteLivePictureSource;
use ak::time::MonotonicTime;
use libmedia_rust::codec_id::CodecID;
use std::cell::RefCell;
use std::rc::Rc;

pub type FrameCallback = Box<dyn Fn(bool, MonotonicTime, &[u8])>;

pub struct RemoteVideoEncoder {
    client: RefCell<Option<Rc<Client>>>,
    id: u64,
    on_frame: FrameCallback,
}

impl RemoteVideoEncoder {
    pub fn create(source: &RemoteLivePictureSource, codec_id: CodecID, on_frame: FrameCallback) -> Rc<Self> {
        let client = &source.client;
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
            picture_source_id: source.id,
        });
        encoder
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn request_keyframe(&self) {
        if let Some(client) = self.client.borrow().as_ref() {
            client.post(messages::RequestVideoEncoderKeyframe { encoder_id: self.id });
        }
    }

    pub(crate) fn frame_encoded(&self, is_keyframe: bool, captured_at: MonotonicTime, data: &[u8]) {
        (self.on_frame)(is_keyframe, captured_at, data);
    }

    pub(crate) fn connection_lost(&self) {
        self.client.borrow_mut().take();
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
