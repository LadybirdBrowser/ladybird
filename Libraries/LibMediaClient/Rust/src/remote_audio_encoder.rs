/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::Client;
use crate::encoded_audio_receiver::{EncodedAudioReceiver, PacketCallback};
use crate::ipc_types::media_server::messages;
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use libmedia_rust::codec_id::CodecID;
use std::rc::Rc;
use std::sync::Arc;

pub struct RemoteAudioEncoder {
    client: Rc<Client>,
    pub(crate) id: u64,
    _receiver: Arc<EncodedAudioReceiver>,
    on_refused: Box<dyn Fn()>,
}

impl RemoteAudioEncoder {
    pub fn create(
        source: &RemoteLiveAudioSource,
        codec_id: CodecID,
        on_packet: PacketCallback,
        on_refused: Box<dyn Fn()>,
    ) -> std::io::Result<Rc<Self>> {
        let (receiver, packets) = EncodedAudioReceiver::create(on_packet)?;
        let client = &source.client;
        let id = client.allocate_id();
        let encoder = Rc::new(Self {
            client: client.clone(),
            id,
            _receiver: receiver,
            on_refused,
        });
        client.register_audio_encoder(&encoder);
        client.post(messages::CreateAudioEncoder {
            encoder_id: id,
            codec_id,
            audio_source_id: source.id,
            packets,
        });
        Ok(encoder)
    }

    pub(crate) fn refused(&self) {
        (self.on_refused)();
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
