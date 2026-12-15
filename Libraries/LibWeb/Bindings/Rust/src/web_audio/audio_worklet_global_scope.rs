/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use ak::Utf16String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, GcRefCell, IteratorHint, PropertyKey, Realm,
    ThrowCompletionOr, Trace, Value, Vm, get_iterator, iterator_to_list, utf16_formatted,
};

use super::audio_param::AutomationRate;
use super::audio_worklet::AudioWorklet;
use super::audio_worklet_node::AudioWorkletNode;
use super::base_audio_context::BaseAudioContext;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::CppInterface;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::html::message_port::MessagePort;

unsafe extern "C" {
    fn web_audio_create_worklet_global_scope(outside_settings: *mut c_void) -> *mut c_void;
    /// Null if the global object is no AudioWorkletGlobalScope.
    fn web_audio_worklet_global_scope_state(settings_object: *mut c_void) -> *mut c_void;
    fn web_audio_worklet_global_scope_set_state(settings_object: *mut c_void, state: *mut c_void);
}

// https://webaudio.github.io/web-audio-api/#AudioWorkletGlobalScope
#[derive(Trace)]
pub(crate) struct AudioWorkletGlobalScope {
    settings_object: CppEnvironmentSettingsObject,
    worklet: Ref<AudioWorklet>,
    port: Ref<MessagePort>,

    // https://webaudio.github.io/web-audio-api/#node-name-to-processor-constructor-map
    node_name_to_processor_constructor_map: GcRefCell<HashMap<Utf16String, CallbackFunction>>,

    pending_processor_construction_data: Cell<Option<PendingProcessorConstructionData>>,

    #[gc(untraced)]
    current_frame: Cell<u64>,
    #[gc(untraced)]
    current_time: Cell<f64>,
    #[gc(untraced)]
    sample_rate: f32,
}

// https://webaudio.github.io/web-audio-api/#pending-processor-construction-data
#[derive(Clone, Copy, Trace)]
pub(super) struct PendingProcessorConstructionData {
    pub(super) node_reference: Ref<AudioWorkletNode>,
    pub(super) transferred_port: Ref<MessagePort>,
}

// https://webaudio.github.io/web-audio-api/#AudioParamDescriptor
#[derive(Clone)]
pub(super) struct AudioParamDescriptor {
    pub(super) name: Utf16String,
    pub(super) default_value: f32,
    pub(super) min_value: f32,
    pub(super) max_value: f32,
    pub(super) automation_rate: AutomationRate,
}

static AUDIO_WORKLET_GLOBAL_SCOPE_CLASS: EmbedderClass<AudioWorkletGlobalScope> =
    EmbedderClass::new("AudioWorkletGlobalScopeState");

impl EmbedderValue for AudioWorkletGlobalScope {
    const CLASS: &'static EmbedderClass<Self> = &AUDIO_WORKLET_GLOBAL_SCOPE_CLASS;
}

impl AudioWorkletGlobalScope {
    // https://html.spec.whatwg.org/multipage/worklets.html#create-a-worklet-global-scope
    pub(super) fn create(
        vm: &Vm,
        worklet: Ref<AudioWorklet>,
        outside_settings: &CppEnvironmentSettingsObject,
        sample_rate: f32,
    ) -> Gc<EmbedderCell<Self>> {
        // SAFETY: The outside settings are live, and LibWeb returns a live settings object.
        let settings_object = unsafe {
            CppEnvironmentSettingsObject::from_raw(web_audio_create_worklet_global_scope(outside_settings.as_ptr()))
        };

        let port = MessagePort::create(vm, settings_object.realm());
        MessagePort::entangle(vm, worklet.port_value(), port);
        MessagePort::enable(worklet.port_value(), vm);

        let state = AUDIO_WORKLET_GLOBAL_SCOPE_CLASS.allocate(vm, |_| Self {
            settings_object,
            worklet,
            port,
            node_name_to_processor_constructor_map: GcRefCell::new(HashMap::new()),
            pending_processor_construction_data: Cell::new(None),
            current_frame: Cell::new(0),
            current_time: Cell::new(0.0),
            sample_rate,
        });
        // SAFETY: The settings object, whose global object is an AudioWorkletGlobalScope, and the state are live.
        unsafe {
            web_audio_worklet_global_scope_set_state(state.settings_object.as_ptr(), state.as_ptr().cast());
        }
        state
    }

    pub(super) fn of_settings_object(settings_object: &CppEnvironmentSettingsObject) -> Option<Gc<EmbedderCell<Self>>> {
        // SAFETY: The settings object is live, and its global object holds a live cell of the class, or none.
        unsafe {
            NonNull::new(web_audio_worklet_global_scope_state(settings_object.as_ptr()).cast())
                .map(|state| Gc::from_non_null(state))
        }
    }

    fn of(this: &CppInterface) -> Gc<EmbedderCell<Self>> {
        Self::of_settings_object(&relevant_settings_object(this.wrapper()))
            .expect("an AudioWorkletGlobalScope has state before script runs in it")
    }

    pub(crate) fn settings_object(&self) -> &CppEnvironmentSettingsObject {
        &self.settings_object
    }

    pub(super) fn realm(&self) -> Gc<Realm> {
        self.settings_object.realm()
    }

    pub(super) fn processor_constructor(&self, name: &Utf16String) -> Option<CallbackFunction> {
        self.node_name_to_processor_constructor_map.borrow().get(name).cloned()
    }

    pub(super) fn pending_processor_construction_data(&self) -> Option<PendingProcessorConstructionData> {
        self.pending_processor_construction_data.get()
    }

    pub(super) fn set_pending_processor_construction_data(&self, data: Option<PendingProcessorConstructionData>) {
        self.pending_processor_construction_data.set(data);
    }

    #[allow(clippy::cast_precision_loss, reason = "the current time is a double")]
    pub(super) fn set_current_frame(&self, current_frame: u64) {
        self.current_frame.set(current_frame);
        self.current_time
            .set(current_frame as f64 / f64::from(self.sample_rate));
    }
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-registerprocessor
pub(crate) fn register_processor(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    name: Utf16String,
    processor_ctor: CallbackFunction,
) -> WebIdlResult<()> {
    let vm = cx.vm();
    let scope = AudioWorkletGlobalScope::of(this);

    // 1. If name is an empty string, throw a NotSupportedError.
    if name.is_empty() {
        return Err(Exception::Dom(
            "NotSupportedError",
            Utf16String::from_ascii(b"registerProcessor name must not be empty"),
        ));
    }

    // 2. If name already exists as a key in the node name to processor constructor map, throw a NotSupportedError.
    if scope
        .node_name_to_processor_constructor_map
        .borrow()
        .contains_key(&name)
    {
        return Err(Exception::Dom(
            "NotSupportedError",
            utf16_formatted("A processor named '{}' is already registered", &[&name]),
        ));
    }

    // 3. If the result of IsConstructor(argument=processorCtor) is false, throw a TypeError.
    let processor_ctor_object = processor_ctor.callback_object();
    if !Value::from_object(processor_ctor_object).is_constructor() {
        return Err(vm
            .throw_completion::<()>(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&"processorCtor"])
            .unwrap_err()
            .into());
    }

    // 4. Let prototype be the result of Get(O=processorCtor, P="prototype").
    let prototype = processor_ctor_object.get(vm, &PropertyKey::from_utf8("prototype"))?;

    // 5. If the result of Type(argument=prototype) is not Object, throw a TypeError.
    if !prototype.is_object() {
        return Err(vm
            .throw_completion::<()>(
                ErrorKind::TypeError,
                ErrorType::NotAnObject,
                &[&"processorCtor.prototype"],
            )
            .unwrap_err()
            .into());
    }

    // 6. Let parameterDescriptorsValue be the result of Get(O=processorCtor, P="parameterDescriptors").
    let parameter_descriptors_value = processor_ctor_object.get(vm, &PropertyKey::from_utf8("parameterDescriptors"))?;

    // 7. If parameterDescriptorsValue is not undefined, execute the following steps:
    let mut parameter_descriptor_sequence = Vec::new();
    if !parameter_descriptors_value.is_undefined() {
        // 1. Let parameterDescriptorSequence be the result of the conversion from parameterDescriptorsValue to an IDL
        //    value of type sequence<AudioParamDescriptor>.
        let iterator = get_iterator(vm, parameter_descriptors_value, IteratorHint::Sync)?;
        let values = iterator_to_list(vm, &iterator)?;
        for index in 0..values.len() {
            let Some(value) = values.get(index) else {
                continue;
            };
            parameter_descriptor_sequence.push(convert_parameter_descriptor(vm, value)?);
        }

        // 2. Let paramNames be an empty Array.
        let mut param_names = HashSet::new();

        // 3. For each descriptor of parameterDescriptorSequence:
        for descriptor in &parameter_descriptor_sequence {
            // 1. Let paramName be the value of the member name in descriptor. Throw a NotSupportedError if paramNames
            //    already contains paramName value.
            // 2. Append paramName to the paramNames array.
            if !param_names.insert(&descriptor.name) {
                return Err(Exception::Dom(
                    "NotSupportedError",
                    utf16_formatted("Duplicate parameter descriptor name '{}'", &[&descriptor.name]),
                ));
            }

            // 3. Let defaultValue be the value of the member defaultValue in descriptor.
            // 4. Let minValue be the value of the member minValue in descriptor.
            // 5. Let maxValue be the value of the member maxValue in descriptor.
            // 6. If the expresstion minValue <= defaultValue <= maxValue is false, throw an InvalidStateError.
            if !(descriptor.min_value..=descriptor.max_value).contains(&descriptor.default_value) {
                return Err(Exception::Dom(
                    "InvalidStateError",
                    utf16_formatted(
                        "Parameter '{}' defaultValue is outside [minValue, maxValue]",
                        &[&descriptor.name],
                    ),
                ));
            }
        }
    }

    // 8. Append the key-value pair name → processorCtor to node name to processor constructor map of the associated
    //    AudioWorkletGlobalScope.
    scope
        .node_name_to_processor_constructor_map
        .borrow_mut(vm)
        .insert(name.clone(), processor_ctor);

    // 9. queue a media element task to append the key-value pair name → parameterDescriptorSequence to the node name to
    //    parameter descriptor map of the associated BaseAudioContext.
    // AD-HOC: The worklet global scope runs on the control thread, so this appends the pair directly.
    scope
        .worklet
        .append_parameter_descriptors(name, parameter_descriptor_sequence);

    Ok(())
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-currentframe
pub(crate) fn current_frame(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
    Ok(AudioWorkletGlobalScope::of(this).current_frame.get())
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-currenttime
pub(crate) fn current_time(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(AudioWorkletGlobalScope::of(this).current_time.get())
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-samplerate
pub(crate) fn sample_rate(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    Ok(AudioWorkletGlobalScope::of(this).sample_rate)
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-renderquantumsize
pub(crate) fn render_quantum_size(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(BaseAudioContext::RENDER_QUANTUM_SIZE)
}

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-port
pub(crate) fn port(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MessagePort>> {
    Ok(AudioWorkletGlobalScope::of(this).port)
}

// https://webidl.spec.whatwg.org/#js-dictionary
fn convert_parameter_descriptor(vm: &Vm, value: Value) -> ThrowCompletionOr<AudioParamDescriptor> {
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

    Ok(AudioParamDescriptor {
        name,
        default_value,
        min_value,
        max_value,
        automation_rate,
    })
}
