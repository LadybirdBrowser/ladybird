/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::Client;
use crate::ipc_types::media_server::messages;
use crate::live_audio_feed::LiveAudioFeed;
use std::rc::Rc;
use std::sync::Arc;

pub struct RemoteLiveAudioSource {
    pub(crate) client: Rc<Client>,
    pub(crate) id: u64,
    pub(crate) feed: Arc<LiveAudioFeed>,
    on_connection_lost: Box<dyn Fn()>,
}

impl RemoteLiveAudioSource {
    pub fn create(client: Rc<Client>, on_connection_lost: Box<dyn Fn()>) -> std::io::Result<Rc<Self>> {
        let (feed, samples) = LiveAudioFeed::create()?;
        let id = client.allocate_id();
        let source = Rc::new(Self {
            client,
            id,
            feed,
            on_connection_lost,
        });
        source.client.register_live_audio_source(&source);
        source.client.post(messages::CreateLiveAudioSource {
            audio_source_id: id,
            samples,
        });
        Ok(source)
    }

    pub(crate) fn connection_lost(&self) {
        (self.on_connection_lost)();
    }
}

impl Drop for RemoteLiveAudioSource {
    fn drop(&mut self) {
        self.client.unregister_live_audio_source(self.id);
        if self.client.is_open() {
            self.client.post(messages::DestroyLiveAudioSource {
                audio_source_id: self.id,
            });
        }
    }
}
