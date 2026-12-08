/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::MAX_CODED_BYTES_PER_MESSAGE;
use crate::callback_slot::CallbackSlot;
use crate::client::Client;
use crate::ipc_types::media_server;
use std::rc::Rc;

pub type DataRequestCallback = Rc<dyn Fn(Option<u64>)>;

// The renderer's end of a media stream that the media server demuxes: bytes go to the server as they arrive, and the
// server asks for the offset it needs next.
pub struct RemoteMediaStream {
    client: Option<Rc<Client>>,
    id: u64,
    data_request_callback: CallbackSlot<DataRequestCallback>,
}

impl RemoteMediaStream {
    pub fn create() -> Rc<Self> {
        let client = match Client::acquire() {
            Ok(client) => client,
            Err(error) => {
                ak::dbgln!("MediaClient: Could not reach the media server for a media stream: {error}");
                return Rc::new(Self::new(None, 0));
            }
        };
        let stream = Rc::new(Self::new(Some(Rc::clone(&client)), client.allocate_id()));
        client.register_media_stream(&stream);
        client.post(media_server::messages::CreateMediaStream { stream_id: stream.id() });
        stream
    }

    fn new(client: Option<Rc<Client>>, id: u64) -> Self {
        Self {
            client,
            id,
            data_request_callback: CallbackSlot::new(),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn open_client(&self) -> Option<&Rc<Client>> {
        self.client.as_ref().filter(|client| client.is_open())
    }

    pub fn set_data_request_callback(&self, callback: Option<DataRequestCallback>) {
        let previous_callback = self.data_request_callback.replace(callback);
        drop(previous_callback);
    }

    pub fn add_chunk_at(&self, offset: u64, bytes: &[u8]) {
        let Some(client) = self.open_client() else {
            return;
        };
        let mut piece_start: u64 = 0;
        for piece in bytes.chunks(MAX_CODED_BYTES_PER_MESSAGE) {
            client.post(media_server::messages::AddMediaStreamChunk {
                stream_id: self.id,
                offset: offset.wrapping_add(piece_start),
                data: piece.to_vec(),
            });
            piece_start = piece_start.wrapping_add(piece.len() as u64);
        }
    }

    pub fn set_expected_size(&self, size: u64) {
        if let Some(client) = self.open_client() {
            client.post(media_server::messages::SetMediaStreamExpectedSize {
                stream_id: self.id,
                size,
            });
        }
    }

    pub fn set_may_idle(&self, may_idle: bool) {
        if let Some(client) = self.open_client() {
            client.post(media_server::messages::SetMediaStreamMayIdle {
                stream_id: self.id,
                may_idle,
            });
        }
    }

    pub fn close(&self) {
        if let Some(client) = self.open_client() {
            client.post(media_server::messages::CloseMediaStream { stream_id: self.id });
        }
    }

    pub(crate) fn data_requested(&self, offset: Option<u64>) {
        if let Some(data_request_callback) = self.data_request_callback.get() {
            data_request_callback(offset);
        }
    }
}

impl Drop for RemoteMediaStream {
    fn drop(&mut self) {
        let Some(client) = &self.client else {
            return;
        };
        client.unregister_media_stream(self.id);
        if client.is_open() {
            client.post(media_server::messages::DestroyMediaStream { stream_id: self.id });
        }
    }
}
