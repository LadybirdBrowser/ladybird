/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unsafe_code)]

use std::os::windows::io::{IntoRawHandle, RawHandle};

use libcore_rust::anonymous_buffer::AnonymousBuffer;

/// A handle that the caller owns, to memory with these bytes that no process can change, or null.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_windows_create_immutable_file(bytes: ak::Span<'_, u8>) -> RawHandle {
    match AnonymousBuffer::create_immutable(bytes.as_slice()) {
        Ok(AnonymousBuffer {
            shared_memory: Some((_, section)),
        }) => section.into_raw_handle(),
        _ => std::ptr::null_mut(),
    }
}
