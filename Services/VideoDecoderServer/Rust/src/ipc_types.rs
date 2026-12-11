/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_camel_case_types)]

pub use libmedia_rust::ipc_types::*;

include!(concat!(env!("OUT_DIR"), "/VideoDecoderClientEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/VideoDecoderServerEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/VideoDecoderServerControlEndpoint.rs"));
include!(concat!(env!("OUT_DIR"), "/VideoDecoderServerControlClientEndpoint.rs"));
