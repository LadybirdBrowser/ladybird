/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
use core::ffi::c_void;
use libipc_rust::cpp_connection::{CppConnection, FfiConnection, RawAttachment, RawMessage};
use libipc_rust::wire::{Decode, EndpointMessage, SyncMessage};
use std::ptr::NonNull;

// The C++ connection to the media server of this thread, MediaClient::ClientConnection in LibWeb, which owns the
// transport and hands the messages that Rust receives to the client it is attached to.
#[repr(C)]
pub(crate) struct CppClientConnection {
    opaque: [u8; 0],
}

unsafe extern "C" {
    fn media_client_connection_create(
        error_sink: *mut c_void,
        write_error: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) -> *mut CppClientConnection;
    fn media_client_connection_attach(connection: NonNull<CppClientConnection>, client: *const c_void);
    fn media_client_connection_release(connection: NonNull<CppClientConnection>);
    fn media_client_connection_is_open(connection: NonNull<CppClientConnection>) -> bool;
    fn media_client_connection_shutdown(connection: NonNull<CppClientConnection>);
    fn media_client_connection_post(
        connection: NonNull<CppClientConnection>,
        bytes: ak::Span<'_, u8>,
        attachments: ak::Span<'_, RawAttachment>,
    ) -> bool;
    fn media_client_connection_to_ffi(connection: NonNull<CppClientConnection>) -> FfiConnection;
    fn media_client_connection_wait_for_message(
        connection: NonNull<CppClientConnection>,
        message_id: i32,
        has_timeout: bool,
        timeout: DurationRepresentation,
        message_sink: *mut c_void,
        take_message: unsafe extern "C" fn(*mut c_void, RawMessage<'_>),
    ) -> bool;
}

// One reference to the C++ connection, which lets go of the client it hands messages to when it is dropped.
pub(crate) struct ClientConnection {
    connection: NonNull<CppClientConnection>,
}

impl ClientConnection {
    // Makes a connection through the transport factory of this thread.
    pub(crate) fn create() -> Result<Self, String> {
        unsafe extern "C" fn write_error(error_sink: *mut c_void, error: ak::Span<'_, u8>) {
            // SAFETY: create() passes its string as the sink, and C++ lends the bytes for the call.
            unsafe { *error_sink.cast::<String>() = String::from_utf8_lossy(error.as_slice()).into_owned() };
        }

        let mut error = String::new();
        // SAFETY: The sink is the string, which outlives the call.
        let connection = unsafe { media_client_connection_create((&raw mut error).cast(), write_error) };
        match NonNull::new(connection) {
            Some(connection) => Ok(Self { connection }),
            None => Err(error),
        }
    }

    // The client must stay at that address until the connection is dropped.
    pub(crate) fn attach(&self, client: *const c_void) {
        // SAFETY: This holds a reference to the connection.
        unsafe { media_client_connection_attach(self.connection, client) };
    }

    pub(crate) fn is_open(&self) -> bool {
        // SAFETY: This holds a reference to the connection.
        unsafe { media_client_connection_is_open(self.connection) }
    }

    pub(crate) fn shutdown(&self) {
        // SAFETY: This holds a reference to the connection.
        unsafe { media_client_connection_shutdown(self.connection) };
    }

    pub(crate) fn post<M: EndpointMessage>(&self, message: M) {
        let Ok((bytes, attachments)) = message.encode_message() else {
            return;
        };
        let raw_attachments: Vec<RawAttachment> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        // SAFETY: This holds a reference to the connection, which copies the bytes and takes every attachment over.
        unsafe {
            media_client_connection_post(self.connection, ak::Span::new(&bytes), ak::Span::new(&raw_attachments));
        }
    }

    pub(crate) fn send_sync_but_allow_failure<M: SyncMessage>(&self, request: M) -> Option<M::Response> {
        // SAFETY: This holds a reference to the connection, of which the C++ connection gives out one more.
        let connection = unsafe { CppConnection::adopt(media_client_connection_to_ffi(self.connection)) };
        connection.send_sync(request)
    }

    // Waits for a message of the given ID from the peer, handling none of the others meanwhile, which stay queued in
    // order. None if the peer goes away or the timeout passes first.
    pub(crate) fn wait_for_specific_endpoint_message<M: EndpointMessage + Decode>(
        &self,
        timeout: Option<Duration>,
    ) -> Option<M> {
        unsafe extern "C" fn take_message<M: EndpointMessage + Decode>(
            message_sink: *mut c_void,
            message: RawMessage<'_>,
        ) {
            // SAFETY: wait_for_specific_endpoint_message() passes its sink of the message type, and C++ hands the
            //         message over once.
            unsafe {
                let message_sink = &mut *message_sink.cast::<Option<M>>();
                message.hand_to(|bytes, attachments| {
                    let mut decoder = libipc_rust::wire::Decoder::new(bytes, attachments);
                    let (magic, id) = libipc_rust::wire::decode_message_header(&mut decoder)?;
                    if magic != M::ENDPOINT_MAGIC || id != M::MESSAGE_ID {
                        return Err(libipc_rust::wire::DecodeError::InvalidValue("message header").into());
                    }
                    *message_sink = Some(decoder.decode()?);
                    Ok(None)
                });
            }
        }

        let mut message: Option<M> = None;
        // SAFETY: This holds a reference to the connection, which hands the message to take_message() before the call
        //         returns.
        let received = unsafe {
            media_client_connection_wait_for_message(
                self.connection,
                M::MESSAGE_ID,
                timeout.is_some(),
                timeout.unwrap_or_default().to_shared_memory_representation(),
                (&raw mut message).cast(),
                take_message::<M>,
            )
        };
        if received { message } else { None }
    }
}

impl Drop for ClientConnection {
    fn drop(&mut self) {
        // SAFETY: This gives up the reference it holds.
        unsafe { media_client_connection_release(self.connection) };
    }
}
