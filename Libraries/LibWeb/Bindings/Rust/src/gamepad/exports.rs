/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code runs the Navigator steps of the Gamepad API, declared in
//! Libraries/LibWeb/Gamepad/NavigatorGamepad.cpp.

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::gamepad::gamepad::{GamepadDescription, GamepadDescriptionAbi, GamepadState, GamepadStateAbi};
use crate::gamepad::navigator_gamepad::{
    handle_gamepad_connected, handle_gamepad_disconnected, handle_gamepad_updated,
};
use crate::html::navigator::Navigator;

/// https://w3c.github.io/gamepad/#event-gamepadconnected
///
/// # Safety
///
/// The pointers must be a live Window and a description that the caller lends for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_gamepad_handle_gamepad_connected(
    window: &LentCppCell<cpp_class::Window>,
    description: *const GamepadDescriptionAbi<'_>,
) {
    let vm = window.vm();
    // SAFETY: The caller lends the description.
    let (window, description) = unsafe { (CppWindow::from_lent(window), &*description) };
    // NB: Creating the Navigator connects the gamepads that were there before it.
    Navigator::of_window(vm, &window);
    handle_gamepad_connected(vm, &window, GamepadDescription::from_abi(description));
}

/// https://w3c.github.io/gamepad/#dfn-receives-new-button-or-axis-input-values
///
/// # Safety
///
/// The pointers must be a live Window and a state that the caller lends for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_gamepad_handle_gamepad_updated(
    window: &LentCppCell<cpp_class::Window>,
    state: *const GamepadStateAbi<'_>,
) {
    let vm = window.vm();
    // SAFETY: The caller lends the state.
    let (window, state) = unsafe { (CppWindow::from_lent(window), &*state) };
    Navigator::of_window(vm, &window);
    handle_gamepad_updated(vm, &window, GamepadState::from_abi(state));
}

/// https://w3c.github.io/gamepad/#event-gamepaddisconnected
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_gamepad_handle_gamepad_disconnected(window: &LentCppCell<cpp_class::Window>, handle: u32) {
    let vm = window.vm();
    let window = CppWindow::from_lent(window);
    Navigator::of_window(vm, &window);
    handle_gamepad_disconnected(vm, &window, handle);
}
