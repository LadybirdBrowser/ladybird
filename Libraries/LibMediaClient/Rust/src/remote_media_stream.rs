/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::MAX_CODED_BYTES_PER_MESSAGE;
use crate::callback_slot::CallbackSlot;
use crate::client::Client;
use crate::ipc_types::media_server;
use ak::error::{Error, ErrorOr};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub type DataRequestCallback = Rc<dyn Fn(Option<u64>)>;
pub type ServerReplacementCallback = Rc<dyn Fn()>;

// The renderer's end of a media stream that the media server demuxes: bytes go to the server as they arrive, and the
// server asks for the offset it needs next.
pub struct RemoteMediaStream {
    client: RefCell<Option<Rc<Client>>>,
    id: u64,
    // The bytes of a stream without a known end, such as a radio station's, are others each time it is fetched.
    has_known_end: Cell<bool>,
    data_request_callback: CallbackSlot<DataRequestCallback>,
    // Called once another server waits for all the bytes of the stream.
    server_replacement_callback: CallbackSlot<ServerReplacementCallback>,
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
        let stream = Rc::new(Self::new(None, client.allocate_id()));
        stream.open_on(&client);
        stream
    }

    pub(crate) fn open_on(self: &Rc<Self>, client: &Rc<Client>) {
        let previous_client = self.client.borrow_mut().replace(Rc::clone(client));
        drop(previous_client);
        client.register_media_stream(self);
        client.post(media_server::messages::CreateMediaStream { stream_id: self.id });
    }

    pub(crate) fn has_lost_its_server_to(&self, client: &Rc<Client>) -> bool {
        self.client
            .borrow()
            .as_ref()
            .is_some_and(|previous_client| !Rc::ptr_eq(previous_client, client))
    }

    fn new(client: Option<Rc<Client>>, id: u64) -> Self {
        Self {
            client: RefCell::new(client),
            id,
            has_known_end: Cell::new(false),
            data_request_callback: CallbackSlot::new(),
            server_replacement_callback: CallbackSlot::new(),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn open_client(&self) -> Option<Rc<Client>> {
        self.client.borrow().clone().filter(|client| client.is_open())
    }

    pub(crate) fn has_known_end(&self) -> bool {
        self.has_known_end.get()
    }

    pub fn set_server_replacement_callback(&self, callback: Option<ServerReplacementCallback>) {
        let previous_callback = self.server_replacement_callback.replace(callback);
        drop(previous_callback);
    }

    pub(crate) fn can_be_fetched_again(&self) -> bool {
        self.server_replacement_callback.is_set()
    }

    pub(crate) fn server_was_replaced(&self) {
        if let Some(callback) = self.server_replacement_callback.get() {
            callback();
        }
    }

    pub fn set_data_request_callback(&self, callback: Option<DataRequestCallback>) {
        let previous_callback = self.data_request_callback.replace(callback);
        drop(previous_callback);
    }

    pub fn add_chunk_at(&self, offset: u64, bytes: &[u8]) -> ErrorOr<()> {
        if offset.checked_add(bytes.len() as u64).is_none() {
            return Err(Error::from_string_literal(
                "Media data would end past the largest byte offset",
            ));
        }
        let Some(client) = self.open_client() else {
            return Ok(());
        };
        let mut piece_offset = offset;
        for piece in bytes.chunks(MAX_CODED_BYTES_PER_MESSAGE) {
            client.post(media_server::messages::AddMediaStreamChunk {
                stream_id: self.id,
                offset: piece_offset,
                data: piece.to_vec(),
            });
            piece_offset = piece_offset.strict_add(piece.len() as u64);
        }
        Ok(())
    }

    pub fn set_expected_size(&self, size: u64) {
        self.has_known_end.set(true);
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
        self.has_known_end.set(true);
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
        let Some(client) = self.client.get_mut().take() else {
            return;
        };
        client.unregister_media_stream(self.id);
        if client.is_open() {
            client.post(media_server::messages::DestroyMediaStream { stream_id: self.id });
        }
    }
}

#[cfg(test)]
mod tests;
