/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/UIEvents/PointerTypes.h>
#include <LibWebCommon/UIEvents/KeyCode.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web::UIEvents {

// The state of a PointerEvent other than its MouseEvent and its pointerType (Bindings/Rust/src/ui_events/pointer_event.rs).
struct PointerEventData {
    WebIDL::Long pointer_id;
    double width;
    double height;
    float pressure;
    float tangential_pressure;
    WebIDL::Long tilt_x;
    WebIDL::Long tilt_y;
    WebIDL::Long twist;
    double altitude_angle;
    double azimuth_angle;
    bool is_primary;
    WebIDL::Long persistent_device_id;
};

extern "C" {

// Defined in Bindings/Rust/src/ui_events/mouse_event.rs, pointer_event.rs and wheel_event.rs.
void web_ui_events_initialize_mouse_event(JSVM*, DOM::Event*, MouseEventData const*);
void web_ui_events_initialize_mouse_event_from_mouse_event(JSVM*, DOM::Event*, Bindings::RustInterfaceCell const* original);
void web_ui_events_mouse_event_attributes(Bindings::RustInterfaceCell const*, MouseEventData*);
void web_ui_events_mouse_event_set_offset(Bindings::RustInterfaceCell*, double offset_x, double offset_y);
void web_ui_events_initialize_pointer_event(JSVM*, DOM::Event*, DOM::Event* coalesced_event, MouseEventData const*, PointerEventData const*, size_t pointer_type);
size_t web_ui_events_pointer_event_pointer_type(Bindings::RustInterfaceCell const*);
void web_ui_events_pointer_event_set_target_of_coalesced_events(Bindings::RustInterfaceCell const*, DOM::EventTarget*);
void web_ui_events_initialize_wheel_event(JSVM*, DOM::Event*, MouseEventData const*, double delta_x, double delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y);

// Called by Bindings/Rust/src/ui_events/mouse_event.rs and pointer_event.rs.
DOM::Node* web_ui_events_mouse_event_legacy_endpoint(DOM::Event const*, bool to_element);
bool web_ui_events_is_mouse_event(DOM::Event const*);
Bindings::RustInterfaceCell* web_ui_events_pointer_event_of_event(DOM::Event const*);
}

static JSVM* vm()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

static GC::Ref<Bindings::RustUIEvent> create_event(Utf16FlyString const& type, MouseEventOptions const& options, HighResolutionTime::DOMHighResTimeStamp time_stamp, Bindings::RustUIEvent::Kind kind)
{
    UIEventInit event_init;
    event_init.bubbles = options.bubbles;
    event_init.cancelable = options.cancelable;
    event_init.composed = options.composed;
    event_init.view = options.view;
    event_init.detail = options.detail;
    auto event = Bindings::RustUIEvent::create(type, event_init, time_stamp, kind);
    event->set_related_target(options.related_target);
    return event;
}

GC::Ref<DOM::Event> create_event_for_mouse_event(Utf16FlyString const& type, MouseEventOptions const& options, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return create_event(type, options, time_stamp, Bindings::RustUIEvent::Kind::MouseEvent);
}

MouseEventData mouse_event_data(MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y)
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
    auto event = create_event_for_mouse_event(type, options, time_stamp);
    auto data = mouse_event_data(options, page_x, page_y, offset_x, offset_y);
    web_ui_events_initialize_mouse_event(vm(), event.ptr(), &data);
    return event;
}

GC::Ref<DOM::Event> create_mouse_event_from_platform_event(JS::Object const& relevant_global_object, GC::Ptr<HTML::WindowProxy> window_proxy, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, Optional<CSSPixelPoint> movement, unsigned button, unsigned buttons, unsigned modifiers, int detail)
{
    MouseEventOptions options;
    set_options_from_platform_event(options, window_proxy, screen, client, movement, buttons, modifiers, detail);
    options.button = mouse_button_to_button_code(static_cast<MouseButton>(button));
    return create_mouse_event(type, options, page.x().to_double(), page.y().to_double(), offset.x().to_double(), offset.y().to_double(), HighResolutionTime::current_high_resolution_time(relevant_global_object));
}

GC::Ref<DOM::Event> create_mouse_event_from_mouse_event(DOM::Event const& mouse_event, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto const& original = as<Bindings::RustUIEvent>(mouse_event);
    MouseEventOptions options;
    options.view = original.view();
    options.detail = original.detail();
    options.related_target = original.related_target();
    auto event = create_event_for_mouse_event(original.type(), options, time_stamp);
    web_ui_events_initialize_mouse_event_from_mouse_event(vm(), event.ptr(), original.owner());
    return event;
}

Optional<MouseEventData> mouse_event_attributes(DOM::Event const& event)
{
    if (!event.is_mouse_event())
        return {};
    MouseEventData data;
    web_ui_events_mouse_event_attributes(as<Bindings::RustUIEvent>(event).owner(), &data);
    return data;
}

void set_mouse_event_offset(DOM::Event& event, double offset_x, double offset_y)
{
    web_ui_events_mouse_event_set_offset(as<Bindings::RustUIEvent>(event).owner(), offset_x, offset_y);
}

static GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp, bool with_coalesced_event)
{
    auto event = create_event(type, options, time_stamp, Bindings::RustUIEvent::Kind::PointerEvent);
    // https://w3c.github.io/pointerevents/#coalesced-events
    // For trusted pointermove and pointerrawupdate events, the list is a sequence of all PointerEvents that were
    // coalesced into this event. [...] As a result, the coalesced events lists for these events always contain at
    // least one event. For all other trusted event types, it is an empty list.
    // NB: We do not coalesce platform events, so the only coalesced event is a copy of the dispatched event itself.
    GC::Ptr<Bindings::RustUIEvent> coalesced_event;
    if (with_coalesced_event && (type == EventNames::pointermove || type == EventNames::pointerrawupdate)) {
        auto coalesced_options = options;
        coalesced_options.bubbles = false;
        coalesced_options.cancelable = false;
        coalesced_event = create_event(type, coalesced_options, time_stamp, Bindings::RustUIEvent::Kind::PointerEvent);
    }
    auto mouse_data = mouse_event_data(options, page_x, page_y, offset_x, offset_y);
    PointerEventData data {
        .pointer_id = options.pointer_id,
        .width = options.width,
        .height = options.height,
        .pressure = options.pressure,
        .tangential_pressure = options.tangential_pressure,
        .tilt_x = options.tilt_x,
        .tilt_y = options.tilt_y,
        .twist = options.twist,
        .altitude_angle = options.altitude_angle,
        .azimuth_angle = options.azimuth_angle,
        .is_primary = options.is_primary,
        .persistent_device_id = 0,
    };
    web_ui_events_initialize_pointer_event(vm(), event.ptr(), coalesced_event.ptr(), &mouse_data, &data, options.pointer_type.raw_identity());
    return event;
}

GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return create_pointer_event(type, options, page_x, page_y, offset_x, offset_y, time_stamp, false);
}

GC::Ref<DOM::Event> create_pointer_event_with_coalesced_events(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return create_pointer_event(type, options, page_x, page_y, offset_x, offset_y, time_stamp, true);
}

GC::Ref<DOM::Event> create_pointer_event_from_platform_event(JS::Object const& relevant_global_object, GC::Ptr<HTML::WindowProxy> window_proxy, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, Optional<CSSPixelPoint> movement, unsigned button, unsigned buttons, unsigned modifiers, int detail)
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
    return create_pointer_event(type, options, page.x().to_double(), page.y().to_double(), offset.x().to_double(), offset.y().to_double(), HighResolutionTime::current_high_resolution_time(relevant_global_object), true);
}

Optional<Utf16FlyString> pointer_event_pointer_type(DOM::Event const& event)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::PointerEvent);
    if (!owner)
        return {};
    return Utf16FlyString::adopt_raw(web_ui_events_pointer_event_pointer_type(owner));
}

void set_target_of_coalesced_events(DOM::Event& event)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::PointerEvent);
    VERIFY(owner);
    web_ui_events_pointer_event_set_target_of_coalesced_events(owner, event.target().ptr());
}

GC::Ref<DOM::Event> create_wheel_event_from_platform_event(JS::Object const& relevant_global_object, GC::Ptr<HTML::WindowProxy> window_proxy, Utf16FlyString const& type, CSSPixelPoint screen, CSSPixelPoint page, CSSPixelPoint client, CSSPixelPoint offset, double delta_x, double delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, unsigned button, unsigned buttons, unsigned modifiers, WheelEventIsCancelable is_cancelable)
{
    MouseEventOptions options;
    set_options_from_platform_event(options, window_proxy, screen, client, {}, buttons, modifiers, 0);
    options.cancelable = is_cancelable == WheelEventIsCancelable::Yes;
    options.button = button;
    auto event = create_event_for_mouse_event(type, options, HighResolutionTime::current_high_resolution_time(relevant_global_object));
    auto data = mouse_event_data(options, page.x().to_double(), page.y().to_double(), offset.x().to_double(), offset.y().to_double());
    web_ui_events_initialize_wheel_event(vm(), event.ptr(), &data, delta_x, delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y);
    return event;
}

// INTEROP: The legacy mouse endpoints use the current dispatch targets, reversing direction for exit events.
DOM::Node* web_ui_events_mouse_event_legacy_endpoint(DOM::Event const* event, bool to_element)
{
    bool is_exit_event = event->type().is_one_of(EventNames::mouseout, EventNames::mouseleave);
    auto endpoint = is_exit_event != to_element ? event->target() : event->related_target();
    return as_if<DOM::Node>(endpoint.ptr());
}

bool web_ui_events_is_mouse_event(DOM::Event const* event)
{
    return event->is_mouse_event();
}

Bindings::RustInterfaceCell* web_ui_events_pointer_event_of_event(DOM::Event const* event)
{
    return event->rust_event_owner(Bindings::InterfaceName::PointerEvent);
}

}
