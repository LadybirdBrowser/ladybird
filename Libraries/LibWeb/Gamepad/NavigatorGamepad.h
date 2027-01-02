/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>

namespace Web::Gamepad {

WEB_API void handle_gamepad_connected(Page&, GamepadDescription const&);
WEB_API void handle_gamepad_updated(Page&, GamepadState const&);
WEB_API void handle_gamepad_disconnected(Page&, GamepadHandle);

}
