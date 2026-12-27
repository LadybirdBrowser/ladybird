/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/Actions.h>
#include <LibWeb/WebDriver/JSON.h>
#include <LibWebCommon/Page/InputEvent.h>

namespace Web::WebDriver {

extern "C" {

// Defined in Bindings/Rust/src/webdriver/input_commands.rs.
void web_webdriver_serialize_input_state(GC::Ref<GC::ForeignCell> page, JSONBuilder&);
bool web_webdriver_restore_input_state(Optional<Error>&, GC::Ref<GC::ForeignCell> page, ReadonlySpan<JSONNode> snapshot);
void web_webdriver_reset_input(GC::Ref<GC::ForeignCell> page);
void web_bidi_enqueue_input_command(GC::Ref<GC::ForeignCell> page, HTML::LocalNavigable&, ReadonlySpan<JSONNode> const* parameters, GC::Cell& on_complete);

void web_webdriver_send_pointer_input(DOM::Document&, PointerInput const&, GC::Cell& cell, void (*steps)(GC::Cell*));
void web_webdriver_send_key_input(DOM::Document&, KeyInput const&);

void web_webdriver_send_pointer_input(DOM::Document& document, PointerInput const& input, GC::Cell& cell, void (*steps)(GC::Cell*))
{
    document.page().client().page_did_request_webdriver_mouse_event(document.navigable()->local_root()->id(), mouse_event_from(document, input), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { cell }, steps), [](auto& cell, auto steps) {
        steps(cell.ptr());
    }));
}

void web_webdriver_send_key_input(DOM::Document& document, KeyInput const& input)
{
    if (input.is_down)
        document.page().handle_keydown(key_event_from(input));
    else
        document.page().handle_keyup(key_event_from(input));
}
}

MouseEvent mouse_event_from(DOM::Document& document, PointerInput const& input)
{
    auto& page = document.page();
    auto position = page.css_to_device_point(input.is_in_viewport_of_document ? document.navigable()->to_page_position(input.position) : input.position);
    MouseEvent event;
    event.type = input.type;
    event.position = position;
    event.screen_position = position;
    event.button = input.button;
    event.buttons = input.buttons;
    event.modifiers = input.modifiers;
    event.wheel_delta_x = input.wheel_delta_x;
    event.wheel_delta_y = input.wheel_delta_y;
    event.wheel_tick_120ths_x = input.wheel_tick_120ths_x;
    event.wheel_tick_120ths_y = input.wheel_tick_120ths_y;
    event.wheel_delta_precision = input.wheel_delta_precision;
    event.scroll_gesture_phase = input.scroll_gesture_phase;
    event.click_count = input.click_count;
    // NB: Native mouse input keeps the empty payload and avoids allocating per-action pointer data.
    if (input.properties.pointer_type != PointerType::Mouse)
        event.pointer_data = PointerInputData { input.properties };
    if (auto const* movement = input.locked_pointer_movement)
        event.locked_pointer_movement = movement->scaled(page.client().device_pixels_per_css_pixel()).to_type<float>();
    return event;
}

KeyEvent key_event_from(KeyInput const& input)
{
    KeyEvent event {
        .type = input.is_down ? KeyEvent::Type::KeyDown : KeyEvent::Type::KeyUp,
        .key = input.key,
        .modifiers = input.modifiers,
        .code_point = input.code_point,
        .repeat = input.repeat,
        .should_insert_text = input.should_insert_text,
        .physical_key = input.physical_key,
        .unmodified_key = input.unmodified_key,
    };
    event.native_editing_binding_resolved = input.has_editing_binding;
    if (input.editing_command)
        event.editing_commands.append(*input.editing_command);
    return event;
}

JsonValue serialize_input_state(Page& page)
{
    return build_json_value([&](auto& builder) { web_webdriver_serialize_input_state(page.state(), builder); });
}

ErrorOr<void, Error> restore_input_state(Page& page, JsonValue const& snapshot)
{
    Optional<Error> error;
    lend_json_nodes(snapshot, [&](ReadonlySpan<JSONNode> nodes) {
        web_webdriver_restore_input_state(error, page.state(), nodes);
    });
    if (error.has_value())
        return error.release_value();
    return {};
}

void reset_input(Page& page)
{
    web_webdriver_reset_input(page.state());
}

}

namespace Web::WebDriver::BiDi {

static void enqueue_an_input_command(HTML::Navigable& navigable, ReadonlySpan<JSONNode> const* parameters, OnActionsComplete on_complete)
{
    auto* local_navigable = as_if<HTML::LocalNavigable>(navigable);
    if (!local_navigable)
        return on_complete->function()(Error::from_code(ErrorCode::NoSuchFrame, "Browsing context not found"sv));
    web_bidi_enqueue_input_command(local_navigable->page().state(), *local_navigable, parameters, on_complete);
}

void perform_actions(HTML::Navigable& navigable, JsonValue const& parameters, OnActionsComplete on_complete)
{
    lend_json_nodes(parameters, [&](ReadonlySpan<JSONNode> nodes) {
        enqueue_an_input_command(navigable, &nodes, on_complete);
    });
}

void release_actions(HTML::Navigable& navigable, OnActionsComplete on_complete)
{
    enqueue_an_input_command(navigable, nullptr, on_complete);
}

}
