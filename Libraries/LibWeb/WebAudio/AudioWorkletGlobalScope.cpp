/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WorkletEnvironmentSettingsObject.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebAudio/AudioWorkletGlobalScope.h>

namespace Web::WebAudio {

extern "C" {

// Declared in Bindings/Rust/src/web_audio/audio_worklet_global_scope.rs.
HTML::EnvironmentSettingsObject* web_audio_create_worklet_global_scope(HTML::EnvironmentSettingsObject*);
GC::ForeignCell* web_audio_worklet_global_scope_state(HTML::EnvironmentSettingsObject*);
void web_audio_worklet_global_scope_set_state(HTML::EnvironmentSettingsObject*, GC::ForeignCell*);
}

GC_DEFINE_ALLOCATOR(AudioWorkletGlobalScope);

GC::Ref<AudioWorkletGlobalScope> AudioWorkletGlobalScope::create()
{
    return GC::Heap::the().allocate<AudioWorkletGlobalScope>();
}

AudioWorkletGlobalScope::AudioWorkletGlobalScope() = default;

AudioWorkletGlobalScope::~AudioWorkletGlobalScope() = default;

void AudioWorkletGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_state);
}

// https://webaudio.github.io/web-audio-api/#AudioWorkletGlobalScope
HTML::EnvironmentSettingsObject* web_audio_create_worklet_global_scope(HTML::EnvironmentSettingsObject* outside_settings)
{
    VERIFY(outside_settings->responsible_document());
    auto page = GC::Ref { outside_settings->responsible_document()->page() };

    // 1. Let realmExecutionContext be the result of creating a new realm given agent and the following
    //    customizations: For the global object, create a new AudioWorkletGlobalScope object.
    // AD-HOC: The spec gives each worklet its own agent (and event loop). Ladybird currently has one JS
    //         agent per process, so the worklet realm lives in the window's agent and shares its event
    //         loop. Realm-level isolation (global object, settings object, module map, intrinsics) is
    //         preserved. Revisit when LibGC supports per-agent heaps on separate threads.
    auto scope = AudioWorkletGlobalScope::create();
    auto realm_execution_context = Bindings::create_a_new_javascript_realm(outside_settings->agent_cluster_cross_origin_isolation_mode(), scope);

    // 2. Set up a worklet environment settings object given realmExecutionContext and outsideSettings.
    auto inside_settings = HTML::WorkletEnvironmentSettingsObject::setup(page, move(realm_execution_context), *scope, *outside_settings);

    // Bindings initialization requires the realm's [[HostDefined]] slot.
    scope->initialize_web_interfaces_impl();

    return inside_settings.ptr();
}

GC::ForeignCell* web_audio_worklet_global_scope_state(HTML::EnvironmentSettingsObject* settings_object)
{
    auto* scope = as_if<AudioWorkletGlobalScope>(settings_object->global_object_impl());
    return scope ? scope->state().ptr() : nullptr;
}

void web_audio_worklet_global_scope_set_state(HTML::EnvironmentSettingsObject* settings_object, GC::ForeignCell* state)
{
    as<AudioWorkletGlobalScope>(settings_object->global_object_impl()).set_state(*state);
}

}
