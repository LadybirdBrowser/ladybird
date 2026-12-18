/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/UIEvents/PointerTypes.h>
#include <LibWeb/UIEvents/UIEvent.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web::UIEvents {

// The state of a PointerEvent other than its MouseEvent and its pointerType (Bindings/Rust/src/ui_events/pointer_event.rs).
// NB: The doubles come first, so that the struct has no padding between its fields.
struct PointerEventData {
    double width;
    double height;
    double altitude_angle;
    double azimuth_angle;
    WebIDL::Long pointer_id;
    float pressure;
    float tangential_pressure;
    WebIDL::Long tilt_x;
    WebIDL::Long tilt_y;
    WebIDL::Long twist;
    WebIDL::Long persistent_device_id;
    bool is_primary;
};
static_assert(sizeof(PointerEventData) == 64);

extern "C" {

// Defined in Bindings/Rust/src/ui_events/mouse_event.rs, pointer_event.rs and wheel_event.rs.
DOM::Event* web_ui_events_create_mouse_event(UIEventData const*, DOM::EventTarget* related_target, MouseEventData const*);
DOM::Event* web_ui_events_create_mouse_event_from_mouse_event(DOM::Event const* original, HighResolutionTime::DOMHighResTimeStamp);
bool web_ui_events_mouse_event_attributes(DOM::Event const*, MouseEventData*);
i32 web_ui_events_mouse_event_detail(DOM::Event const*);
void web_ui_events_mouse_event_set_offset(DOM::Event*, double offset_x, double offset_y);
DOM::Event* web_ui_events_create_pointer_event(UIEventData const*, DOM::EventTarget* related_target, bool with_coalesced_event, MouseEventData const*, PointerEventData const*, FlatPtr pointer_type);
bool web_ui_events_pointer_event_pointer_type(DOM::Event const*, FlatPtr* pointer_type);
DOM::Event* web_ui_events_create_wheel_event(UIEventData const*, MouseEventData const*, double delta_x, double delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y);
}

static UIEventData mouse_ui_event_data(Utf16FlyString const& type, MouseEventOptions const& options, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    UIEventInit event_init;
    event_init.bubbles = options.bubbles;
    event_init.cancelable = options.cancelable;
    event_init.composed = options.composed;
    event_init.view = options.view;
    event_init.detail = options.detail;
    return ui_event_data(type, event_init, time_stamp);
}

static MouseEventData mouse_event_data(MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y)
{
    u16 modifiers = 0;
    if (options.ctrl_key)
        modifiers |= MouseEventData::Ctrl;
    if (options.shift_key)
        modifiers |= MouseEventData::Shift;
    if (options.alt_key)
        modifiers |= MouseEventData::Alt;
    if (options.meta_key)
        modifiers |= MouseEventData::Meta;
    return {
        .screen_x = options.screen_x,
        .screen_y = options.screen_y,
        .page_x = page_x,
        .page_y = page_y,
        .client_x = options.client_x,
        .client_y = options.client_y,
        .offset_x = offset_x,
        .offset_y = offset_y,
        .movement_x = options.movement_x,
        .movement_y = options.movement_y,
        .button = options.button,
        .buttons = options.buttons,
        .modifiers = modifiers,
    };
}

static void set_options_from_platform_event(MouseEventOptions& options, GC::Ptr<HTML::WindowProxy> window_proxy, CSSPixelPoint screen, CSSPixelPoint client, Optional<CSSPixelPoint> movement, unsigned buttons, unsigned modifiers, int detail)
{
    options.bubbles = true;
    options.cancelable = true;
    options.composed = true;
    options.view = window_proxy;
    options.detail = detail;
    options.ctrl_key = modifiers & Mod_Ctrl;
    options.shift_key = modifiers & Mod_Shift;
    options.alt_key = modifiers & Mod_Alt;
    options.meta_key = modifiers & Mod_Super;
    options.screen_x = screen.x().to_double();
    options.screen_y = screen.y().to_double();
    options.client_x = client.x().to_double();
    options.client_y = client.y().to_double();
    if (movement.has_value()) {
        options.movement_x = movement->x().to_double();
        options.movement_y = movement->y().to_double();
    }
    options.buttons = buttons;
}

GC::Ref<DOM::Event> create_mouse_event(Utf16FlyString const& type, MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = mouse_ui_event_data(type, options, time_stamp);
    auto data = mouse_event_data(options, page_x, page_y, offset_x, offset_y);
    return *web_ui_events_create_mouse_event(&event, options.related_target.ptr(), &data);
}

GC::Ref<DOM::Event> create_mouse_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, GC::Ptr<HTML::WindowProxy> window_proxy, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, Optional<CSSPixelPoint> movement, unsigned button, unsigned buttons, unsigned modifiers, int detail)
{
    MouseEventOptions options;
    set_options_from_platform_event(options, window_proxy, screen, client, movement, buttons, modifiers, detail);
    options.button = mouse_button_to_button_code(static_cast<MouseButton>(button));
    return create_mouse_event(type, options, page.x().to_double(), page.y().to_double(), offset.x().to_double(), offset.y().to_double(), time_stamp);
}

GC::Ref<DOM::Event> create_mouse_event_from_mouse_event(DOM::Event const& mouse_event, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_ui_events_create_mouse_event_from_mouse_event(&mouse_event, time_stamp);
}

Optional<MouseEventData> mouse_event_attributes(DOM::Event const& event)
{
    MouseEventData data;
    if (!web_ui_events_mouse_event_attributes(&event, &data))
        return {};
    return data;
}

i32 mouse_event_detail(DOM::Event const& event)
{
    return web_ui_events_mouse_event_detail(&event);
}

void set_mouse_event_offset(DOM::Event& event, double offset_x, double offset_y)
{
    web_ui_events_mouse_event_set_offset(&event, offset_x, offset_y);
}

static GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp, bool with_coalesced_event)
{
    // https://w3c.github.io/pointerevents/#coalesced-events
    // For trusted pointermove and pointerrawupdate events, the list is a sequence of all PointerEvents that were
    // coalesced into this event. [...] As a result, the coalesced events lists for these events always contain at
    // least one event. For all other trusted event types, it is an empty list.
    // NB: We do not coalesce platform events, so the only coalesced event is a copy of the dispatched event itself.
    with_coalesced_event = with_coalesced_event && type.is_one_of(EventNames::pointermove, EventNames::pointerrawupdate);
    auto event = mouse_ui_event_data(type, options, time_stamp);
    auto mouse_data = mouse_event_data(options, page_x, page_y, offset_x, offset_y);
    PointerEventData data {
        .width = options.width,
        .height = options.height,
        .altitude_angle = options.altitude_angle,
        .azimuth_angle = options.azimuth_angle,
        .pointer_id = options.pointer_id,
        .pressure = options.pressure,
        .tangential_pressure = options.tangential_pressure,
        .tilt_x = options.tilt_x,
        .tilt_y = options.tilt_y,
        .twist = options.twist,
        .persistent_device_id = 0,
        .is_primary = options.is_primary,
    };
    return *web_ui_events_create_pointer_event(&event, options.related_target.ptr(), with_coalesced_event, &mouse_data, &data, options.pointer_type.raw_identity());
}

GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return create_pointer_event(type, options, page_x, page_y, offset_x, offset_y, time_stamp, false);
}

GC::Ref<DOM::Event> create_pointer_event_with_coalesced_events(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return create_pointer_event(type, options, page_x, page_y, offset_x, offset_y, time_stamp, true);
}

GC::Ref<DOM::Event> create_pointer_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, GC::Ptr<HTML::WindowProxy> window_proxy, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, Optional<CSSPixelPoint> movement, unsigned button, unsigned buttons, unsigned modifiers, int detail)
{
    PointerEventOptions options;
    set_options_from_platform_event(options, window_proxy, screen, client, movement, buttons, modifiers, detail);
    options.pointer_id = mouse_pointer_id;
    options.pointer_type = PointerTypes::Mouse;
    // https://w3c.github.io/pointerevents/#click
    // For these events, all PointerEvent specific attributes (defined in this spec) other than pointerId and
    // pointerType MUST have their default values.
    if (type != EventNames::click && type != EventNames::auxclick && type != EventNames::contextmenu) {
        options.is_primary = true;
        options.pressure = type != EventNames::pointerup && buttons ? active_pressure_default_in_active_button_state : 0;
    }
    options.button = mouse_button_to_button_code(static_cast<MouseButton>(button));
    return create_pointer_event(type, options, page.x().to_double(), page.y().to_double(), offset.x().to_double(), offset.y().to_double(), time_stamp, true);
}

Optional<Utf16FlyString> pointer_event_pointer_type(DOM::Event const& event)
{
    FlatPtr pointer_type = 0;
    if (!web_ui_events_pointer_event_pointer_type(&event, &pointer_type))
        return {};
    return Utf16FlyString::adopt_raw(pointer_type);
}

GC::Ref<DOM::Event> create_wheel_event_from_platform_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, GC::Ptr<HTML::WindowProxy> window_proxy, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, double delta_x, double delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, unsigned button, unsigned buttons, unsigned modifiers, WheelEventIsCancelable is_cancelable)
{
    MouseEventOptions options;
    set_options_from_platform_event(options, window_proxy, screen, client, {}, buttons, modifiers, 0);
    options.cancelable = is_cancelable == WheelEventIsCancelable::Yes;
    options.button = button;
    auto event = mouse_ui_event_data(type, options, time_stamp);
    auto data = mouse_event_data(options, page.x().to_double(), page.y().to_double(), offset.x().to_double(), offset.y().to_double());
    return *web_ui_events_create_wheel_event(&event, &data, delta_x, delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y);
}

}
