/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::catalog::FaceId;
use super::ipc_types::font_server::messages;
use super::ipc_types::{BrokeredFont, font_client, font_server};
use super::shared_font_provider::FontServer;
use super::to_utf8;
use crate::face::FfiFaceStyle;
use crate::font_database::FallbackQuery;
use ak::Utf16FlyString;
use libipc_rust::DispatcherSlot;
use libipc_rust::connection::Connection;
use libipc_rust::transport::Transport;
use libipc_rust::wire::SyncMessage;
use std::sync::Arc;

/// A process's one connection to the font service. A question blocks the thread that asks it until the answer comes
/// back, and needs no other thread of the process, so no font question waits for a busy main thread on either end.
pub(super) struct FontServiceClient {
    connection: Arc<Connection<font_client::Endpoint, font_server::Endpoint>>,
    /// Closes the connection when the client goes. The font service sends nothing but answers.
    _messages: DispatcherSlot<font_client::Endpoint, font_server::Endpoint>,
}

impl FontServiceClient {
    pub(super) fn new(transport: Transport) -> Self {
        let (connection, messages) = DispatcherSlot::connect(transport, || {});
        Self {
            connection,
            _messages: messages,
        }
    }

    fn ask<Question: SyncMessage<Endpoint = font_server::Endpoint>>(&self, question: Question) -> Question::Response {
        self.connection.request(question).unwrap_or_else(|_| {
            // The UI process serves the fonts, so a process that loses it can answer no font question and exits, as it
            // does when its main connection to the UI process goes.
            libcore_rust::process::terminate_immediately(0)
        })
    }
}

impl FontServer for FontServiceClient {
    fn open_font(&self, generation: u64, face_id: FaceId) -> BrokeredFont {
        self.ask(messages::OpenFont {
            generation,
            face_id: face_id.0,
        })
        .font
    }

    fn match_local_font(&self, name: &Utf16FlyString) -> BrokeredFont {
        self.ask(messages::MatchLocalFont {
            name: to_utf8(name).into(),
        })
        .font
    }

    fn match_font(&self, family: &Utf16FlyString, style: FfiFaceStyle) -> BrokeredFont {
        self.ask(messages::MatchFont {
            family: to_utf8(family).into(),
            weight: style.weight,
            width: style.width,
            slope: style.slope,
        })
        .font
    }

    fn match_font_for_code_point(&self, query: &FallbackQuery) -> BrokeredFont {
        self.ask(messages::MatchFontForCodePoint {
            code_point: query.code_point,
            base_family: to_utf8(&query.base_family).into(),
            weight: query.style.weight,
            width: query.style.width,
            slope: query.style.slope,
            prefer_color_emoji: query.prefer_color_emoji,
        })
        .font
    }

    fn resolve_family(&self, family: &Utf16FlyString, weight: u16, slope: u8) -> Option<Utf16FlyString> {
        let resolved = self.ask(messages::ResolveFamily {
            family: to_utf8(family).into(),
            weight,
            slope,
        });
        Some(Utf16FlyString::from_utf16(&resolved.resolved_family?.0))
    }
}
