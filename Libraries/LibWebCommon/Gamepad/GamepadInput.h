/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebCommon/Export.h>
#include <LibWebCommon/Gamepad/GamepadSnapshot.h>

namespace Web::Gamepad {

WEBCOMMON_API bool contains_gamepad_user_gesture(GamepadDescription const&, GamepadState const&);

}
