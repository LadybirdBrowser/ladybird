/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the system clipboard holds, as the Browser and a page hand it to each other.

use libipc_rust::wire::{ByteString, Decode, Encode, Utf8String};
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::html::selected_file::SelectedFile;

/// The bytes of a representation, or a file, if the user copied one in another application.
#[derive(Encode, Decode)]
pub(crate) enum Data {
    Bytes(ByteString),
    File(SelectedFile),
}

// https://w3c.github.io/clipboard-apis/#system-clipboard-representation
#[derive(Encode, Decode)]
pub(crate) struct Representation {
    pub(crate) name: Utf8String,
    pub(crate) data: Data,
}

// https://w3c.github.io/clipboard-apis/#system-clipboard-item
#[derive(Encode, Decode)]
pub(crate) struct Item {
    pub(crate) system_clipboard_representations: Vec<Representation>,
}

impl Representation {
    pub(crate) fn of_bytes(name: &str, bytes: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            data: Data::Bytes(ByteString(bytes)),
        }
    }

    /// The essence of the MIME type that the representation is named after, if it is named after one.
    pub(super) fn essence_of_name(&self) -> Option<String> {
        let name: Vec<char> = String::from_utf8_lossy(self.name.as_bytes()).chars().collect();
        let mime_type = MimeType::parse(&name)?;
        Some(format!("{}/{}", mime_type.type_(), mime_type.subtype()))
    }
}

impl Item {
    // INTEROP: A paste without formatting only exposes the plain text to the page, like the other engines, and so a
    //          paste event handler can't reinsert the formatted content. A copied file whose type is text/plain is
    //          still a file, so it is left out too.
    pub(super) fn keep_plain_text_only(&mut self) {
        self.system_clipboard_representations.retain(|representation| {
            matches!(representation.data, Data::Bytes(_))
                && representation
                    .essence_of_name()
                    .is_some_and(|essence| essence == "text/plain")
        });
    }
}
