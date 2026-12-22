/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The types that the endpoints of the font service carry, under the names that the IPC compiler gives them, and the
//! endpoints that it generates from FontServer.ipc and FontClient.ipc.

#![allow(non_camel_case_types)]

use super::catalog::{FaceId, FontFileFormat};
use ak::Utf16FlyString;
use libipc_rust::wire::{Decode, Encode, File, Utf16String};

pub(crate) type Gfx_BrokeredFont = BrokeredFont;

/// A face that the font service answers with. The ID is 0 if there is none.
#[derive(Debug, Default, Encode, Decode)]
pub(crate) struct BrokeredFont {
    pub(crate) face_id: FaceId,
    pub(crate) source: BrokeredFontSource,
}

#[derive(Debug, Default, Encode, Decode)]
pub(crate) enum BrokeredFontSource {
    /// A match only names its face, which the client opens if it does not have it yet.
    #[default]
    None,
    File(BrokeredFontFile),
    /// The PostScript name of an installed font whose data the platform does not load back.
    PlatformFont(String),
}

#[derive(Debug, Encode, Decode)]
pub(crate) struct BrokeredFontFile {
    pub(crate) ttc_index: u32,
    pub(crate) format: FontFileFormat,
    pub(crate) file: File,
}

pub(crate) fn name_for_wire(name: &Utf16FlyString) -> Utf16String {
    Utf16String(name.to_utf16().into_owned())
}

pub(crate) fn name_from_wire(name: &Utf16String) -> Utf16FlyString {
    Utf16FlyString::from_utf16(&name.0)
}

include!(concat!(env!("OUT_DIR"), "/FontClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/FontServerEndpoint.rs"));
