/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_camel_case_types)]

pub use crate::frame::DecodedImageFrame as Gfx_DecodedImageFrame;
pub use crate::image::IntSize as Gfx_IntSize;
pub use libipc_rust::BufferCopiedOnReceipt as IPC_BufferCopiedOnReceipt;

include!(concat!(env!("OUT_DIR"), "/ImageDecoderClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/ImageDecoderServerEndpoint.rs"));
