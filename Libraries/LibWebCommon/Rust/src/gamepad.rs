/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Span;

// https://w3c.github.io/gamepad/#dfn-button-press-threshold
// For buttons which do not have a digital switch to indicate a pure pressed or released state, the user
// agent MUST choose a button press threshold to indicate the button as pressed when its value is above a
// certain amount. If the platform API gives a recommended value, the user agent SHOULD use that. In other
// cases, the user agent SHOULD choose some other reasonable value.
const ANALOG_BUTTON_PRESS_THRESHOLD: f64 = 0.1;

const AXIS_GESTURE_THRESHOLD: f64 = 0.5;

/// What an axis or a button of a gamepad reports, and the range that the device gives for it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GamepadInput {
    pub logical_value: i16,
    pub logical_minimum: i16,
    pub logical_maximum: i16,
}

impl GamepadInput {
    /// https://w3c.github.io/gamepad/#dfn-map-and-normalize-buttons
    #[must_use]
    pub fn normalized_button_value(self) -> f64 {
        let minimum = f64::from(self.logical_minimum);
        (f64::from(self.logical_value) - minimum) / (f64::from(self.logical_maximum) - minimum)
    }

    /// https://w3c.github.io/gamepad/#dfn-map-and-normalize-axes
    #[must_use]
    pub fn normalized_axis_value(self) -> f64 {
        let minimum = f64::from(self.logical_minimum);
        2.0 * (f64::from(self.logical_value) - minimum) / (f64::from(self.logical_maximum) - minimum) - 1.0
    }

    /// https://w3c.github.io/gamepad/#dfn-map-and-normalize-buttons
    #[must_use]
    pub fn is_pressed_button(self) -> bool {
        // NB: Buttons with a logical maximum of 1 have a digital switch.
        if self.logical_maximum == 1 {
            return self.logical_value == 1;
        }
        self.normalized_button_value() > ANALOG_BUTTON_PRESS_THRESHOLD
    }
}

/// https://w3c.github.io/gamepad/#dfn-gamepad-user-gesture
pub fn contains_gamepad_user_gesture(
    mut buttons: impl Iterator<Item = GamepadInput>,
    mut axes: impl Iterator<Item = GamepadInput>,
) -> bool {
    // A gamepad contains a gamepad user gesture if the current input state indicates that the user is currently
    // interacting with the gamepad. The user agent MUST provide an algorithm to check if the input state contains a
    // gamepad user gesture. For buttons that support a neutral default value and have reported a pressed value of
    // false at least once, a pressed value of true SHOULD be considered interaction. If a button does not support a
    // neutral default value (for example, a toggle switch), then a pressed value of true SHOULD NOT be considered
    // interaction. If a button has never reported a pressed value of false then it SHOULD NOT be considered
    // interaction. Axis movements SHOULD be considered interaction if the axis supports a neutral default value, the
    // current displacement from neutral is greater than a threshold chosen by the user agent, and the axis has
    // reported a value below the threshold at least once. If an axis does not support a neutral default value (for
    // example, an axis for a joystick that does not self-center), or an axis has never reported a value below the axis
    // gesture threshold, then the axis SHOULD NOT be considered when checking for interaction. The axis gesture
    // threshold SHOULD be large enough that random jitter is not considered interaction.

    // NB: This roughly follows Chrome, where it exposes gamepads if a button is pressed (even if it's held across a
    //     refresh) or an absolute axis is above 0.5.
    buttons.any(GamepadInput::is_pressed_button)
        || axes.any(|axis| axis.normalized_axis_value().abs() > AXIS_GESTURE_THRESHOLD)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_gamepad_inputs_contain_user_gesture(
    buttons: Span<'_, GamepadInput>,
    axes: Span<'_, GamepadInput>,
) -> bool {
    contains_gamepad_user_gesture(buttons.as_slice().iter().copied(), axes.as_slice().iter().copied())
}
