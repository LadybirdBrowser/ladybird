/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/Gamepad/GamepadInput.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::Gamepad {

static Vector<FFI::GamepadInput, 32> inputs(Vector<i16> const& values, Vector<GamepadInputDescriptor> const& descriptors)
{
    Vector<FFI::GamepadInput, 32> inputs;
    for (size_t i = 0; i < min(values.size(), descriptors.size()); ++i)
        inputs.append({ values[i], descriptors[i].logical_minimum, descriptors[i].logical_maximum });
    return inputs;
}

bool contains_gamepad_user_gesture(GamepadDescription const& description, GamepadState const& state)
{
    auto buttons = inputs(state.button_values, description.buttons);
    auto axes = inputs(state.axis_values, description.axes);
    return FFI::rust_gamepad_inputs_contain_user_gesture(buttons.span(), axes.span());
}

}
