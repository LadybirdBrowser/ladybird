/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code runs the Navigator steps of the Gamepad API, declared in
//! Libraries/LibWeb/Gamepad/NavigatorGamepad.cpp.

use libipc_rust::cpp_connection::EncodedValue;
use libjs_rust::api::Vm;

use crate::bindings::global_object::CppWindow;
use crate::bindings::world::on_main_thread;
use crate::gamepad::gamepad::{GamepadDescription, GamepadState};
use crate::gamepad::navigator_gamepad::{
    handle_gamepad_connected, handle_gamepad_disconnected, handle_gamepad_updated,
};
use crate::html::navigator::Navigator;
use crate::page::state::PageStateRef;

/// Runs the steps for the Window of each document of the page that this process hosts.
fn for_each_window(page: PageStateRef, steps: impl Fn(&Vm, &CppWindow)) {
    let vm = Vm::of_this_thread();
    on_main_thread(vm);
    let documents = page.hosted_documents(vm);
    for window in (0..)
        .map_while(|index| documents.get(index))
        .filter_map(|document| document.window())
    {
        // NB: Creating the Navigator connects the gamepads that were there before it.
        Navigator::of_window(vm, &window);
        steps(vm, &window);
    }
}

/// https://w3c.github.io/gamepad/#event-gamepadconnected
#[unsafe(no_mangle)]
pub extern "C" fn web_page_gamepad_connected(page: PageStateRef, description: EncodedValue<'_>) {
    let description: GamepadDescription = description.decode().expect("C++ encoded a description");
    for_each_window(page, |vm, window| {
        handle_gamepad_connected(vm, window, description.clone());
    });
}

/// https://w3c.github.io/gamepad/#dfn-receives-new-button-or-axis-input-values
#[unsafe(no_mangle)]
pub extern "C" fn web_page_gamepad_updated(page: PageStateRef, state: EncodedValue<'_>) {
    let state: GamepadState = state.decode().expect("C++ encoded a state");
    for_each_window(page, |vm, window| {
        handle_gamepad_updated(vm, window, state.clone());
    });
}

/// https://w3c.github.io/gamepad/#event-gamepaddisconnected
#[unsafe(no_mangle)]
pub extern "C" fn web_page_gamepad_disconnected(page: PageStateRef, handle: u32) {
    for_each_window(page, |vm, window| {
        handle_gamepad_disconnected(vm, window, handle);
    });
}
