/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The client sets of the CSS image resources of the bindings crate, which the image hears of its image through. The
//! imports are kept apart from what the layout header is generated from, as C++ declares them with its own types.

use core::ffi::c_void;
use core::ptr::NonNull;

/// The type of the handler a client set of CSS image resources calls, see the bindings crate's
/// css::image_resources::ClientSetHandler.
pub(super) type ClientSetHandler = unsafe extern "C" fn(*mut c_void, u32, *mut c_void, *const u8, usize, u8);

unsafe extern "C" {
    /// A new client set of the CSS image resources `resources` with the entries `ids`, whose image data it writes to
    /// `image_data`, and which calls `handler` with `owner` as the image data of an entry changes.
    pub(super) fn web_rust_css_image_resources_create_client_set(
        resources: NonNull<c_void>,
        owner: NonNull<c_void>,
        handler: ClientSetHandler,
        previous: u64,
        ids: *const u64,
        count: usize,
        paint_timing_count: usize,
        image_data: *mut *mut c_void,
    ) -> u64;
    /// Drops the client set `id` of the CSS image resources `resources`.
    pub(super) fn web_rust_css_image_resources_drop_client_set(resources: NonNull<c_void>, id: u64);
}

#[cfg(test)]
mod test_stubs {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    #[unsafe(no_mangle)]
    extern "C" fn web_rust_css_image_resources_create_client_set(
        _resources: NonNull<c_void>,
        _owner: NonNull<c_void>,
        _handler: super::ClientSetHandler,
        _previous: u64,
        _ids: *const u64,
        _count: usize,
        _paint_timing_count: usize,
        _image_data: *mut *mut c_void,
    ) -> u64 {
        unreachable!("no unit test makes a client set");
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_rust_css_image_resources_drop_client_set(_resources: NonNull<c_void>, _id: u64) {}
}
