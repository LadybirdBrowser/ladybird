/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibWeb/Gamepad/GamepadRegistry.h>
#include <LibWeb/Gamepad/NavigatorGamepad.h>
#include <LibWeb/Page/Page.h>

namespace Web::Gamepad {

extern "C" {
// Defined in Bindings/Rust/src/gamepad/exports.rs.
void web_page_gamepad_connected(GC::ForeignCell& page_state, ReadonlyBytes description);
void web_page_gamepad_updated(GC::ForeignCell& page_state, ReadonlyBytes state);
void web_page_gamepad_disconnected(GC::ForeignCell& page_state, GamepadHandle);

// Called by Bindings/Rust/src/gamepad/navigator_gamepad.rs.
void web_gamepad_for_each_connected_gamepad(void* context, void (*callback)(void* context, ReadonlyBytes description));
}

template<typename T>
static IPC::MessageBuffer encoded(T const& value)
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    MUST(encoder.encode(value));
    return buffer;
}

void handle_gamepad_connected(Page& page, GamepadDescription const& description)
{
    web_page_gamepad_connected(page.state(), encoded(description).data());
}

void handle_gamepad_updated(Page& page, GamepadState const& state)
{
    web_page_gamepad_updated(page.state(), encoded(state).data());
}

void handle_gamepad_disconnected(Page& page, GamepadHandle handle)
{
    web_page_gamepad_disconnected(page.state(), handle);
}

void web_gamepad_for_each_connected_gamepad(void* context, void (*callback)(void* context, ReadonlyBytes description))
{
    GamepadRegistry::the().for_each_connected_gamepad([&](GamepadDescription const& description) {
        callback(context, encoded(description).data());
    });
}

}
