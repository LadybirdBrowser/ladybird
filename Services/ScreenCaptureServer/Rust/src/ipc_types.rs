/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_camel_case_types)]

pub use libmedia_rust::ipc_types::IPC_TransportHandle;

include!(concat!(env!("OUT_DIR"), "/ScreenCaptureTypes.rs"));
include!(concat!(env!("OUT_DIR"), "/ScreenCaptureClient.rs"));
include!(concat!(env!("OUT_DIR"), "/ScreenCaptureServer.rs"));
include!(concat!(env!("OUT_DIR"), "/ScreenCaptureServerControl.rs"));
include!(concat!(env!("OUT_DIR"), "/ScreenCaptureServerControlClient.rs"));
