/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry point through which LibWeb's C++ code creates a ClipboardEvent, declared in
//! Libraries/LibWeb/Clipboard/ClipboardEvent.cpp.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Vm;

use crate::bindings::interface::cell_into_abi;
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::clipboard::clipboard_event::ClipboardEvent;
use crate::dom::event::EventInit;
use crate::html::data_transfer::DataTransfer;
use crate::html::drag_data_store::LentDragDataStore;

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_clipboard_create_clipboard_event(
    time_stamp: f64,
    event_name: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    store: LentDragDataStore<'_>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_name: Utf16String = event_name.to_utf16_fly_string().into();
    let event_init = EventInit {
        bubbles,
        cancelable,
        composed,
    };
    let clipboard_data = DataTransfer::create(vm, store.to_rc());
    cell_into_abi(ClipboardEvent::create(
        vm,
        time_stamp,
        &event_name,
        &event_init,
        Some(clipboard_data),
    ))
}
