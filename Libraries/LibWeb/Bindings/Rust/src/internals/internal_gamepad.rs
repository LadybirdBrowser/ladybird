/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InternalGamepad, the virtual gamepad that tests drive.

use core::ffi::c_void;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};
use crate::internals::internals::report_value;
use crate::webdriver::json::JsonNodeSteps;

// NB: Defined by C++, in Libraries/LibWeb/Internals/InternalGamepad.cpp.
unsafe extern "C" {
    fn web_internal_gamepad_received_rumble_effects(gamepad: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internal_gamepad_received_rumble_trigger_effects(
        gamepad: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
}

/// The dual-rumble effects the virtual gamepad received, as an array of objects with null prototypes.
pub(crate) fn get_received_rumble_effects<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let gamepad = this.cell().as_ptr();
    // SAFETY: The InternalGamepad object is live, and the steps outlive the call.
    let (effects, ()) = report_value(cx, None, &[], |context, steps| unsafe {
        web_internal_gamepad_received_rumble_effects(gamepad, context, steps);
    });
    Ok(effects.to_world_value(cx))
}

/// The trigger-rumble effects the virtual gamepad received, as an array of objects with null prototypes.
pub(crate) fn get_received_rumble_trigger_effects<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let gamepad = this.cell().as_ptr();
    // SAFETY: The InternalGamepad object is live, and the steps outlive the call.
    let (effects, ()) = report_value(cx, None, &[], |context, steps| unsafe {
        web_internal_gamepad_received_rumble_trigger_effects(gamepad, context, steps);
    });
    Ok(effects.to_world_value(cx))
}
