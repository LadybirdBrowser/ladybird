/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection to a WebContent process. Workers prepare some of its messages as they arrive, and C++ handles those about
//! what it draws with. The event loop takes all of them in the order they arrived.

use super::CompositorCore;
use super::messages::MessagesFromWebContent;
use crate::host::WebContentClientId;
use crate::hosted_connection::HostedConnection;
use crate::prepared_web_content::PreparedWebContentMessage;
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::{compositor_web_content_client, compositor_web_content_server};
use libipc_rust::transport::ReceivedMessage;
use libipc_rust::wire::EncodedMessage;
use libipc_rust::{
    ArrivedMessages, ChannelEnd, DecodeError, DispatchError, Endpoint, MessageHeader, Misbehavior, ReplyTo,
};

/// The CompositorWebContentServer endpoint, whose messages stay undecoded until they are handled.
pub struct WebContentServer;

pub type WebContentConnection = HostedConnection<WebContentServer, compositor_web_content_client::Endpoint>;

/// Handles the messages of a client. It borrows the core only for those that Rust takes, as C++ calls into the core.
pub struct UndecodedMessages {
    core: *mut CompositorCore,
    client_id: WebContentClientId,
    now: MonotonicTime,
}

fn is_prepared_by_worker(header: MessageHeader) -> bool {
    header.endpoint_magic == WebContentServer::MAGIC && PreparedWebContentMessage::handles(header.message_id)
}

impl Endpoint for WebContentServer {
    const MAGIC: u32 = compositor_web_content_server::ENDPOINT_MAGIC;
    type End = ChannelEnd<{ compositor_web_content_server::ENDPOINT_MAGIC }>;
    type Message = ReceivedMessage;
    type Handler = UndecodedMessages;

    fn decode(message: ReceivedMessage) -> Result<ReceivedMessage, DecodeError> {
        Ok(message)
    }

    fn handle(
        &mut UndecodedMessages { core, client_id, now }: &mut UndecodedMessages,
        message: ReceivedMessage,
        reply_to: ReplyTo,
    ) -> Result<Option<EncodedMessage>, DispatchError> {
        let header = MessageHeader::read(message.bytes()).ok_or(DecodeError::InvalidValue("message header"))?;
        if !compositor_web_content_server::stub_handles(header.message_id) {
            // SAFETY: The core is there for as long as the connection, and is borrowed for no longer than this.
            let host = unsafe { &*core }.host.clone();
            if !host.handle_message_from_web_content(client_id, message) {
                return Err(Misbehavior("WebContent sent a message that C++ refused").into());
            }
            return Ok(None);
        }

        // SAFETY: As above. Nothing else uses the core on this turn of the event loop.
        let core = unsafe { &mut *core };
        if is_prepared_by_worker(header) {
            let prepared = core.client_work_queues.take_completed(client_id);
            return MessagesFromWebContent { core, client_id, now }
                .commit_prepared_message(prepared.expect("the message is prepared"));
        }
        let (bytes, attachments) = message.into_parts();
        compositor_web_content_server::dispatch(
            &mut MessagesFromWebContent { core, client_id, now },
            bytes.as_ref(),
            attachments,
            reply_to,
        )
    }

    fn peer_disconnected(&mut UndecodedMessages { core, client_id, now }: &mut UndecodedMessages) {
        // SAFETY: As above.
        unsafe { &mut *core }.forget_web_content_client(client_id, now);
    }
}

impl CompositorCore {
    pub(super) fn connect_web_content(
        &mut self,
        client_id: WebContentClientId,
        end: <WebContentServer as Endpoint>::End,
    ) {
        let core: *mut Self = self;
        let connection = WebContentConnection::take_up(end, move |messages| {
            // SAFETY: The core keeps the connection, whose messages are taken on turns of the event loop of their own.
            unsafe { Self::take_messages_of_web_content(core, client_id, messages) };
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

    /// # Safety
    ///
    /// The core must be there, and nothing else may use it meanwhile, except for C++ that handles a message.
    unsafe fn take_messages_of_web_content(
        core: *mut Self,
        client_id: WebContentClientId,
        mut messages: ArrivedMessages<'_, WebContentServer, compositor_web_content_client::Endpoint>,
    ) {
        loop {
            if messages.next_header().is_some_and(is_prepared_by_worker)
                // SAFETY: The caller makes sure of this.
                && !unsafe { &*core }.client_work_queues.has_completed(client_id)
            {
                // The worker asks for another turn once it has prepared the message.
                messages.leave_messages();
                return;
            }
            let now = MonotonicTime::now();
            if !messages.dispatch_next(&mut UndecodedMessages { core, client_id, now }) {
                return;
            }
            // SAFETY: As above.
            unsafe { &*core }.finish_message(now);
        }
    }
}
