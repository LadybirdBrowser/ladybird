/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::Client;
use crate::ipc_types::media_server::messages;
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use libmedia_rust::codec_id::CodecID;
use std::rc::Rc;

pub type FrameCallback = Box<dyn Fn(u64, &[u8])>;

pub struct RemoteAudioEncoder {
    client: Rc<Client>,
    pub(crate) id: u64,
    on_frame: FrameCallback,
    on_refused: Box<dyn Fn()>,
}

impl RemoteAudioEncoder {
    pub fn create(
        source: &RemoteLiveAudioSource,
        codec_id: CodecID,
        on_frame: FrameCallback,
        on_refused: Box<dyn Fn()>,
    ) -> Rc<Self> {
        let client = &source.client;
        let id = client.allocate_id();
        let encoder = Rc::new(Self {
            client: client.clone(),
            id,
            on_frame,
            on_refused,
        });
        client.register_audio_encoder(&encoder);
        client.post(messages::CreateAudioEncoder {
            encoder_id: id,
            codec_id,
            audio_source_id: source.id,
        });
        encoder
    }

    pub(crate) fn refused(&self) {
        (self.on_refused)();
    }

    pub(crate) fn frame_encoded(&self, first_sample_index: u64, data: &[u8]) {
        (self.on_frame)(first_sample_index, data);
    }
}

impl Drop for RemoteAudioEncoder {
    fn drop(&mut self) {
        self.client.unregister_audio_encoder(self.id);
        if self.client.is_open() {
            self.client.post(messages::DestroyAudioEncoder { encoder_id: self.id });
        }
    }
}
