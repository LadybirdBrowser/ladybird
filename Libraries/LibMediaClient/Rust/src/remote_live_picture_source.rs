/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client::{Client, HeldPicture};
use crate::ipc_types::media_server::messages;
use ak::time::MonotonicTime;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libipc_rust::TransportHandle;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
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

    pub fn set_feed(&self, pictures: TransportHandle) {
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

    pub fn add_picture(
        &self,
        captured_at: MonotonicTime,
        metadata: VideoFrameMetadata,
        pixels: AnonymousBuffer,
        held_picture: HeldPicture,
    ) {
        if self.has_lost_connection() {
            return;
        }
        self.client
            .post_held_picture(held_picture, |picture_id| messages::AddPictureToLivePictureSource {
                picture_source_id: self.id,
                picture_id,
                captured_at,
                metadata,
                pixels,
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
