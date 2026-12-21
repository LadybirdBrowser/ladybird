/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InternalGamepad, the virtual gamepad that tests drive.

use core::ffi::c_void;

use ak::Span;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};
use crate::internals::internals::report_value;
use crate::webdriver::json::JsonNodeSteps;

// NB: Defined by C++, in Libraries/LibWeb/Internals/InternalGamepad.cpp.
unsafe extern "C" {
    fn web_internal_gamepad_buttons(gamepad: *mut c_void, out: &mut Span<'_, i32>);
    fn web_internal_gamepad_axes(gamepad: *mut c_void, out: &mut Span<'_, i32>);
    fn web_internal_gamepad_triggers(gamepad: *mut c_void, out: &mut Span<'_, i32>);
    fn web_internal_gamepad_set_button(gamepad: *mut c_void, button: i32, down: bool);
    fn web_internal_gamepad_set_axis(gamepad: *mut c_void, axis: i32, value: i16);
    fn web_internal_gamepad_disconnect(gamepad: *mut c_void);
    fn web_internal_gamepad_received_rumble_effects(gamepad: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internal_gamepad_received_rumble_trigger_effects(
        gamepad: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
}

fn list(this: &CppInterface, steps: unsafe extern "C" fn(*mut c_void, &mut Span<'_, i32>)) -> Vec<i32> {
    let mut values = Span::default();
    // SAFETY: The InternalGamepad object is live, and the values are copied before it changes them.
    unsafe { steps(this.cell().as_ptr(), &mut values) };
    values.as_slice().to_vec()
}

pub(crate) fn buttons(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
    Ok(list(this, web_internal_gamepad_buttons))
}

pub(crate) fn axes(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
    Ok(list(this, web_internal_gamepad_axes))
}

pub(crate) fn triggers(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<i32>> {
    Ok(list(this, web_internal_gamepad_triggers))
}

pub(crate) fn set_button(this: &CppInterface, _: &BrandedCallContext<'_>, button: i32, down: bool) -> WebIdlResult<()> {
    // SAFETY: The InternalGamepad object is live.
    unsafe { web_internal_gamepad_set_button(this.cell().as_ptr(), button, down) };
    Ok(())
}

pub(crate) fn set_axis(this: &CppInterface, _: &BrandedCallContext<'_>, axis: i32, value: i16) -> WebIdlResult<()> {
    // SAFETY: The InternalGamepad object is live.
    unsafe { web_internal_gamepad_set_axis(this.cell().as_ptr(), axis, value) };
    Ok(())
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

pub(crate) fn disconnect(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The InternalGamepad object is live.
    unsafe { web_internal_gamepad_disconnect(this.cell().as_ptr()) };
    Ok(())
}
