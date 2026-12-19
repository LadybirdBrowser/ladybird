/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>

namespace Web::Gamepad {

void handle_gamepad_connected(HTML::Window&, GamepadDescription const&);
void handle_gamepad_updated(HTML::Window&, GamepadState const&);
void handle_gamepad_disconnected(HTML::Window&, GamepadHandle);

}
