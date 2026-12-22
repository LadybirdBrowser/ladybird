/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::Client;
use crate::ipc_types::media_server::messages;
use libipc_rust::ChannelEnd;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::ipc_types::picture_feed_client;
use std::rc::Rc;

pub struct RemoteLivePictureSource {
    pub(crate) client: Rc<Client>,
    pub(crate) id: u64,
    on_connection_lost: Box<dyn Fn()>,
}

impl RemoteLivePictureSource {
    pub fn create(client: Rc<Client>, on_connection_lost: Box<dyn Fn()>) -> Rc<Self> {
        let id = client.allocate_id();
        let source = Rc::new(Self {
            client,
            id,
            on_connection_lost,
        });
        source.client.register_live_picture_source(&source);
        source
            .client
            .post(messages::CreateLivePictureSource { picture_source_id: id });
        source
    }

    pub(crate) fn connection_lost(&self) {
        (self.on_connection_lost)();
    }

    pub fn has_lost_connection(&self) -> bool {
        !self.client.is_open()
    }

    pub fn set_feed(&self, pictures: ChannelEnd<{ picture_feed_client::ENDPOINT_MAGIC }>) {
        self.client.post(messages::SetLivePictureSourceFeed {
            picture_source_id: self.id,
            pictures,
        });
    }

    pub fn add_black_picture(&self, size: IntSize) {
        self.client.post(messages::AddBlackPictureToLivePictureSource {
            picture_source_id: self.id,
            size,
        });
    }
}

impl Drop for RemoteLivePictureSource {
    fn drop(&mut self) {
        self.client.unregister_live_picture_source(self.id);
        if self.client.is_open() {
            self.client.post(messages::DestroyLivePictureSource {
                picture_source_id: self.id,
            });
        }
    }
}
