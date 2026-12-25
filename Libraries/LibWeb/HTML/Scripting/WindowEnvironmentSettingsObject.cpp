/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Window.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicy.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

// Defined in Bindings/Rust/src/html/environments.rs.
extern "C" void web_html_initialize_window_web_interfaces(GC::Cell& realm_execution_context);

GC_DEFINE_ALLOCATOR(WindowEnvironmentSettingsObject);

WindowEnvironmentSettingsObject::WindowEnvironmentSettingsObject(Window& window, GC::Ref<GC::Cell> execution_context, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode)
    : EnvironmentSettingsObject(execution_context, window, DOM::RustFFI::rust_html_create_window_environment_settings_object_state(), agent_cluster_id, agent_cluster_cross_origin_isolation_mode)
{
    window.set_environment_settings_object({}, *this);
}

WindowEnvironmentSettingsObject::~WindowEnvironmentSettingsObject() = default;

Window& WindowEnvironmentSettingsObject::window() const
{
    return as<Window>(*m_core.global_scope);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-window-environment-settings-object
void WindowEnvironmentSettingsObject::setup(Page& page, URL::URL const& creation_url, GC::Ref<GC::Cell> execution_context, URL::URL const& top_level_creation_url, URL::Origin const& top_level_origin, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode, Optional<EnvironmentId> environment_id)
{
    // 1. Let realm be the value of execution context's Realm component.
    // 2. Let window be realm's global object.
    auto* window = as_if<Window>(Bindings::global_of_realm_execution_context(execution_context));
    VERIFY(window);

    // 3. Let settings object be a new environment settings object whose algorithms are defined as follows:
    // NB: See Bindings/Rust/src/html/window_environment_settings_object.rs and the functions defined for this class.
    auto settings_object = GC::Heap::the().allocate<WindowEnvironmentSettingsObject>(*window, execution_context, agent_cluster_id, agent_cluster_cross_origin_isolation_mode);

    // 4. If reservedEnvironment is non-null, then:
    //    1. Set settings object's id to reservedEnvironment's id, target browsing context to reservedEnvironment's
    //       target browsing context, and active service worker to reservedEnvironment's active service worker.
    //    2. Set reservedEnvironment's id to the empty string.
    // NB: The Hub sends the reserved environment's ID, and the document's initialization sets the active service worker.
    //     Nothing reads the target browsing context of a settings object.
    // 5. Otherwise, set settings object's id to a new unique opaque string, settings object's target browsing context
    //    to null, and settings object's active service worker to null.
    // NB: The Hub can also assign an ID without reserving the environment.
    settings_object->set_id(environment_id.has_value() ? environment_id.release_value() : EnvironmentId::generate());

    // 6. Set settings object's creation URL to creationURL,
    //    settings object's top-level creation URL to topLevelCreationURL,
    //    and settings object's top-level origin to topLevelOrigin.
    settings_object->set_creation_url(creation_url);
    settings_object->set_top_level_creation_url(top_level_creation_url);
    settings_object->set_top_level_origin(top_level_origin);

    // 7. Set realm's [[HostDefined]] field to settings object.
    // Non-Standard: We store the ESO in a custom HostDefined object
    Bindings::set_host_defined_of_new_realm(execution_context, *Bindings::create_principal_host_defined(settings_object, page));

    // Non-Standard: We cannot fully initialize window object until *after* the we set up
    //    the realm's [[HostDefined]] internal slot as the internal slot contains the web platform intrinsics
    web_html_initialize_window_web_interfaces(execution_context);
}

// https://html.spec.whatwg.org/multipage/window-object.html#script-settings-for-window-objects:responsible-document
GC::Ptr<DOM::Document> WindowEnvironmentSettingsObject::responsible_document()
{
    // Return window's associated Document.
    return window().associated_document_if_any();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-origin
URL::Origin WindowEnvironmentSettingsObject::origin() const
{
    // Return the origin of window's associated Document.
    // NB: The origin of a Document is in C++, so this does not ask the Rust bindings, which would only ask it back.
    return window().associated_document().origin();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-policy-container
NonnullRefPtr<PolicyContainer> WindowEnvironmentSettingsObject::policy_container() const
{
    // Return the policy container of window's associated Document.
    return window().associated_document().policy_container();
}

}
