/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::UIEvents {

// https://w3c.github.io/uievents/#interface-mouseevent
// PointerEvent, WheelEvent and DragEvent inherit from it. Implemented in Bindings/Rust/src/ui_events/mouse_event.rs.

struct MouseEventOptions {
    bool bubbles { false };
    bool cancelable { false };
    bool composed { false };
    GC::Ptr<HTML::WindowProxy> view {};
    int detail { 0 };
    bool ctrl_key { false };
    bool shift_key { false };
    bool alt_key { false };
    bool meta_key { false };
    double screen_x { 0 };
    double screen_y { 0 };
    double client_x { 0 };
    double client_y { 0 };
    double movement_x { 0 };
    double movement_y { 0 };
    i16 button { 0 };
    u16 buttons { 0 };
    GC::Ptr<DOM::EventTarget> related_target {};
};

// https://w3c.github.io/pointerevents/#dom-pointerevent-pointerid
// The mouse is the one pointer there is, and this is its id in every pointer event of it.
constexpr WebIDL::Long mouse_pointer_id = 0;

// https://w3c.github.io/pointerevents/#dom-pointerevent-pressure
// For hardware and platforms that do not support pressure, the value MUST be 0.5 when in the active buttons state and 0 otherwise.
constexpr float active_pressure_default_in_active_button_state = 0.5f;

struct PointerEventOptions : public MouseEventOptions {
    WebIDL::Long pointer_id { mouse_pointer_id };
    float pressure { 0 };
    Utf16FlyString pointer_type {};
    bool is_primary { false };
};

// What the platform tells of a pointing device as an event of it is created, with the coordinates of the event.
struct PlatformPointerInput {
    CSSPixelPoint screen;
    CSSPixelPoint page;
    CSSPixelPoint client;
    CSSPixelPoint offset;
    CSSPixelPoint movement {};
    // A MouseButton, MouseButton flags and KeyModifier flags.
    u32 button { 0 };
    u32 buttons { 0 };
    u32 modifiers { 0 };
    i32 detail { 0 };
};

// The state of a MouseEvent, which C++ receives with the values of the attributes when it reads one.
struct MouseEventData {
    // The modifier keys, https://w3c.github.io/uievents/#dictdef-eventmodifierinit, of which C++ reads only these.
    enum Modifier : u16 {
        Ctrl = 1 << 0,
        Shift = 1 << 1,
        Alt = 1 << 2,
        Meta = 1 << 3,
    };

    double screen_x { 0 };
    double screen_y { 0 };
    double page_x { 0 };
    double page_y { 0 };
    double client_x { 0 };
    double client_y { 0 };
    double offset_x { 0 };
    double offset_y { 0 };
    double movement_x { 0 };
    double movement_y { 0 };
    i16 button { 0 };
    u16 buttons { 0 };
    u16 modifiers { 0 };
    // Whether script of a world other than the main one created the event.
    bool created_in_isolated_world { false };

    bool ctrl_key() const { return modifiers & Ctrl; }
    bool shift_key() const { return modifiers & Shift; }
    bool meta_key() const { return modifiers & Meta; }
    bool platform_ctrl_key() const
    {
#if defined(AK_OS_MACOS)
        return meta_key();
#else
        return ctrl_key();
#endif
    }
};

WEB_API GC::Ref<DOM::Event> create_mouse_event(Utf16FlyString const& type, MouseEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

// A MouseEvent with the type, view, detail, related target and state of the event, which is a mouse event.
GC::Ref<DOM::Event> create_mouse_event_from_mouse_event(DOM::Event const&, HighResolutionTime::DOMHighResTimeStamp);

// The state of the event with the values of the attributes, if it is a mouse event.
Optional<MouseEventData> mouse_event_attributes(DOM::Event const&);

i32 mouse_event_detail(DOM::Event const&);

// Sets the offsetX and offsetY of the event, which is a mouse event.
void set_mouse_event_offset(DOM::Event&, double offset_x, double offset_y);

GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

// The pointerType of the event, if it is a pointer event.
Optional<Utf16FlyString> pointer_event_pointer_type(DOM::Event const&);

extern "C" {

// Defined in Bindings/Rust/src/ui_events/platform_event.rs. Each makes an event with the raw identity of its
// type. All of them bubble, are cancelable unless said otherwise, and are composed.
DOM::Event* web_ui_events_create_platform_mouse_event(HTML::WindowProxy*, FlatPtr type, PlatformPointerInput const&, HighResolutionTime::DOMHighResTimeStamp);
// The properties are those of a pointer other than the mouse.
DOM::Event* web_ui_events_create_platform_pointer_event(HTML::WindowProxy*, FlatPtr type, PlatformPointerInput const&, PointerProperties const*, bool is_primary, HighResolutionTime::DOMHighResTimeStamp);
DOM::Event* web_ui_events_create_platform_wheel_event(HTML::WindowProxy*, FlatPtr type, PlatformPointerInput const&, double delta_x, double delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, bool cancelable, HighResolutionTime::DOMHighResTimeStamp);
bool web_ui_events_fire_click_events(DOM::Node&, HTML::WindowProxy*, PlatformPointerInput const&);
Bindings::RustInterfaceCell* web_ui_events_create_platform_touch(DOM::Node& target, FlatPtr type, PlatformPointerInput const&, PointerProperties const&, Bindings::RustInterfaceCell const* previous);
DOM::EventTarget* web_ui_events_touch_target(Bindings::RustInterfaceCell const*);
bool web_ui_events_fire_touch_event(DOM::Node& target, HTML::WindowProxy*, FlatPtr type, PlatformPointerInput const&, ReadonlySpan<GC::Ref<Bindings::RustInterfaceCell>> touches, Bindings::RustInterfaceCell& changed_touch);
}

}
