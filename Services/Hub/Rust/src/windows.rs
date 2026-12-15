/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Window and page host messages are addressed by IDs. A window is owned by LibWebView and its view
//! belongs to the Hub. UI messages can still arrive after either has gone away.

use crate::connection::Service;
use crate::ipc_types::hub_client::messages as events;
use crate::rust_panic::abort_on_panic;
use crate::view::CppView;
use libgfx_rust::IntSize;

/// cbindgen:ignore
#[repr(C)]
pub struct PictureInPictureWindow {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn hub_pip_did_resize(window: *mut PictureInPictureWindow, width: i32, height: i32);
    pub fn hub_pip_did_close(window: *mut PictureInPictureWindow, video_keeps_playing: bool);

    pub fn hub_page_host_show_view(page_host_id: u64, view: *mut CppView);
    pub fn hub_page_host_await_synchronized_resize_frame(
        page_host_id: u64,
        token: u64,
        width: i32,
        height: i32,
    ) -> bool;
    pub fn hub_page_host_commit_synchronized_resize(page_host_id: u64, token: u64) -> bool;
    pub fn hub_view_set_page_host(view: *mut CppView, page_host_id: *const u64);
}

/// # Safety
///
/// The window must be paired with its registered view and unregistered before its destruction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hub_open_picture_in_picture(
    service: &Service,
    view_id: u64,
    owner_view_id: u64,
    window: *mut PictureInPictureWindow,
    width: i32,
    height: i32,
) {
    abort_on_panic(|| {
        let view = service
            .browser
            .owned_view(view_id)
            .expect("A picture-in-picture view is registered before its window opens");
        view.set_picture_in_picture_window(window);
        service.post(events::PipOpen {
            view_id,
            owner_view_id,
            video_size: IntSize { width, height },
        });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_close_picture_in_picture(service: &Service, view_id: u64) {
    abort_on_panic(|| {
        if let Some(view) = service.browser.owned_view(view_id) {
            view.set_picture_in_picture_window(std::ptr::null_mut());
        }
        service.post(events::PipClose { view_id });
    });
}

// A synchronized resize must always be acknowledged, even if its page host closed before the request.
#[unsafe(no_mangle)]
pub extern "C" fn hub_resize_frame_held(service: &Service, page_host_id: u64, token: u64) {
    abort_on_panic(|| service.post(events::PageHostDidHoldSynchronizedResizeFrame { page_host_id, token }));
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_resize_committed(service: &Service, page_host_id: u64, token: u64) {
    abort_on_panic(|| service.post(events::PageHostDidCommitSynchronizedResize { page_host_id, token }));
}
