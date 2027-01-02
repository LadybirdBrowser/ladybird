/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection to a WebContent process. Workers prepare some of its messages as they arrive, and the event loop
//! takes all of them in the order they arrived.

use super::CompositorCore;
use super::messages::MessagesFromWebContent;
use super::registrations::Source;
use crate::host::WebContentClientId;
use crate::prepared_web_content::PreparedWebContentMessage;
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::{compositor_web_content_client, compositor_web_content_server};
use libipc_rust::hosted_connection::HostedConnection;
use libipc_rust::transport::ReceivedMessage;
use libipc_rust::wire::EncodedMessage;
use libipc_rust::{ChannelEnd, DecodeError, DispatchError, Endpoint, MessageHeader, ReplyTo};

/// The CompositorWebContentServer endpoint, whose messages stay undecoded until they are handled.
pub struct WebContentServer;

pub type WebContentConnection = HostedConnection<WebContentServer, compositor_web_content_client::Endpoint>;

fn is_prepared_by_worker(header: MessageHeader) -> bool {
    header.endpoint_magic == WebContentServer::MAGIC && PreparedWebContentMessage::handles(header.message_id)
}

impl Endpoint for WebContentServer {
    const MAGIC: u32 = compositor_web_content_server::ENDPOINT_MAGIC;
    type End = ChannelEnd<{ compositor_web_content_server::ENDPOINT_MAGIC }>;
    type Message = ReceivedMessage;
    type Handler = MessagesFromWebContent<'static>;

    fn decode(message: ReceivedMessage) -> Result<ReceivedMessage, DecodeError> {
        Ok(message)
    }

    fn handle(
        messages: &mut Self::Handler,
        message: ReceivedMessage,
        reply_to: ReplyTo,
    ) -> Result<Option<EncodedMessage>, DispatchError> {
        let header = MessageHeader::read(message.bytes()).ok_or(DecodeError::InvalidValue("message header"))?;
        if is_prepared_by_worker(header) {
            let prepared = messages.core.client_work_queues.take_completed(messages.client_id);
            return messages.commit_prepared_message(prepared.expect("the message is prepared"));
        }
        let message = compositor_web_content_server::Endpoint::decode(message)?;
        compositor_web_content_server::handle(messages, message, reply_to)
    }

    fn peer_disconnected(messages: &mut Self::Handler) {
        messages
            .core
            .forget_web_content_client(messages.client_id, messages.now);
    }
}

impl CompositorCore {
    pub(super) fn connect_web_content(
        &mut self,
        client_id: WebContentClientId,
        end: <WebContentServer as Endpoint>::End,
    ) {
        let core: *mut Self = self;
        let connection = WebContentConnection::take_up(end, move |mut messages| {
            // SAFETY: The core keeps the connection, whose messages are taken on turns of the event loop of their own.
            unsafe {
                Self::take_messages(core, |core, now| {
                    if core
                        .registrations
                        .waiting(Source::WebContent(client_id), messages.peer_is_gone())
                    {
                        messages.leave_messages();
                        return false;
                    }
                    if messages.next_header().is_some_and(is_prepared_by_worker)
                        && !core.client_work_queues.has_completed(client_id)
                    {
                        // The worker asks for another turn once it has prepared the message.
                        messages.leave_messages();
                        return false;
                    }
                    messages.dispatch_next(&mut MessagesFromWebContent { core, client_id, now })
                });
            }
        });
        let connection = match connection {
            Ok(connection) => connection,
            Err(error) => {
                ak::dbgln!("Compositor: Could not take up a WebContent connection: {error}");
                return;
            }
        };
        self.display_list_chunk_stores.register_client(client_id);

        let submit = self.client_work_queues.submitter(client_id);
        let stores = self.display_list_chunk_stores.clone();
        let mapper = self.raster.shared_memory_mapper();
        connection.connection().prepare_messages(move |message| {
            if MessageHeader::read(message.bytes()).is_some_and(is_prepared_by_worker) {
                let (bytes, attachments) = message.take_payload();
                let stores = stores.clone();
                submit(Box::new(move || {
                    PreparedWebContentMessage::decode_and_prepare(
                        bytes.as_ref(),
                        attachments,
                        client_id,
                        &stores,
                        mapper,
                    )
                }));
            }
        });
        self.host.add_web_content(client_id, connection);
    }

    pub(super) fn disconnect_web_content(&mut self, client_id: WebContentClientId, now: MonotonicTime) {
        if self.display_list_chunk_stores.has_client(client_id) {
            self.host.stop_taking_messages_of_web_content(client_id);
            self.forget_web_content_client(client_id, now);
        }
    }
}
