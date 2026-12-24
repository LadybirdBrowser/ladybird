/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_camel_case_types)]

pub use libimagedecoders_rust::image_decoder::{
    ColorSpace as Gfx_ColorSpace, GainMap as Gfx_GainMap, IntSize as Gfx_IntSize,
};
pub use libimagedecoders_rust::wire::BitmapSequence as Gfx_BitmapSequence;
pub use libipc_rust::BufferCopiedOnReceipt as IPC_BufferCopiedOnReceipt;

include!(concat!(env!("OUT_DIR"), "/ImageDecoderClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/ImageDecoderControlEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/ImageDecoderControlClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/ImageDecoderServerEndpoint.rs"));
