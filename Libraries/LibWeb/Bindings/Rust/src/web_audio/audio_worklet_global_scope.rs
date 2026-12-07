/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of AudioWorkletGlobalScope.registerProcessor() that read the processor constructor, which the C++ steps of
//! the operation call.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, IteratorHint, Object, PropertyKey, ThrowCompletionOr, Value, Vm, get_iterator,
    iterator_to_list,
};

use super::audio_param::AutomationRate;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::pending_exception::completed_without_throwing;

/// What the steps append each AudioParamDescriptor with: the context, the name, whose AK::Utf16String they transfer,
/// the default value, the minimum value, the maximum value and the automation rate.
type AppendDescriptor = unsafe extern "C" fn(*mut c_void, usize, f32, f32, f32, AutomationRate);

/// A JS value converted to an AudioParamDescriptor, https://webaudio.github.io/web-audio-api/#AudioParamDescriptor, as
/// its name, default value, minimum value, maximum value and automation rate.
fn convert_parameter_descriptor(
    vm: &Vm,
    value: Value,
) -> ThrowCompletionOr<(Utf16String, f32, f32, f32, AutomationRate)> {
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }
    let object = value.as_object();

    let name_value = object.get(vm, &PropertyKey::from_utf8("name"))?;
    if name_value.is_undefined() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::MissingRequiredProperty, &[&"name"]);
    }
    let name = name_value.to_utf16_string(vm)?;

    let read_float_member = |member_name: &str, fallback: f32| -> ThrowCompletionOr<f32> {
        let member_value = object.get(vm, &PropertyKey::from_utf8(member_name))?;
        if member_value.is_undefined() {
            return Ok(fallback);
        }
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a float is the double rounded to the nearest float"
        )]
        let value = member_value.to_double(vm)? as f32;
        if value.is_infinite() || value.is_nan() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::InvalidRestrictedFloatingPointParameter,
                &[&member_name],
            );
        }
        Ok(value)
    };
    let default_value = read_float_member("defaultValue", 0.0)?;
    let min_value = read_float_member("minValue", f32::MIN)?;
    let max_value = read_float_member("maxValue", f32::MAX)?;

    let mut automation_rate = AutomationRate::ARate;
    let rate_value = object.get(vm, &PropertyKey::from_utf8("automationRate"))?;
    if !rate_value.is_undefined() {
        let rate_string = rate_value.to_utf16_string(vm)?;
        if rate_string == "a-rate" {
            automation_rate = AutomationRate::ARate;
        } else if rate_string == "k-rate" {
            automation_rate = AutomationRate::KRate;
        } else {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::InvalidEnumerationValue,
                &[&rate_string, &"AutomationRate"],
            );
        }
    }

    Ok((name, default_value, min_value, max_value, automation_rate))
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-registerprocessor
fn read_processor_constructor(
    vm: &Vm,
    processor_ctor: Gc<Object>,
    mut append_descriptor: impl FnMut(Utf16String, f32, f32, f32, AutomationRate),
) -> ThrowCompletionOr<()> {
    // 3. If the result of IsConstructor(argument=processorCtor) is false, throw a TypeError.
    if !Value::from_object(processor_ctor).is_constructor() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&"processorCtor"]);
    }

    // 4. Let prototype be the result of Get(O=processorCtor, P="prototype"). If prototype is not an Object, throw a
    //    TypeError.
    let prototype = processor_ctor.get(vm, &PropertyKey::from_utf8("prototype"))?;
    if !prototype.is_object() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAnObject,
            &[&"processorCtor.prototype"],
        );
    }

    // 5. Let parameterDescriptorsValue be the result of Get(O=processorCtor, P="parameterDescriptors").
    let parameter_descriptors_value = processor_ctor.get(vm, &PropertyKey::from_utf8("parameterDescriptors"))?;

    // 6. If parameterDescriptorsValue is not undefined:
    if !parameter_descriptors_value.is_undefined() {
        // 1. Let parameterDescriptorSequence be the result of the conversion from parameterDescriptorsValue to an IDL
        //    value of type sequence<AudioParamDescriptor>.
        let iterator = get_iterator(vm, parameter_descriptors_value, IteratorHint::Sync)?;
        let values = iterator_to_list(vm, &iterator)?;
        for index in 0..values.len() {
            let Some(value) = values.get(index) else {
                continue;
            };
            let (name, default_value, min_value, max_value, automation_rate) = convert_parameter_descriptor(vm, value)?;
            append_descriptor(name, default_value, min_value, max_value, automation_rate);
        }
    }

    Ok(())
}

/// Steps 3 to 6.1 of registerProcessor(), https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-registerprocessor,
/// which read the prototype and the parameter descriptors of the processor constructor that a C++ caller lends, and call
/// `append_descriptor` with `context` and each AudioParamDescriptor of the sequence.
///
/// # Safety
///
/// `append_descriptor` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_audio_read_processor_constructor(
    processor_ctor: &LentCppCell<cpp_class::CallbackType>,
    context: *mut c_void,
    append_descriptor: AppendDescriptor,
) -> bool {
    let vm = Vm::of_this_thread();
    let processor_ctor = CallbackFunction::from_lent(processor_ctor).callback_object();
    let result = read_processor_constructor(
        vm,
        processor_ctor,
        |name, default_value, min_value, max_value, automation_rate| {
            // SAFETY: Guaranteed by the caller, and the caller takes the reference that into_raw() gives up.
            unsafe {
                append_descriptor(
                    context,
                    name.into_raw(),
                    default_value,
                    min_value,
                    max_value,
                    automation_rate,
                );
            };
        },
    );
    completed_without_throwing(result)
}
