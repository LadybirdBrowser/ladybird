/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibJS/Forward.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>
#include <LibWebCommon/UIEvents/KeyCode.h>

namespace Web::UIEvents {

// https://w3c.github.io/uievents/#interface-keyboardevent
// KeyboardEvent is implemented in Rust (Bindings/Rust/src/ui_events/keyboard_event.rs). C++ creates the keyboard events
// of the platform as the UIEvent that a KeyboardEvent owns, and reads and writes them through these functions.

// The UIEvent of a new KeyboardEvent for a key event from the platform, which bubbles, is cancelable and is composed.
GC::Ref<DOM::Event> create_keyboard_event_from_platform_event(JS::Object const& relevant_global_object, Utf16FlyString const& event_name, KeyCode, unsigned modifiers, u32 code_point, bool repeat, KeyCode physical_key = KeyCode::Key_Invalid);

// The UIEvent of a new KeyboardEvent whose type is the empty string, for createEvent().
GC::Ref<DOM::Event> create_keyboard_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp);

// The keyCode of the event, if it is a KeyboardEvent.
Optional<u32> keyboard_event_key_code(DOM::Event const&);

// Sets the keyCode and the isComposing of the event, which is a KeyboardEvent.
void set_keyboard_event_key_code(DOM::Event&, u32 key_code);
void set_keyboard_event_is_composing(DOM::Event&, bool is_composing);

// Whether a key event that types the code point produces a keypress event.
bool produces_keypress(u32 code_point);

}
