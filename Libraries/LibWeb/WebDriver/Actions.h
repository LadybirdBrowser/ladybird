/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/JsonValue.h>
#include <AK/StringView.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibGfx/Point.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/WebDriver/Error.h>
#include <LibWebCommon/WebDriver/Response.h>

namespace Web::WebDriver {

// The input of a pointer or a wheel, as PointerInput in Bindings/Rust/src/webdriver/action_dispatch.rs lays it out.
struct PointerInput {
    CSSPixelPoint position;
    double wheel_delta_x;
    double wheel_delta_y;
    double wheel_tick_120ths_x;
    double wheel_tick_120ths_y;
    PointerProperties properties;
    Gfx::Point<double> const* locked_pointer_movement;
    UIEvents::KeyModifier modifiers;
    i32 click_count;
    UIEvents::MouseButton button;
    UIEvents::MouseButton buttons;
    MouseEvent::Type type;
    WheelDeltaPrecision wheel_delta_precision;
    ScrollGesturePhase scroll_gesture_phase;
    bool is_in_viewport_of_document;
};

// The input of a key, as KeyInput in Bindings/Rust/src/webdriver/action_dispatch.rs lays it out.
struct KeyInput {
    TextEditingCommand const* editing_command;
    UIEvents::KeyModifier modifiers;
    u32 code_point;
    UIEvents::KeyCode key;
    UIEvents::KeyCode physical_key;
    UIEvents::KeyCode unmodified_key;
    bool is_down;
    bool repeat;
    bool should_insert_text;
    bool has_editing_binding;
};

MouseEvent mouse_event_from(DOM::Document&, PointerInput const&);
KeyEvent key_event_from(KeyInput const&);

using OnActionsComplete = GC::Ref<GC::Function<void(Web::WebDriver::Response)>>;

// Private command-boundary snapshots contain sources and cancellation records, never live action queue tokens.
WEB_API JsonValue serialize_input_state(Page&);
WEB_API ErrorOr<void, Error> restore_input_state(Page&, JsonValue const&);

// Forgets the input state of the page and the actions that have not finished.
WEB_API void reset_input(Page&);

}

namespace Web::WebDriver::BiDi {

// https://w3c.github.io/webdriver-bidi/#command-input-performActions
WEB_API void perform_actions(HTML::Navigable&, JsonValue const& parameters, OnActionsComplete);

// https://w3c.github.io/webdriver-bidi/#command-input-releaseActions
WEB_API void release_actions(HTML::Navigable&, OnActionsComplete);

}
