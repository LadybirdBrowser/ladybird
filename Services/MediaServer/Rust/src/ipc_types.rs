/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_camel_case_types)]

pub use libaudio_rust::playback_group_id::PlaybackGroupId as Audio_PlaybackGroupId;
pub use libmedia_rust::ipc_types::*;

include!(concat!(env!("OUT_DIR"), "/EncodedAudioReaderEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/EncodedAudioWriterEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/LiveAudioFeedReaderEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/LiveAudioFeedWriterEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/MediaClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/MediaServerEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/MediaServerControlEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/MediaServerControlClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/VideoDecoderClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/VideoDecoderServerEndpoint.rs"));
