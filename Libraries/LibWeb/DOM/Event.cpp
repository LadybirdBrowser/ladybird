/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

namespace Web::DOM {

static_assert(sizeof(RustFFI::EventPathItem) == 16 && alignof(RustFFI::EventPathItem) == 4);
static_assert(offsetof(RustFFI::EventPathItem, invocation_target) == 0);
static_assert(offsetof(RustFFI::EventPathItem, shadow_adjusted_target) == 4);
static_assert(offsetof(RustFFI::EventPathItem, related_target) == 8);
static_assert(offsetof(RustFFI::EventPathItem, invocation_target_in_shadow_tree) == 12);
static_assert(offsetof(RustFFI::EventPathItem, root_of_closed_tree) == 13);
static_assert(offsetof(RustFFI::EventPathItem, slot_in_closed_tree) == 14);
static_assert(sizeof(RustFFI::EventPath) == 32 && alignof(RustFFI::EventPath) == 8);
static_assert(offsetof(RustFFI::EventPath, items) == 0);
static_assert(offsetof(RustFFI::EventPath, size) == 8);
static_assert(offsetof(RustFFI::EventPath, capacity) == 12);
static_assert(offsetof(RustFFI::EventPath, touch_targets) == 16);
static_assert(offsetof(RustFFI::EventPath, touch_target_count) == 24);
static_assert(offsetof(RustFFI::EventPath, event_kind) == 28);
static_assert(sizeof(RustFFI::EventCore) == 88 && alignof(RustFFI::EventCore) == 8);
static_assert(offsetof(RustFFI::EventCore, target) == 0);
static_assert(offsetof(RustFFI::EventCore, related_target) == 4);
static_assert(offsetof(RustFFI::EventCore, current_target) == 8);
static_assert(offsetof(RustFFI::EventCore, event_phase) == 12);
static_assert(offsetof(RustFFI::EventCore, bubbles) == 13);
static_assert(offsetof(RustFFI::EventCore, cancelable) == 14);
static_assert(offsetof(RustFFI::EventCore, stop_propagation) == 15);
static_assert(offsetof(RustFFI::EventCore, stop_immediate_propagation) == 16);
static_assert(offsetof(RustFFI::EventCore, canceled) == 17);
static_assert(offsetof(RustFFI::EventCore, in_passive_listener) == 18);
static_assert(offsetof(RustFFI::EventCore, composed) == 19);
static_assert(offsetof(RustFFI::EventCore, initialized) == 20);
static_assert(offsetof(RustFFI::EventCore, dispatch) == 21);
static_assert(offsetof(RustFFI::EventCore, is_trusted) == 22);
static_assert(offsetof(RustFFI::EventCore, is_for_one_world) == 23);
static_assert(offsetof(RustFFI::EventCore, path) == 24);
static_assert(offsetof(RustFFI::EventCore, type) == 56);
static_assert(offsetof(RustFFI::EventCore, time_stamp) == 64);

// Defined in Bindings/Rust/src/dom/event.rs.
extern "C" Event* web_dom_event_create(FlatPtr type, bool bubbles, bool cancelable, bool composed, HighResolutionTime::DOMHighResTimeStamp);

// https://dom.spec.whatwg.org/#concept-event-create
GC::Ref<Event> Event::create(HTML::EnvironmentSettingsObject const& relevant_settings_object, Utf16FlyString const& event_name, EventInit const& event_init)
{
    return create(event_name, event_init, HighResolutionTime::current_high_resolution_time(relevant_settings_object));
}

// https://dom.spec.whatwg.org/#concept-event-create
GC::Ref<Event> Event::create(Utf16FlyString const& event_name, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return create(event_name, {}, time_stamp);
}

// https://dom.spec.whatwg.org/#concept-event-create
GC::Ref<Event> Event::create(Utf16FlyString const& event_name, EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_dom_event_create(event_name.raw_identity(), event_init.bubbles, event_init.cancelable, event_init.composed, time_stamp);
}

void Event::prevent_default()
{
    // The preventDefault() method steps are to set the canceled flag with this.

    // https://dom.spec.whatwg.org/#set-the-canceled-flag
    if (core().cancelable && !core().in_passive_listener)
        core().canceled = true;
}

enum class EventWindowValue : u8 {
    TargetOrComposedPath,
    CurrentTarget,
};

// Called by Bindings/Rust/src/dom/event.rs.
extern "C" HTML::WindowProxy* web_dom_event_window_proxy(EventTarget&, EventWindowValue);

// NB: The WindowProxy that the bindings convert a Window to for an event, which they map into the world of the realm of
//     the call: that of its browsing context. A Window without one is its own wrapper as the target or in the composed
//     path, and its WindowProxy as the currentTarget.
HTML::WindowProxy* web_dom_event_window_proxy(EventTarget& target, EventWindowValue which)
{
    auto& window = as<HTML::Window>(target);
    if (auto browsing_context = window.browsing_context())
        return browsing_context->window_proxy();
    if (which == EventWindowValue::CurrentTarget)
        return window.window().ptr();
    // NB: The Rust bindings wrap the Window.
    return nullptr;
}

}
