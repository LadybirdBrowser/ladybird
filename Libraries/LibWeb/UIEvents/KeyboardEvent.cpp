/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/UIEvent.h>

namespace Web::UIEvents {

extern "C" {

// Defined in Bindings/Rust/src/ui_events/keyboard_event.rs.
DOM::Event* web_ui_events_create_keyboard_event_from_platform_event(UIEventData const*, KeyCode, u32 modifiers, u32 code_point, bool repeat, KeyCode physical_key, KeyCode unmodified_key);
bool web_ui_events_keyboard_event_key_code(DOM::Event const*, u32* key_code);
}

GC::Ref<DOM::Event> create_keyboard_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& event_name, KeyCode platform_key, unsigned modifiers, u32 code_point, bool repeat, KeyCode physical_key, KeyCode unmodified_key)
{
    UIEventInit event_init;
    event_init.bubbles = true;
    event_init.cancelable = true;
    event_init.composed = true;
    auto event = ui_event_data(event_name, event_init, time_stamp);
    return *web_ui_events_create_keyboard_event_from_platform_event(&event, platform_key, modifiers, code_point, repeat, physical_key, unmodified_key);
}

Optional<u32> keyboard_event_key_code(DOM::Event const& event)
{
    u32 key_code = 0;
    if (!web_ui_events_keyboard_event_key_code(&event, &key_code))
        return {};
    return key_code;
}

}
