/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/WebAudio/AudioWorklet.h>
#include <LibWeb/WebAudio/AudioWorkletGlobalScope.h>
#include <LibWeb/WebAudio/AudioWorkletNode.h>
#include <LibWeb/WebAudio/RustFFI.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::WebAudio {

GC_DEFINE_ALLOCATOR(AudioWorkletGlobalScope);

GC::Ref<AudioWorkletGlobalScope> AudioWorkletGlobalScope::create(GC::Ref<AudioWorklet> worklet, float sample_rate)
{
    return GC::Heap::the().allocate<AudioWorkletGlobalScope>(worklet, sample_rate);
}

AudioWorkletGlobalScope::AudioWorkletGlobalScope(GC::Ref<AudioWorklet> worklet, float sample_rate)
    : m_worklet(worklet)
    , m_sample_rate(sample_rate)
{
}

AudioWorkletGlobalScope::~AudioWorkletGlobalScope() = default;

// Steps 3 to 6.1 of registerProcessor(), which the Rust bindings run, in
// Libraries/LibWeb/Bindings/Rust/src/web_audio/audio_worklet_global_scope.rs.
extern "C" bool web_audio_read_processor_constructor(WebIDL::CallbackType& processor_ctor, Vector<AudioParamDescriptor>* descriptors, void (*append_descriptor)(Vector<AudioParamDescriptor>*, FlatPtr name, float default_value, float min_value, float max_value, RustFFI::AutomationRate));

// https://webaudio.github.io/web-audio-api/#dom-audioworkletglobalscope-registerprocessor
WebIDL::ExceptionOr<void> AudioWorkletGlobalScope::register_processor(Utf16String name, GC::Ref<WebIDL::CallbackType> processor_ctor)
{
    // 1. If name is an empty string, throw a NotSupportedError.
    if (name.is_empty())
        return WebIDL::NotSupportedError::create("registerProcessor name must not be empty"_utf16);

    // 2. If name already exists as a key in the node name to processor constructor map, throw a NotSupportedError.
    if (m_processor_definitions.contains(name))
        return WebIDL::NotSupportedError::create(Utf16String::formatted("A processor named '{}' is already registered", name));

    // 3. If the result of IsConstructor(argument=processorCtor) is false, throw a TypeError.
    // 4. Let prototype be the result of Get(O=processorCtor, P="prototype"). If prototype is not an Object, throw a TypeError.
    // 5. Let parameterDescriptorsValue be the result of Get(O=processorCtor, P="parameterDescriptors").
    // 6. If parameterDescriptorsValue is not undefined:
    //     6.1. Let parameterDescriptorSequence be the result of the conversion from parameterDescriptorsValue
    //          to an IDL value of type sequence<AudioParamDescriptor>.
    Vector<AudioParamDescriptor> descriptors;
    bool completed_normally = web_audio_read_processor_constructor(processor_ctor, &descriptors, [](Vector<AudioParamDescriptor>* descriptors, FlatPtr name, float default_value, float min_value, float max_value, RustFFI::AutomationRate automation_rate) {
        descriptors->append({
            .automation_rate = static_cast<Bindings::AutomationRate>(automation_rate),
            .default_value = default_value,
            .max_value = max_value,
            .min_value = min_value,
            .name = Utf16String::adopt_raw(name),
        });
    });
    if (!completed_normally)
        return WebIDL::PendingJavaScriptException {};

    // 6.2/6.3. Let paramNames be an empty Vector; for each descriptor: if paramNames contains its name,
    //          throw a NotSupportedError; validate that defaultValue is within [minValue, maxValue],
    //          else throw an InvalidStateError.
    HashTable<Utf16String> parameter_names;
    for (auto const& descriptor : descriptors) {
        if (parameter_names.contains(descriptor.name))
            return WebIDL::NotSupportedError::create(Utf16String::formatted("Duplicate parameter descriptor name '{}'", descriptor.name));
        parameter_names.set(descriptor.name);

        if (!(descriptor.min_value <= descriptor.default_value && descriptor.default_value <= descriptor.max_value))
            return WebIDL::InvalidStateError::create(Utf16String::formatted("Parameter '{}' defaultValue is outside [minValue, maxValue]", descriptor.name));
    }

    // 7. Append the key-value pair name → processorCtor to the node name to processor constructor map of
    //    the associated AudioWorkletGlobalScope.
    m_processor_definitions.set(name, ProcessorDefinition { processor_ctor, descriptors });

    // 8. Queue a media element task to append the key-value pair name → parameterDescriptorSequence to the
    //    node name to parameter descriptor map of the associated BaseAudioContext.
    // NOTE: The spec ships the descriptors to the control thread via a control message. Our worklet global
    //       scope runs on the control thread, so this collapses to a direct call.
    m_worklet->add_synced_definition({ name, move(descriptors) });

    return {};
}

AudioWorkletGlobalScope::ProcessorDefinition const* AudioWorkletGlobalScope::find_definition(Utf16String const& name) const
{
    auto it = m_processor_definitions.find(name);
    if (it == m_processor_definitions.end())
        return nullptr;
    return &it->value;
}

void AudioWorkletGlobalScope::set_pending_processor_construction_data(PendingProcessorConstructionData data)
{
    m_pending_processor_construction_data = move(data);
}

void AudioWorkletGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_worklet);
    visitor.visit(m_port);
    for (auto& definition : m_processor_definitions)
        visitor.visit(definition.value.constructor);
    if (m_pending_processor_construction_data.has_value()) {
        visitor.visit(m_pending_processor_construction_data->node_reference);
        visitor.visit(m_pending_processor_construction_data->transferred_port);
    }
}

}
