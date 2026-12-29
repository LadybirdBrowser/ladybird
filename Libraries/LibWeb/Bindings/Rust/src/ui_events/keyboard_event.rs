/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! KeyboardEvent, https://w3c.github.io/uievents/#interface-keyboardevent

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::{EventCell, InputType, PlatformKeyboardEvent, UserInputEventType, produces_keypress};
use libweb_rust::dom::direct_getters::{Field, FieldKind};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use super::event_modifier::EventModifierInit;
use super::ui_event::{UIEvent, UIEventData, UIEventInit};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{AnyEvent, EventInit, EventInterface};

/// The KeyModifier flags of a key event from the platform, see LibWebCommon/UIEvents/KeyCode.h.
const MOD_ALT: u32 = 1 << 0;
const MOD_CTRL: u32 = 1 << 1;
const MOD_SHIFT: u32 = 1 << 2;
const MOD_SUPER: u32 = 1 << 3;
const MOD_KEYPAD: u32 = 1 << 4;

/// https://w3c.github.io/uievents/#dom-keyboardevent-dom_key_location_standard
const DOM_KEY_LOCATION_STANDARD: u32 = 0x00;
const DOM_KEY_LOCATION_LEFT: u32 = 0x01;
const DOM_KEY_LOCATION_RIGHT: u32 = 0x02;
const DOM_KEY_LOCATION_NUMPAD: u32 = 0x03;

/// The first code point of the Supplementary Multilingual Plane.
const FIRST_SUPPLEMENTARY_PLANE_CODE_POINT: u32 = 0x10000;

/// The dictionary KeyboardEventInit of UIEvents/KeyboardEvent.idl.
pub(crate) struct KeyboardEventInit {
    pub(crate) parent: EventModifierInit,
    pub(crate) key: Utf16String,
    pub(crate) code: Utf16String,
    pub(crate) location: u32,
    pub(crate) repeat: bool,
    pub(crate) is_composing: bool,
    pub(crate) char_code: u32,
    pub(crate) key_code: u32,
}

/// Whether the code point is in the "Other, Control" ("Cc") General Category, which never changes.
fn has_control_general_category(code_point: u32) -> bool {
    code_point <= 0x1f || (0x7f..=0x9f).contains(&code_point)
}

/// The string of the one code point.
fn string_from_code_point(code_point: u32) -> Utf16String {
    if code_point < FIRST_SUPPLEMENTARY_PLANE_CODE_POINT {
        // NB: A lone surrogate becomes a string of that code unit, as in AK.
        return Utf16String::from_utf16(&[code_point as u16]);
    }
    let mut units = [0; 2];
    let character = char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER);
    Utf16String::from_utf16(character.encode_utf16(&mut units))
}

fn is_ascii_digit(code_point: u32) -> bool {
    (u32::from(b'0')..=u32::from(b'9')).contains(&code_point)
}

fn is_ascii_lower_alpha(code_point: u32) -> bool {
    (u32::from(b'a')..=u32::from(b'z')).contains(&code_point)
}

fn key_in_range(key: KeyCode, first: KeyCode, last: KeyCode) -> bool {
    (first as u8..=last as u8).contains(&(key as u8))
}

// https://www.w3.org/TR/uievents/#optionally-fixed-virtual-key-codes
fn optionally_fixed_key_code(key: KeyCode) -> Option<u32> {
    match key {
        KeyCode::Key_Semicolon | KeyCode::Key_Colon => Some(186),
        KeyCode::Key_Equal | KeyCode::Key_Plus => Some(187),
        KeyCode::Key_Comma | KeyCode::Key_LessThan => Some(188),
        KeyCode::Key_Minus | KeyCode::Key_Underscore => Some(189),
        KeyCode::Key_Period | KeyCode::Key_GreaterThan => Some(190),
        KeyCode::Key_Slash | KeyCode::Key_QuestionMark => Some(191),
        KeyCode::Key_Backtick | KeyCode::Key_Tilde => Some(192),
        KeyCode::Key_LeftBracket | KeyCode::Key_LeftBrace => Some(219),
        KeyCode::Key_Backslash | KeyCode::Key_Pipe => Some(220),
        KeyCode::Key_RightBracket | KeyCode::Key_RightBrace => Some(221),
        KeyCode::Key_Apostrophe | KeyCode::Key_DoubleQuote => Some(222),
        _ => None,
    }
}

/// The virtual key code of a key that the numeric keypad has a code of its own for.
fn numpad_key_code(key: KeyCode) -> Option<u32> {
    if key_in_range(key, KeyCode::Key_0, KeyCode::Key_9) {
        return Some(96 + u32::from(key as u8 - KeyCode::Key_0 as u8));
    }
    match key {
        KeyCode::Key_Asterisk => Some(106),
        KeyCode::Key_Plus => Some(107),
        KeyCode::Key_Comma => Some(108),
        KeyCode::Key_Minus => Some(109),
        KeyCode::Key_Period => Some(110),
        KeyCode::Key_Slash => Some(111),
        _ => None,
    }
}

// https://www.w3.org/TR/uievents/#determine-keydown-keyup-keyCode
fn determine_key_code(
    platform_key: KeyCode,
    physical_key: KeyCode,
    unmodified_key: KeyCode,
    code_point: u32,
    modifiers: u32,
) -> u32 {
    if modifiers & MOD_KEYPAD != 0
        && let Some(key_code) = numpad_key_code(platform_key)
    {
        return key_code;
    }

    // If input key when pressed without modifiers would insert a numerical character (0-9), return the ASCII code of that numerical character.
    if is_ascii_digit(code_point) {
        return code_point;
    }
    // NB: A digit-row key reports its digit even on a layout that types something else there.
    if key_in_range(physical_key, KeyCode::Key_0, KeyCode::Key_9) {
        return u32::from(physical_key as u8);
    }

    // NB: A punctuation key reports the code of the character it types without modifiers, so Shift and the period key
    //     report the period's code even on a layout where that combination types a colon.
    if let Some(key_code) = optionally_fixed_key_code(unmodified_key) {
        return key_code;
    }

    match platform_key {
        KeyCode::Key_ExclamationPoint => return u32::from(b'1'),
        KeyCode::Key_AtSign => return u32::from(b'2'),
        KeyCode::Key_Hashtag => return u32::from(b'3'),
        KeyCode::Key_Dollar => return u32::from(b'4'),
        KeyCode::Key_Percent => return u32::from(b'5'),
        KeyCode::Key_Circumflex => return u32::from(b'6'),
        KeyCode::Key_Ampersand => return u32::from(b'7'),
        KeyCode::Key_Asterisk => return u32::from(b'8'),
        KeyCode::Key_LeftParen => return u32::from(b'9'),
        KeyCode::Key_RightParen => return u32::from(b'0'),
        _ => {}
    }

    // If input key when pressed without modifiers would insert a lower case character in the a-z alphabetical range, return the ASCII code of the upper case equivalent.
    if is_ascii_lower_alpha(code_point) {
        return code_point - 0x20;
    }
    // NB: A letter key that the layout gives no key we know (a Cyrillic letter, e.g.) reports the US letter there.
    if platform_key == KeyCode::Key_Invalid && key_in_range(physical_key, KeyCode::Key_A, KeyCode::Key_Z) {
        return u32::from(physical_key as u8);
    }

    // If the key’s function, as determined in an implementation-specific way, corresponds to one of the keys in the §8.3.3 Fixed virtual key codes table, return the corresponding key code.
    // https://www.w3.org/TR/uievents/#fixed-virtual-key-codes
    match platform_key {
        KeyCode::Key_Backspace => return 8,
        KeyCode::Key_Tab => return 9,
        KeyCode::Key_Return => return 13,
        KeyCode::Key_LeftShift | KeyCode::Key_RightShift => return 16,
        KeyCode::Key_LeftControl | KeyCode::Key_RightControl => return 17,
        KeyCode::Key_LeftAlt | KeyCode::Key_RightAlt => return 18,
        KeyCode::Key_CapsLock => return 20,
        KeyCode::Key_Escape => return 27,
        KeyCode::Key_Space => return 32,
        KeyCode::Key_PageUp => return 33,
        KeyCode::Key_PageDown => return 34,
        KeyCode::Key_End => return 35,
        KeyCode::Key_Home => return 36,
        KeyCode::Key_Left => return 37,
        KeyCode::Key_Up => return 38,
        KeyCode::Key_Right => return 39,
        KeyCode::Key_Down => return 40,
        _ => {}
    }

    // https://www.w3.org/TR/uievents/#optionally-fixed-virtual-key-codes
    if let Some(key_code) = optionally_fixed_key_code(platform_key) {
        return key_code;
    }

    // Return the virtual key code from the operating system.
    // NB: The values of KeyCode are our own, so none is handed to a page. A key without a virtual key code reports 0.
    match platform_key {
        KeyCode::Key_PauseBreak => 19,
        KeyCode::Key_PrintScreen | KeyCode::Key_SysRq => 44,
        KeyCode::Key_Insert => 45,
        KeyCode::Key_Delete => 46,
        KeyCode::Key_LeftSuper => 91,
        KeyCode::Key_RightSuper if cfg!(target_os = "macos") => 93,
        KeyCode::Key_RightSuper => 92,
        KeyCode::Key_Menu => 93,
        KeyCode::Key_NumLock => 144,
        KeyCode::Key_ScrollLock => 145,
        KeyCode::Key_AltGr => 225,
        key if key_in_range(key, KeyCode::Key_0, KeyCode::Key_9) => u32::from(key as u8),
        key if key_in_range(key, KeyCode::Key_A, KeyCode::Key_Z) => u32::from(key as u8),
        key if key_in_range(key, KeyCode::Key_F1, KeyCode::Key_F12) => {
            112 + u32::from(key as u8 - KeyCode::Key_F1 as u8)
        }
        key if key_in_range(key, KeyCode::Key_F13, KeyCode::Key_F19) => {
            124 + u32::from(key as u8 - KeyCode::Key_F13 as u8)
        }
        _ => 0,
    }
}

// https://www.w3.org/TR/uievents/#dom-keyboardevent-charcode
fn determine_char_code(is_keypress: bool, code_point: u32) -> u32 {
    // charCode holds a character value, for keypress events which generate character input. The value is the Unicode
    // reference number (code point) of that character (e.g. event.charCode = event.key.charCodeAt(0) for printable
    // characters). For keydown or keyup events, the value of charCode is 0.
    if is_keypress && produces_keypress(code_point) {
        return code_point;
    }

    0
}

// 3. Named key Attribute Values, https://www.w3.org/TR/uievents-key/#named-key-attribute-values
fn get_event_named_key(platform_key: KeyCode) -> Option<&'static str> {
    Some(match platform_key {
        // 3.1. Special Keys, https://www.w3.org/TR/uievents-key/#keys-special
        KeyCode::Key_Invalid => "Unidentified",

        // 3.2. Modifier Keys, https://www.w3.org/TR/uievents-key/#keys-modifier
        KeyCode::Key_LeftAlt | KeyCode::Key_RightAlt => "Alt",
        KeyCode::Key_AltGr => "AltGraph",
        KeyCode::Key_CapsLock => "CapsLock",
        KeyCode::Key_LeftControl | KeyCode::Key_RightControl => "Control",
        // FIXME: Fn
        // FIXME: FnLock
        KeyCode::Key_LeftSuper | KeyCode::Key_RightSuper => "Meta",
        KeyCode::Key_NumLock => "NumLock",
        KeyCode::Key_ScrollLock => "ScrollLock",
        KeyCode::Key_LeftShift | KeyCode::Key_RightShift => "Shift",

        // 3.3. Whitespace Keys, https://www.w3.org/TR/uievents-key/#keys-whitespace
        KeyCode::Key_Return => "Enter",
        KeyCode::Key_Tab => "Tab",
        KeyCode::Key_Space => " ",

        // 3.4. Navigation Keys, https://www.w3.org/TR/uievents-key/#keys-navigation
        KeyCode::Key_Down => "ArrowDown",
        KeyCode::Key_Left => "ArrowLeft",
        KeyCode::Key_Right => "ArrowRight",
        KeyCode::Key_Up => "ArrowUp",
        KeyCode::Key_End => "End",
        KeyCode::Key_Home => "Home",
        KeyCode::Key_PageDown => "PageDown",
        KeyCode::Key_PageUp => "PageUp",

        // 3.5. Editing Keys, https://www.w3.org/TR/uievents-key/#keys-editing
        KeyCode::Key_Backspace => "Backspace",
        KeyCode::Key_Copy => "Copy",
        KeyCode::Key_Cut => "Cut",
        KeyCode::Key_Delete => "Delete",
        KeyCode::Key_Insert => "Insert",
        KeyCode::Key_Paste => "Paste",

        // 3.6. UI Keys, https://www.w3.org/TR/uievents-key/#keys-ui
        KeyCode::Key_Menu => "ContextMenu",
        KeyCode::Key_Escape => "Escape",
        // FIXME: Help
        KeyCode::Key_PauseBreak => "Pause",

        // 3.7. Device Keys, https://www.w3.org/TR/uievents-key/#keys-device
        KeyCode::Key_PrintScreen | KeyCode::Key_SysRq => "PrintScreen",

        // 3.9. General-Purpose Function Keys, https://www.w3.org/TR/uievents-key/#keys-function
        KeyCode::Key_F1 => "F1",
        KeyCode::Key_F2 => "F2",
        KeyCode::Key_F3 => "F3",
        KeyCode::Key_F4 => "F4",
        KeyCode::Key_F5 => "F5",
        KeyCode::Key_F6 => "F6",
        KeyCode::Key_F7 => "F7",
        KeyCode::Key_F8 => "F8",
        KeyCode::Key_F9 => "F9",
        KeyCode::Key_F10 => "F10",
        KeyCode::Key_F11 => "F11",
        KeyCode::Key_F12 => "F12",
        KeyCode::Key_F13 => "F13",
        KeyCode::Key_F14 => "F14",
        KeyCode::Key_F15 => "F15",
        KeyCode::Key_F16 => "F16",
        KeyCode::Key_F17 => "F17",
        KeyCode::Key_F18 => "F18",
        KeyCode::Key_F19 => "F19",

        _ => return None,
    })
}

/// The character that the key types, as a lower case letter if it is one.
fn character_of_key(key: KeyCode) -> Option<char> {
    if key_in_range(key, KeyCode::Key_0, KeyCode::Key_9) || key_in_range(key, KeyCode::Key_A, KeyCode::Key_Z) {
        return Some(char::from(key as u8).to_ascii_lowercase());
    }
    Some(match key {
        KeyCode::Key_ExclamationPoint => '!',
        KeyCode::Key_DoubleQuote => '"',
        KeyCode::Key_Hashtag => '#',
        KeyCode::Key_Dollar => '$',
        KeyCode::Key_Percent => '%',
        KeyCode::Key_Ampersand => '&',
        KeyCode::Key_Apostrophe => '\'',
        KeyCode::Key_LeftParen => '(',
        KeyCode::Key_RightParen => ')',
        KeyCode::Key_Asterisk => '*',
        KeyCode::Key_Plus => '+',
        KeyCode::Key_Comma => ',',
        KeyCode::Key_Minus => '-',
        KeyCode::Key_Period => '.',
        KeyCode::Key_Slash => '/',
        KeyCode::Key_Colon => ':',
        KeyCode::Key_Semicolon => ';',
        KeyCode::Key_LessThan => '<',
        KeyCode::Key_Equal => '=',
        KeyCode::Key_GreaterThan => '>',
        KeyCode::Key_QuestionMark => '?',
        KeyCode::Key_AtSign => '@',
        KeyCode::Key_LeftBracket => '[',
        KeyCode::Key_Backslash => '\\',
        KeyCode::Key_RightBracket => ']',
        KeyCode::Key_Circumflex => '^',
        KeyCode::Key_Underscore => '_',
        KeyCode::Key_Backtick => '`',
        KeyCode::Key_LeftBrace => '{',
        KeyCode::Key_Pipe => '|',
        KeyCode::Key_RightBrace => '}',
        KeyCode::Key_Tilde => '~',
        _ => return None,
    })
}

// 2.1. Unicode Values, https://www.w3.org/TR/uievents-key/#keys-unicode
fn get_event_key_string(code_point: u32) -> Option<Utf16String> {
    // A non-control character is any valid Unicode character except those that are part of the "Other, Control"
    // ("Cc") General Category.
    let is_non_control_character = !has_control_general_category(code_point);

    // A key string is a string containing a 0 or 1 non-control characters ("base" characters) followed by 0 or more
    // combining characters. The string MUST be in Normalized Form C (NFC) as described in [UAX15].
    // FIXME: Our key events are currently set up to provide one code point at a time. We will need to handle multi-
    //        code point events and NFC normalize that string.
    is_non_control_character.then(|| string_from_code_point(code_point))
}

// https://www.w3.org/TR/uievents-key/#glyph-modifier-key
fn is_glyph_modifier_key(platform_key: KeyCode) -> bool {
    // A glyph modifier key is any of the following modifier keys: Shift, CapsLock or AltGr.
    matches!(
        platform_key,
        KeyCode::Key_LeftShift | KeyCode::Key_RightShift | KeyCode::Key_CapsLock | KeyCode::Key_AltGr
    )
}

fn remove_non_glyph_modifier_keys(modifiers: u32) -> u32 {
    (modifiers & MOD_SHIFT) | (modifiers & MOD_ALT)
}

// 2.2. Selecting key Attribute Values, https://www.w3.org/TR/uievents-key/#selecting-key-attribute-values
fn get_event_key(platform_key: KeyCode, code_point: u32, modifiers: u32) -> Utf16String {
    // 1. Let key be a DOMString initially set to "Unidentified".
    // NOTE: We return "Unidentified" at the end to avoid needlessly allocating it here.

    // 2. If there exists an appropriate named key attribute value for this key event, then
    // AD-HOC: Key_Invalid would be interpreted as "Unidentified" here. But we also use Key_Invalid for key presses that
    //         are not on a standard US keyboard. If such a key would generate a valid key string below, let's allow that
    //         to happen; otherwise, we will still return "Unidentified" at the end.
    if platform_key != KeyCode::Key_Invalid
        && let Some(named_key) = get_event_named_key(platform_key)
    {
        // 1. Set key to that named key attribute value.
        return Utf16String::from_utf8(named_key);
    }

    // 3. Else, if the key event generates a valid key string, then
    if let Some(key_string) = get_event_key_string(code_point) {
        // 1. Set key to that key string value.
        return key_string;
    }

    // 4. Else, if the key event has any modifier keys other than glyph modifier keys, then
    if !is_glyph_modifier_key(platform_key)
        && let Some(mut character) = character_of_key(platform_key)
    {
        // 1. Set key to the key string that would have been generated by this event if it had been typed with all
        //    modifier keys removed except for glyph modifier keys.
        if remove_non_glyph_modifier_keys(modifiers) & MOD_SHIFT != 0 {
            character.make_ascii_uppercase();
        }

        if let Some(key_string) = get_event_key_string(character.into()) {
            return key_string;
        }
    }

    // 5. Return key as the key attribute value for this key event.
    Utf16String::from_utf8("Unidentified")
}

// 3. Keyboard Event code Value Tables, https://www.w3.org/TR/uievents-code/#code-value-tables
fn get_event_code(platform_key: KeyCode, modifiers: u32) -> &'static str {
    // 3.4. Numpad Section, https://www.w3.org/TR/uievents-code/#key-numpad-section
    if modifiers & MOD_KEYPAD != 0 {
        match platform_key {
            KeyCode::Key_0 => return "Numpad0",
            KeyCode::Key_1 => return "Numpad1",
            KeyCode::Key_2 => return "Numpad2",
            KeyCode::Key_3 => return "Numpad3",
            KeyCode::Key_4 => return "Numpad4",
            KeyCode::Key_5 => return "Numpad5",
            KeyCode::Key_6 => return "Numpad6",
            KeyCode::Key_7 => return "Numpad7",
            KeyCode::Key_8 => return "Numpad8",
            KeyCode::Key_9 => return "Numpad9",
            KeyCode::Key_Plus => return "NumpadAdd",
            KeyCode::Key_Comma => return "NumpadComma",
            KeyCode::Key_Period | KeyCode::Key_Delete => return "NumpadDecimal",
            KeyCode::Key_Slash => return "NumpadDivide",
            KeyCode::Key_Return => return "NumpadEnter",
            KeyCode::Key_Asterisk => return "NumpadMultiply",
            KeyCode::Key_Minus => return "NumpadSubtract",
            KeyCode::Key_Equal => return "NumpadEqual",
            KeyCode::Key_Hashtag => return "NumpadHash",
            KeyCode::Key_LeftParen => return "NumpadParenLeft",
            KeyCode::Key_RightParen => return "NumpadParenRight",
            _ => {}
        }
    }

    match platform_key {
        // 3.1.1. Writing System Keys, https://www.w3.org/TR/uievents-code/#key-alphanumeric-writing-system
        KeyCode::Key_Backtick | KeyCode::Key_Tilde => "Backquote",
        KeyCode::Key_Backslash | KeyCode::Key_Pipe => "Backslash",
        KeyCode::Key_LeftBrace | KeyCode::Key_LeftBracket => "BracketLeft",
        KeyCode::Key_RightBrace | KeyCode::Key_RightBracket => "BracketRight",
        KeyCode::Key_Comma | KeyCode::Key_LessThan => "Comma",
        KeyCode::Key_0 | KeyCode::Key_RightParen => "Digit0",
        KeyCode::Key_1 | KeyCode::Key_ExclamationPoint => "Digit1",
        KeyCode::Key_2 | KeyCode::Key_AtSign => "Digit2",
        KeyCode::Key_3 | KeyCode::Key_Hashtag => "Digit3",
        KeyCode::Key_4 | KeyCode::Key_Dollar => "Digit4",
        KeyCode::Key_5 | KeyCode::Key_Percent => "Digit5",
        KeyCode::Key_6 | KeyCode::Key_Circumflex => "Digit6",
        KeyCode::Key_7 | KeyCode::Key_Ampersand => "Digit7",
        KeyCode::Key_8 | KeyCode::Key_Asterisk => "Digit8",
        KeyCode::Key_9 | KeyCode::Key_LeftParen => "Digit9",
        KeyCode::Key_Equal | KeyCode::Key_Plus => "Equal",
        // FIXME: IntlBackslash
        // FIXME: IntlRo
        // FIXME: IntlYen
        KeyCode::Key_A => "KeyA",
        KeyCode::Key_B => "KeyB",
        KeyCode::Key_C => "KeyC",
        KeyCode::Key_D => "KeyD",
        KeyCode::Key_E => "KeyE",
        KeyCode::Key_F => "KeyF",
        KeyCode::Key_G => "KeyG",
        KeyCode::Key_H => "KeyH",
        KeyCode::Key_I => "KeyI",
        KeyCode::Key_J => "KeyJ",
        KeyCode::Key_K => "KeyK",
        KeyCode::Key_L => "KeyL",
        KeyCode::Key_M => "KeyM",
        KeyCode::Key_N => "KeyN",
        KeyCode::Key_O => "KeyO",
        KeyCode::Key_P => "KeyP",
        KeyCode::Key_Q => "KeyQ",
        KeyCode::Key_R => "KeyR",
        KeyCode::Key_S => "KeyS",
        KeyCode::Key_T => "KeyT",
        KeyCode::Key_U => "KeyU",
        KeyCode::Key_V => "KeyV",
        KeyCode::Key_W => "KeyW",
        KeyCode::Key_X => "KeyX",
        KeyCode::Key_Y => "KeyY",
        KeyCode::Key_Z => "KeyZ",
        KeyCode::Key_Minus | KeyCode::Key_Underscore => "Minus",
        KeyCode::Key_Period | KeyCode::Key_GreaterThan => "Period",
        KeyCode::Key_Apostrophe | KeyCode::Key_DoubleQuote => "Quote",
        KeyCode::Key_Semicolon | KeyCode::Key_Colon => "Semicolon",
        KeyCode::Key_Slash | KeyCode::Key_QuestionMark => "Slash",

        // 3.1.2. Functional Keys, https://www.w3.org/TR/uievents-code/#key-alphanumeric-functional
        KeyCode::Key_LeftAlt => "AltLeft",
        KeyCode::Key_RightAlt | KeyCode::Key_AltGr => "AltRight",
        KeyCode::Key_Backspace => "Backspace",
        KeyCode::Key_CapsLock => "CapsLock",
        KeyCode::Key_Menu => "ContextMenu",
        KeyCode::Key_LeftControl => "ControlLeft",
        KeyCode::Key_RightControl => "ControlRight",
        KeyCode::Key_Return => "Enter",
        KeyCode::Key_LeftSuper => "MetaLeft",
        KeyCode::Key_RightSuper => "MetaRight",
        KeyCode::Key_LeftShift => "ShiftLeft",
        KeyCode::Key_RightShift => "ShiftRight",
        KeyCode::Key_Space => "Space",
        KeyCode::Key_Tab => "Tab",

        // 3.2. Control Pad Section, https://www.w3.org/TR/uievents-code/#key-controlpad-section
        KeyCode::Key_Delete => "Delete",
        KeyCode::Key_End => "End",
        // FIXME: Help
        KeyCode::Key_Home => "Home",
        KeyCode::Key_Insert => "Insert",
        KeyCode::Key_PageDown => "PageDown",
        KeyCode::Key_PageUp => "PageUp",

        // 3.3. Arrow Pad Section, https://www.w3.org/TR/uievents-code/#key-arrowpad-section
        KeyCode::Key_Down => "ArrowDown",
        KeyCode::Key_Left => "ArrowLeft",
        KeyCode::Key_Right => "ArrowRight",
        KeyCode::Key_Up => "ArrowUp",

        // 3.4. Numpad Section, https://www.w3.org/TR/uievents-code/#key-numpad-section
        KeyCode::Key_NumLock => "NumLock",

        // 3.5. Function Section, https://www.w3.org/TR/uievents-code/#key-function-section
        KeyCode::Key_Escape => "Escape",
        KeyCode::Key_F1 => "F1",
        KeyCode::Key_F2 => "F2",
        KeyCode::Key_F3 => "F3",
        KeyCode::Key_F4 => "F4",
        KeyCode::Key_F5 => "F5",
        KeyCode::Key_F6 => "F6",
        KeyCode::Key_F7 => "F7",
        KeyCode::Key_F8 => "F8",
        KeyCode::Key_F9 => "F9",
        KeyCode::Key_F10 => "F10",
        KeyCode::Key_F11 => "F11",
        KeyCode::Key_F12 => "F12",
        KeyCode::Key_F13 => "F13",
        KeyCode::Key_F14 => "F14",
        KeyCode::Key_F15 => "F15",
        KeyCode::Key_F16 => "F16",
        KeyCode::Key_F17 => "F17",
        KeyCode::Key_F18 => "F18",
        KeyCode::Key_F19 => "F19",
        KeyCode::Key_PrintScreen | KeyCode::Key_SysRq => "PrintScreen",
        KeyCode::Key_ScrollLock => "ScrollLock",
        KeyCode::Key_PauseBreak => "Pause",

        // 3.6. Media Section, https://www.w3.org/TR/uievents-code/#media-keys
        KeyCode::Key_BrowserSearch => "BrowserSearch",
        KeyCode::Key_BrowserFavorites => "BrowserFavorites",
        KeyCode::Key_BrowserHome => "BrowserHome",
        KeyCode::Key_PreviousTrack => "PreviousTrack",
        KeyCode::Key_BrowserBack => "BrowserBack",
        KeyCode::Key_BrowserForward => "BrowserForward",
        KeyCode::Key_BrowserRefresh => "BrowserRefresh",
        KeyCode::Key_BrowserStop => "BrowserStop",
        KeyCode::Key_VolumeDown => "AudioVolumeDown",
        KeyCode::Key_VolumeUp => "AudioVolumeUp",
        KeyCode::Key_Wake => "WakeUp",
        KeyCode::Key_Sleep => "Sleep",
        KeyCode::Key_NextTrack => "NextTrack",
        KeyCode::Key_MediaSelect => "MediaSelect",
        KeyCode::Key_Email => "LaunchMail",

        KeyCode::Key_Power => "Power",
        KeyCode::Key_Stop => "MediaStop",
        KeyCode::Key_PlayPause => "MediaPlayPause",
        KeyCode::Key_Mute => "AudioVolumeMute",
        KeyCode::Key_Calculator => "LaunchApp2",
        KeyCode::Key_MyComputer => "LaunchApp1",

        // FIXME: Are these correct?
        KeyCode::Key_LeftGUI => "LaunchApp2",
        KeyCode::Key_RightGUI | KeyCode::Key_Apps => "LaunchApp1",

        // 3.7. Legacy, Non-Standard and Special Keys, https://www.w3.org/TR/uievents-code/#key-legacy
        KeyCode::Key_Copy => "Copy",
        KeyCode::Key_Cut => "Cut",
        KeyCode::Key_Paste => "Paste",
        KeyCode::Key_Invalid => "Unidentified",
    }
}

// 5.6.2. Keyboard Event Key Location, https://www.w3.org/TR/uievents/#events-keyboard-key-location
fn get_event_location(platform_key: KeyCode, modifiers: u32) -> u32 {
    if modifiers & MOD_KEYPAD != 0 {
        return DOM_KEY_LOCATION_NUMPAD;
    }

    match platform_key {
        KeyCode::Key_LeftAlt | KeyCode::Key_LeftControl | KeyCode::Key_LeftShift | KeyCode::Key_LeftSuper => {
            DOM_KEY_LOCATION_LEFT
        }
        KeyCode::Key_RightAlt | KeyCode::Key_RightControl | KeyCode::Key_RightShift | KeyCode::Key_RightSuper => {
            DOM_KEY_LOCATION_RIGHT
        }
        _ => DOM_KEY_LOCATION_STANDARD,
    }
}

/// The modifier keys of a KeyboardEvent other than ctrlKey, shiftKey, altKey and metaKey, which getModifierState()
/// answers for, https://w3c.github.io/uievents/#dictdef-eventmodifierinit
///
/// NB: One bit each, as a KeyboardEvent keeps them all and few are ever set.
#[derive(Clone, Copy, Default)]
struct OtherModifiers(u16);

impl OtherModifiers {
    const ALT_GRAPH: u16 = 1 << 0;
    const CAPS_LOCK: u16 = 1 << 1;
    const FN_KEY: u16 = 1 << 2;
    const FN_LOCK: u16 = 1 << 3;
    const HYPER: u16 = 1 << 4;
    const NUM_LOCK: u16 = 1 << 5;
    const SCROLL_LOCK: u16 = 1 << 6;
    const SUPER_KEY: u16 = 1 << 7;
    const SYMBOL: u16 = 1 << 8;
    const SYMBOL_LOCK: u16 = 1 << 9;

    #[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
    fn new(
        alt_graph: bool,
        caps_lock: bool,
        fn_key: bool,
        fn_lock: bool,
        hyper: bool,
        num_lock: bool,
        scroll_lock: bool,
        super_key: bool,
        symbol: bool,
        symbol_lock: bool,
    ) -> Self {
        Self(
            (u16::from(alt_graph) * Self::ALT_GRAPH)
                | (u16::from(caps_lock) * Self::CAPS_LOCK)
                | (u16::from(fn_key) * Self::FN_KEY)
                | (u16::from(fn_lock) * Self::FN_LOCK)
                | (u16::from(hyper) * Self::HYPER)
                | (u16::from(num_lock) * Self::NUM_LOCK)
                | (u16::from(scroll_lock) * Self::SCROLL_LOCK)
                | (u16::from(super_key) * Self::SUPER_KEY)
                | (u16::from(symbol) * Self::SYMBOL)
                | (u16::from(symbol_lock) * Self::SYMBOL_LOCK),
        )
    }

    fn has(self, modifier: u16) -> bool {
        self.0 & modifier != 0
    }
}

// https://w3c.github.io/uievents/#interface-keyboardevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct KeyboardEvent {
    ui_event: UIEvent,
    #[gc(untraced)]
    key: RefCell<Utf16String>,
    #[gc(untraced)]
    code: Utf16FlyString,
    #[gc(untraced)]
    location: Cell<u32>,
    #[gc(untraced)]
    ctrl_key: Cell<bool>,
    #[gc(untraced)]
    shift_key: Cell<bool>,
    #[gc(untraced)]
    alt_key: Cell<bool>,
    #[gc(untraced)]
    meta_key: Cell<bool>,
    #[gc(untraced)]
    other_modifiers: OtherModifiers,
    #[gc(untraced)]
    repeat: bool,
    #[gc(untraced)]
    is_composing: Cell<bool>,
    #[gc(untraced)]
    key_code: Cell<u32>,
    #[gc(untraced)]
    char_code: u32,
}

impl Inherits<UIEvent> for KeyboardEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, ui_event) == 0;

    fn parent(&self) -> &UIEvent {
        &self.ui_event
    }
}

impl Wrappable for KeyboardEvent {}

impl KeyboardEvent {
    pub(crate) const LOCATION_GETTER: Field = Field::new(offset_of!(Self, location), FieldKind::Uint32);
    pub(crate) const CTRL_KEY_GETTER: Field = Field::flag(offset_of!(Self, ctrl_key), 1);
    pub(crate) const SHIFT_KEY_GETTER: Field = Field::flag(offset_of!(Self, shift_key), 1);
    pub(crate) const ALT_KEY_GETTER: Field = Field::flag(offset_of!(Self, alt_key), 1);
    pub(crate) const META_KEY_GETTER: Field = Field::flag(offset_of!(Self, meta_key), 1);
    pub(crate) const REPEAT_GETTER: Field = Field::flag(offset_of!(Self, repeat), 1);
    pub(crate) const IS_COMPOSING_GETTER: Field = Field::flag(offset_of!(Self, is_composing), 1);
    pub(crate) const CHAR_CODE_GETTER: Field = Field::new(offset_of!(Self, char_code), FieldKind::Uint32);
    pub(crate) const KEY_CODE_GETTER: Field = Field::new(offset_of!(Self, key_code), FieldKind::Uint32);

    fn create(vm: &Vm, ui_event: UIEvent, init: KeyboardEventInit, code: Utf16FlyString) -> Ref<Self> {
        let modifiers = &init.parent;
        // https://w3c.github.io/uievents/#dom-uievent-which
        ui_event.set_which(init.key_code);
        allocate(vm, |_| Self {
            ui_event,
            key: RefCell::new(init.key),
            code,
            location: Cell::new(init.location),
            ctrl_key: Cell::new(modifiers.ctrl_key),
            shift_key: Cell::new(modifiers.shift_key),
            alt_key: Cell::new(modifiers.alt_key),
            meta_key: Cell::new(modifiers.meta_key),
            other_modifiers: OtherModifiers::new(
                modifiers.modifier_alt_graph,
                modifiers.modifier_caps_lock,
                modifiers.modifier_fn,
                modifiers.modifier_fn_lock,
                modifiers.modifier_hyper,
                modifiers.modifier_num_lock,
                modifiers.modifier_scroll_lock,
                modifiers.modifier_super,
                modifiers.modifier_symbol,
                modifiers.modifier_symbol_lock,
            ),
            repeat: init.repeat,
            is_composing: Cell::new(init.is_composing),
            key_code: Cell::new(init.key_code),
            char_code: init.char_code,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: KeyboardEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let ui_event = UIEvent::new::<Self>(cx.realm(), &r#type, &event_init_dict.parent.parent);
        let code = Utf16FlyString::from_utf16_string(&event_init_dict.code);
        Ok(Self::create(cx.vm(), ui_event, event_init_dict, code))
    }

    /// https://w3c.github.io/uievents/#dom-keyboardevent-iscomposing
    pub(crate) fn is_composing_flag(&self) -> bool {
        self.is_composing.get()
    }

    /// https://w3c.github.io/uievents/#dom-keyboardevent-keycode
    pub(crate) fn key_code_value(&self) -> u32 {
        self.key_code.get()
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-key
    pub(crate) fn key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.key.borrow().clone())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-code
    pub(crate) fn code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
        Ok(self.code.clone())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-location
    pub(crate) fn location(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.location.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-ctrlkey
    pub(crate) fn ctrl_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.ctrl_key.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-shiftkey
    pub(crate) fn shift_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.shift_key.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-altkey
    pub(crate) fn alt_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.alt_key.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-metakey
    pub(crate) fn meta_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.meta_key.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-repeat
    pub(crate) fn repeat(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.repeat)
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-iscomposing
    pub(crate) fn is_composing(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.is_composing.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-charcode
    pub(crate) fn char_code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.char_code)
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-keycode
    pub(crate) fn key_code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.key_code.get())
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-getmodifierstate
    pub(crate) fn get_modifier_state(&self, _: &BrandedCallContext<'_>, key_arg: Utf16String) -> WebIdlResult<bool> {
        let modifiers = self.other_modifiers;
        Ok(if key_arg == "Control" {
            self.ctrl_key.get()
        } else if key_arg == "Shift" {
            self.shift_key.get()
        } else if key_arg == "Alt" {
            self.alt_key.get()
        } else if key_arg == "Meta" {
            self.meta_key.get()
        } else if key_arg == "AltGraph" {
            modifiers.has(OtherModifiers::ALT_GRAPH)
        } else if key_arg == "CapsLock" {
            modifiers.has(OtherModifiers::CAPS_LOCK)
        } else if key_arg == "Fn" {
            modifiers.has(OtherModifiers::FN_KEY)
        } else if key_arg == "FnLock" {
            modifiers.has(OtherModifiers::FN_LOCK)
        } else if key_arg == "Hyper" {
            modifiers.has(OtherModifiers::HYPER)
        } else if key_arg == "NumLock" {
            modifiers.has(OtherModifiers::NUM_LOCK)
        } else if key_arg == "ScrollLock" {
            modifiers.has(OtherModifiers::SCROLL_LOCK)
        } else if key_arg == "Super" {
            modifiers.has(OtherModifiers::SUPER_KEY)
        } else if key_arg == "Symbol" {
            modifiers.has(OtherModifiers::SYMBOL)
        } else if key_arg == "SymbolLock" {
            modifiers.has(OtherModifiers::SYMBOL_LOCK)
        } else {
            false
        })
    }

    // https://w3c.github.io/uievents/#dom-keyboardevent-initkeyboardevent
    #[allow(clippy::too_many_arguments, reason = "the arguments of the operation")]
    pub(crate) fn init_keyboard_event(
        &self,
        _: &BrandedCallContext<'_>,
        type_arg: Utf16String,
        bubbles_arg: bool,
        cancelable_arg: bool,
        view_arg: Option<CppInterface>,
        key_arg: Utf16String,
        location_arg: u32,
        ctrl_key: bool,
        alt_key: bool,
        shift_key: bool,
        meta_key: bool,
    ) -> WebIdlResult<()> {
        // Initializes attributes of a KeyboardEvent object. This method has the same behavior as UIEvent.initUIEvent().
        // The value of detail remains undefined.

        // 1. If this’s dispatch flag is set, then return.
        if self.event().core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event().initialize(&type_arg, bubbles_arg, cancelable_arg);

        // Implementation Defined: Initialise other values.
        self.ui_event.set_view(view_arg);
        *self.key.borrow_mut() = key_arg;
        self.location.set(location_arg);
        self.ctrl_key.set(ctrl_key);
        self.alt_key.set(alt_key);
        self.shift_key.set(shift_key);
        self.meta_key.set(meta_key);
        Ok(())
    }
}

/// An EventModifierInit with the flags of the event, and no view, detail or modifier key.
fn plain_event_modifier_init(bubbles: bool, cancelable: bool, composed: bool) -> EventModifierInit {
    EventModifierInit {
        parent: UIEventInit {
            parent: EventInit {
                bubbles,
                cancelable,
                composed,
            },
            view: None,
            detail: 0,
        },
        ctrl_key: false,
        shift_key: false,
        alt_key: false,
        meta_key: false,
        modifier_alt_graph: false,
        modifier_caps_lock: false,
        modifier_fn: false,
        modifier_fn_lock: false,
        modifier_hyper: false,
        modifier_num_lock: false,
        modifier_scroll_lock: false,
        modifier_super: false,
        modifier_symbol: false,
        modifier_symbol_lock: false,
    }
}

/// # Safety
///
/// The type and the view of `event` must be live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_keyboard_event_from_platform_event(
    event: &UIEventData,
    platform_key: KeyCode,
    modifiers: u32,
    code_point: u32,
    repeat: bool,
    physical_key: KeyCode,
    unmodified_key: KeyCode,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let ui_event = unsafe { UIEvent::from_data::<KeyboardEvent>(EventKind::Other, event) };
    let is_keypress = Utf16String::from(ui_event.event().core().r#type()) == "keypress";
    cell_into_abi(create_keyboard_event_from_platform_event(
        Vm::of_this_thread(),
        ui_event,
        is_keypress,
        platform_key,
        modifiers,
        code_point,
        repeat,
        physical_key,
        unmodified_key,
    ))
}

/// Creates the trusted KeyboardEvent of user input `platform_event` that is to be fired at `target`, which the dispatch
/// in libweb_rust calls through its event hooks.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_dom_create_keyboard_event(
    target: &NodeCell,
    platform_event: &PlatformKeyboardEvent,
) -> NonNull<c_void> {
    // SAFETY: libweb_rust passes the keys that C++ handed it as UIEvents::KeyCode values.
    let (platform_key, physical_key, unmodified_key) = unsafe {
        (
            core::mem::transmute::<u8, KeyCode>(platform_event.key as u8),
            core::mem::transmute::<u8, KeyCode>(platform_event.physical_key as u8),
            core::mem::transmute::<u8, KeyCode>(platform_event.unmodified_key as u8),
        )
    };

    // https://html.spec.whatwg.org/multipage/interaction.html#activation-triggering-input-event
    // An activation triggering input event is any event whose isTrusted attribute is true and whose type is one of:
    // - keydown, provided the key is neither the Esc key nor a shortcut key reserved by the user agent.
    // NB: As the keyCode of the event says it, which is that of an input method's keydown where it has one.
    let is_activation_triggering_input_event = platform_event.event_type == UserInputEventType::Keydown && {
        let key_code = if platform_event.has_input_method_key_code {
            platform_event.input_method_key_code
        } else {
            determine_key_code(
                platform_key,
                physical_key,
                unmodified_key,
                platform_event.code_point,
                platform_event.modifiers,
            )
        };
        key_code != KeyCode::Key_Escape as u32
    };

    let (ui_event, _) = UIEvent::new_for_user_input::<KeyboardEvent>(
        target,
        platform_event.event_type,
        InputType::InsertText,
        is_activation_triggering_input_event,
    );
    let object = create_keyboard_event_from_platform_event(
        Vm::of_this_thread(),
        ui_event,
        platform_event.event_type == UserInputEventType::Keypress,
        platform_key,
        platform_event.modifiers,
        platform_event.code_point,
        platform_event.repeat,
        physical_key,
        unmodified_key,
    );

    // NB: An input method's keydown has the keyCode 229 and is part of a composition, so a page's key handling leaves
    //     it alone. https://w3c.github.io/uievents/#determine-keydown-keyup-keyCode
    if platform_event.has_input_method_key_code {
        object.key_code.set(platform_event.input_method_key_code);
        object.ui_event.set_which(platform_event.input_method_key_code);
        if platform_event.input_method_key_code == 229 {
            object.is_composing.set(true);
        }
    }
    object.as_non_null().cast()
}

#[allow(clippy::too_many_arguments, reason = "the members of a key event from the platform")]
fn create_keyboard_event_from_platform_event(
    vm: &Vm,
    ui_event: UIEvent,
    is_keypress: bool,
    platform_key: KeyCode,
    modifiers: u32,
    code_point: u32,
    repeat: bool,
    physical_key: KeyCode,
    unmodified_key: KeyCode,
) -> Ref<KeyboardEvent> {
    let key = get_event_key(platform_key, code_point, modifiers);
    let code = get_event_code(
        if physical_key != KeyCode::Key_Invalid {
            physical_key
        } else {
            platform_key
        },
        modifiers,
    );
    let mut key_code = determine_key_code(platform_key, physical_key, unmodified_key, code_point, modifiers);
    let char_code = determine_char_code(is_keypress, code_point);

    // For character-producing keypress events, browsers report the character code
    // in keyCode/which rather than the virtual key code.
    if is_keypress && char_code != 0 {
        key_code = char_code;
    }

    let mut parent = plain_event_modifier_init(true, true, true);
    parent.ctrl_key = modifiers & MOD_CTRL != 0;
    parent.shift_key = modifiers & MOD_SHIFT != 0;
    parent.alt_key = modifiers & MOD_ALT != 0;
    parent.meta_key = modifiers & MOD_SUPER != 0;
    let init = KeyboardEventInit {
        parent,
        key,
        // NB: The code goes to create() as a fly string.
        code: Utf16String::from_utf8(""),
        location: get_event_location(platform_key, modifiers),
        repeat,
        is_composing: false,
        char_code,
        key_code,
    };
    KeyboardEvent::create(vm, ui_event, init, Utf16FlyString::from_utf8(code))
}

pub(crate) fn create_keyboard_event_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<KeyboardEvent> {
    let init = KeyboardEventInit {
        parent: plain_event_modifier_init(false, false, false),
        key: Utf16String::from_utf8(""),
        code: Utf16String::from_utf8(""),
        location: 0,
        repeat: false,
        is_composing: false,
        char_code: 0,
        key_code: 0,
    };
    let ui_event = UIEvent::new_for_create_event::<KeyboardEvent>(EventKind::Other, time_stamp);
    KeyboardEvent::create(vm, ui_event, init, ak::fly_string!(""))
}

/// Returns false if the event is not a KeyboardEvent.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_keyboard_event_key_code(event: &EventCell, key_code: &mut u32) -> bool {
    let Some(event) = AnyEvent::of_cell(event).downcast::<KeyboardEvent>() else {
        return false;
    };
    *key_code = event.key_code.get();
    true
}
