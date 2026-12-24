/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcompositing_rust::scrolling::{KeyCode, KeyModifier, WheelDeltaPrecision};

pub fn is_keyboard_scroll_key(key: KeyCode, modifiers: u32) -> bool {
    match key {
        KeyCode::Key_Space => {
            modifiers & !(KeyModifier::Mod_Shift | KeyModifier::Mod_Keypad).0 == KeyModifier::Mod_None.0
        }
        KeyCode::Key_Up | KeyCode::Key_Down => {
            let modifiers = modifiers & !KeyModifier::Mod_Keypad.0;
            modifiers == KeyModifier::Mod_None.0 || modifiers == KeyModifier::Mod_PlatformCtrl.0
        }
        KeyCode::Key_PageUp
        | KeyCode::Key_PageDown
        | KeyCode::Key_Left
        | KeyCode::Key_Right
        | KeyCode::Key_Home
        | KeyCode::Key_End => modifiers & !KeyModifier::Mod_Keypad.0 == KeyModifier::Mod_None.0,
        _ => false,
    }
}

pub fn wheel_step_zooms_the_browser(modifiers: KeyModifier, precision: WheelDeltaPrecision) -> bool {
    !(modifiers & KeyModifier::Mod_PlatformCtrl).is_empty() && precision == WheelDeltaPrecision::Discrete
}
