/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibGC/Heap.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Internals/InternalGamepad.h>
#include <LibWeb/Internals/Internals.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::Internals {

GC_DEFINE_ALLOCATOR(InternalGamepad);

GC::Ref<InternalGamepad> InternalGamepad::create(HTML::Window& window, GC::Ref<Internals> internals, Gamepad::VirtualGamepad virtual_gamepad)
{
    return GC::Heap::the().allocate<InternalGamepad>(window, internals, move(virtual_gamepad));
}

InternalGamepad::InternalGamepad(HTML::Window& window, GC::Ref<Internals> internals, Gamepad::VirtualGamepad virtual_gamepad)
    : m_window(window)
    , m_handle(virtual_gamepad.handle)
    , m_buttons(move(virtual_gamepad.buttons))
    , m_axes(move(virtual_gamepad.axes))
    , m_triggers(move(virtual_gamepad.triggers))
    , m_internals(internals)
{
}

InternalGamepad::~InternalGamepad() = default;

void InternalGamepad::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_window);
    visitor.visit(m_internals);
}

void InternalGamepad::finalize()
{
    Base::finalize();
    disconnect();
}

Page& InternalGamepad::page() const
{
    return m_window->page();
}

void InternalGamepad::set_button(i32 button, bool down)
{
    page().client().set_virtual_gamepad_button(m_handle, button, down);
}

void InternalGamepad::set_axis(i32 axis, i16 value)
{
    page().client().set_virtual_gamepad_axis(m_handle, axis, value);
}

JsonArray InternalGamepad::received_rumble_effects() const
{
    JsonArray received_rumble_effects;
    auto received_effects = page().client().virtual_gamepad_received_rumble_effects(m_handle);
    for (auto const& received_rumble_effect : received_effects.dual_rumble_effects) {
        JsonObject object;
        object.set("lowFrequencyRumble"sv, received_rumble_effect.low_frequency_rumble);
        object.set("highFrequencyRumble"sv, received_rumble_effect.high_frequency_rumble);
        received_rumble_effects.must_append(move(object));
    }
    return received_rumble_effects;
}

JsonArray InternalGamepad::received_rumble_trigger_effects() const
{
    JsonArray received_rumble_trigger_effects;
    auto received_effects = page().client().virtual_gamepad_received_rumble_effects(m_handle);
    for (auto const& received_rumble_trigger_effect : received_effects.trigger_rumble_effects) {
        JsonObject object;
        object.set("leftRumble"sv, received_rumble_trigger_effect.left_rumble);
        object.set("rightRumble"sv, received_rumble_trigger_effect.right_rumble);
        received_rumble_trigger_effects.must_append(move(object));
    }
    return received_rumble_trigger_effects;
}

void InternalGamepad::disconnect()
{
    if (m_disconnected)
        return;
    m_disconnected = true;

    m_internals->disconnect_virtual_gamepad(*this);
    page().client().disconnect_virtual_gamepad(m_handle);
}

// NB: Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/internals/internal_gamepad.rs.
extern "C" {
void web_internal_gamepad_buttons(InternalGamepad const&, ReadonlySpan<i32>& out);
void web_internal_gamepad_axes(InternalGamepad const&, ReadonlySpan<i32>& out);
void web_internal_gamepad_triggers(InternalGamepad const&, ReadonlySpan<i32>& out);
void web_internal_gamepad_set_button(InternalGamepad&, i32 button, bool down);
void web_internal_gamepad_set_axis(InternalGamepad&, i32 axis, i16 value);
void web_internal_gamepad_received_rumble_effects(InternalGamepad const&, void* context, WebDriver::JSONNodeSteps);
void web_internal_gamepad_received_rumble_trigger_effects(InternalGamepad const&, void* context, WebDriver::JSONNodeSteps);
void web_internal_gamepad_disconnect(InternalGamepad&);
}

void web_internal_gamepad_buttons(InternalGamepad const& gamepad, ReadonlySpan<i32>& out)
{
    out = gamepad.buttons();
}

void web_internal_gamepad_axes(InternalGamepad const& gamepad, ReadonlySpan<i32>& out)
{
    out = gamepad.axes();
}

void web_internal_gamepad_triggers(InternalGamepad const& gamepad, ReadonlySpan<i32>& out)
{
    out = gamepad.triggers();
}

void web_internal_gamepad_set_button(InternalGamepad& gamepad, i32 button, bool down)
{
    gamepad.set_button(button, down);
}

void web_internal_gamepad_set_axis(InternalGamepad& gamepad, i32 axis, i16 value)
{
    gamepad.set_axis(axis, value);
}

// The dual-rumble effects the virtual gamepad received, in the order it received them.
void web_internal_gamepad_received_rumble_effects(InternalGamepad const& gamepad, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(gamepad.received_rumble_effects(), context, steps);
}

// The trigger-rumble effects the virtual gamepad received, in the order it received them.
void web_internal_gamepad_received_rumble_trigger_effects(InternalGamepad const& gamepad, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(gamepad.received_rumble_trigger_effects(), context, steps);
}

void web_internal_gamepad_disconnect(InternalGamepad& gamepad)
{
    gamepad.disconnect();
}

}
