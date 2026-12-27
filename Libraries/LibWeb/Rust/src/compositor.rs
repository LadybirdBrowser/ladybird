/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connections of this process to the Compositor, one for each thread that draws.

pub mod active_video_sink;
pub mod connection;
mod ffi;
mod ffi_for_testing;
pub mod registered_resources;
mod scroll_updates;

use libcompositing_rust::ipc_types::{compositor_web_content_client, compositor_web_content_server};
use libipc_rust::transport::OutgoingPayload;
use libipc_rust::wire::EndpointMessage;
use libipc_rust::{Attachment, PostError};
use std::sync::Arc;

/// Posts messages to a compositor from any thread. It does not keep the connection open.
#[derive(Clone)]
pub struct Poster(
    Arc<libipc_rust::Connection<compositor_web_content_client::Endpoint, compositor_web_content_server::Endpoint>>,
);

impl PartialEq for Poster {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Poster {
    /// Answers whether the compositor could still be reached.
    pub fn post<M: EndpointMessage<Endpoint = compositor_web_content_server::Endpoint>>(&self, message: M) -> bool {
        let encoded = message.encode_message();
        let (bytes, attachments) = encoded.expect("a message to the compositor encodes");
        self.post_encoded(bytes, attachments)
    }

    /// As above, for a message that is encoded already.
    pub fn post_encoded(&self, bytes: Vec<u8>, attachments: Vec<Attachment>) -> bool {
        match self.0.post_encoded(OutgoingPayload::Owned(bytes), attachments) {
            Ok(()) => true,
            Err(PostError::Transport(_)) => false,
            Err(PostError::Encode(error)) => unreachable!("the message is encoded: {error:?}"),
        }
    }
}
