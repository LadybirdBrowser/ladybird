/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code creates the Clipboard objects, declared in
//! Libraries/LibWeb/Clipboard/Clipboard.cpp and ClipboardEvent.cpp.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Vm;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::cell_into_abi;
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::clipboard::clipboard::Clipboard;
use crate::clipboard::clipboard_event::ClipboardEvent;
use crate::dom::event::EventInit;
use crate::html::data_transfer::DataTransfer;
use crate::html::drag_data_store::LentDragDataStore;

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_clipboard_create_clipboard(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    cell_into_abi(Clipboard::create(vm, realm))
}

/// The Event of a new ClipboardEvent whose time stamp is the given one.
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
    ClipboardEvent::create(vm, time_stamp, &event_name, &event_init, Some(clipboard_data))
        .event()
        .as_ptr()
}
