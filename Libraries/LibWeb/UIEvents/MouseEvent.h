/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Math.h>
#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::UIEvents {

// MouseEvent (https://w3c.github.io/uievents/#interface-mouseevent) is implemented in Rust
// (Bindings/Rust/src/ui_events/mouse_event.rs), as are PointerEvent, WheelEvent and DragEvent, which inherit from it.
// C++ creates the events it fires as the Bindings::RustUIEvent that such an object owns, and reads them through these
// functions. DOM::Event::is_mouse_event() and is_pointer_event() tell them apart.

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
    double width { 1 };
    double height { 1 };
    float pressure { 0 };
    float tangential_pressure { 0 };
    WebIDL::Long tilt_x { 0 };
    WebIDL::Long tilt_y { 0 };
    WebIDL::Long twist { 0 };
    double altitude_angle { AK::Pi<double> / 2 };
    double azimuth_angle { 0 };
    Utf16FlyString pointer_type {};
    bool is_primary { false };
};

// The state of a MouseEvent, which Rust receives when C++ creates one, and which C++ receives with the values of the
// attributes when it reads one.
struct MouseEventData {
    // The modifier keys, https://w3c.github.io/uievents/#dictdef-eventmodifierinit, of which C++ sets only these.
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

enum class WheelEventIsCancelable : u8 {
    No,
    Yes,
};

WEB_API GC::Ref<DOM::Event> create_mouse_event(Utf16FlyString const& type, MouseEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

// A mouse event from the platform, which bubbles, is cancelable and is composed.
GC::Ref<DOM::Event> create_mouse_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, GC::Ptr<HTML::WindowProxy>, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, Optional<CSSPixelPoint> movement, unsigned button, unsigned buttons, unsigned modifiers, int detail = 0);

// A MouseEvent with the type, view, detail, related target and state of the event, which is a mouse event.
GC::Ref<DOM::Event> create_mouse_event_from_mouse_event(DOM::Event const&, HighResolutionTime::DOMHighResTimeStamp);

// The state of the event with the values of the attributes, if it is a mouse event.
Optional<MouseEventData> mouse_event_attributes(DOM::Event const&);

// Sets the offsetX and offsetY of the event, which is a mouse event.
void set_mouse_event_offset(DOM::Event&, double offset_x, double offset_y);

GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

// https://w3c.github.io/pointerevents/#coalesced-events
// A pointer event from the platform, which is a pointermove or pointerrawupdate event with a coalesced event of its own.
GC::Ref<DOM::Event> create_pointer_event_with_coalesced_events(Utf16FlyString const& type, PointerEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);

// A pointer event of the mouse from the platform, which bubbles, is cancelable and is composed.
GC::Ref<DOM::Event> create_pointer_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, GC::Ptr<HTML::WindowProxy>, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, Optional<CSSPixelPoint> movement, unsigned button, unsigned buttons, unsigned modifiers, int detail = 0);

// The pointerType of the event, if it is a pointer event.
Optional<Utf16FlyString> pointer_event_pointer_type(DOM::Event const&);

// Sets the target of the coalesced events of the event, which is a pointer event, to its target.
void set_target_of_coalesced_events(DOM::Event&);

// A wheel event from the platform, which bubbles and is composed.
GC::Ref<DOM::Event> create_wheel_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, GC::Ptr<HTML::WindowProxy>, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, double delta_x, double delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, unsigned button, unsigned buttons, unsigned modifiers, WheelEventIsCancelable = WheelEventIsCancelable::Yes);

// The RustUIEvent of a new object of an interface that inherits from MouseEvent, and the state of its MouseEvent.
GC::Ref<DOM::Event> create_event_for_mouse_event(Utf16FlyString const& type, MouseEventOptions const&, HighResolutionTime::DOMHighResTimeStamp);
MouseEventData mouse_event_data(MouseEventOptions const&, double page_x, double page_y, double offset_x, double offset_y);

}
