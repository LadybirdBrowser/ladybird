/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/WebAudio/AudioWorkletGlobalScope.h>
#include <LibWeb/WebAudio/AudioWorkletNode.h>

namespace Web::WebAudio {

extern "C" {
AudioWorkletGlobalScope* web_audio_processor_global_scope(HTML::EnvironmentSettingsObject*);
AudioWorkletNode* web_audio_processor_pending_node_reference(AudioWorkletGlobalScope*);
HTML::MessagePort* web_audio_processor_pending_transferred_port(AudioWorkletGlobalScope*);
HTML::EnvironmentSettingsObject* web_audio_processor_scope_settings_object(AudioWorkletGlobalScope*);
}

AudioWorkletGlobalScope* web_audio_processor_global_scope(HTML::EnvironmentSettingsObject* settings_object)
{
    return Bindings::impl_from<AudioWorkletGlobalScope>(&settings_object->global_object());
}

AudioWorkletNode* web_audio_processor_pending_node_reference(AudioWorkletGlobalScope* scope)
{
    auto const& pending_data = scope->pending_processor_construction_data();
    return pending_data.has_value() ? pending_data->node_reference.ptr() : nullptr;
}

HTML::MessagePort* web_audio_processor_pending_transferred_port(AudioWorkletGlobalScope* scope)
{
    return scope->pending_processor_construction_data()->transferred_port.ptr();
}

HTML::EnvironmentSettingsObject* web_audio_processor_scope_settings_object(AudioWorkletGlobalScope* scope)
{
    return &scope->settings_object();
}

}
