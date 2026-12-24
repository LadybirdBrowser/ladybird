/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the ImageDecoder and the processes that have it decode images share, and the client of the latter. It leaves out the decoders, which none but the
//! ImageDecoder is to link.

pub mod client;
pub mod frame;
pub mod image;
pub mod ipc_types;
