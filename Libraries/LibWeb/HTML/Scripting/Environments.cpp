/*
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/FetchRecord.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/MixedContent/SettingsObject.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

// NB: The Rust bindings implement calling scripts and the entry and incumbent concepts, in
//     Libraries/LibWeb/Bindings/Rust/src/html/environments.rs.
extern "C" {
void web_html_prepare_to_run_script(EnvironmentSettingsObject&);
void web_html_clean_up_after_running_script(EnvironmentSettingsObject&);
void web_html_prepare_to_run_a_callback(EnvironmentSettingsObject&);
void web_html_clean_up_after_running_a_callback(EnvironmentSettingsObject&);
void* web_html_incumbent_settings_object();
void* web_html_entry_settings_object();
void* web_html_current_settings_object();
void web_html_environment_settings_object_api_base_url(EnvironmentSettingsObject const&, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_html_environment_settings_object_origin(EnvironmentSettingsObject const&, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
bool web_html_environment_settings_object_has_cross_site_ancestor(EnvironmentSettingsObject const&);
bool web_html_environment_settings_object_cross_origin_isolated_capability(EnvironmentSettingsObject const&);
double web_html_environment_settings_object_time_origin(EnvironmentSettingsObject const&);
bool web_html_is_secure_context(EnvironmentSettingsObject const&);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/environments.rs.
bool web_html_is_scripting_disabled(EnvironmentSettingsObject&);
bool web_html_is_secure_context_given_top_level(URL::FFI::RustUrl const& top_level_creation_url, URL::FFI::FfiOrigin const* top_level_origin);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/browsing_context.rs.
void web_html_environment_settings_object_copy_active_service_worker(EnvironmentSettingsObject&, EnvironmentSettingsObject const& source);
}

static EnvironmentSettingsObjectAddress allocate_an_address()
{
    static Atomic<u64> s_next_address { 1 };
    return EnvironmentSettingsObjectAddress { s_next_address.fetch_add(1) };
}

EnvironmentSettingsObject::EnvironmentSettingsObject(GC::Ref<Page> page, GC::Ref<GC::Cell> realm_execution_context, GC::Ref<DOM::EventTarget> global_scope, DOM::RustFFI::EnvironmentSettingsObjectState* state, Optional<u64> agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode)
    : m_core {
        .realm_execution_context = reinterpret_cast<GC::ForeignCell&>(*realm_execution_context),
        .global_scope = global_scope,
        .state = state,
        .agent_cluster_id = agent_cluster_id.value_or(0),
        .has_agent_cluster_id = agent_cluster_id.has_value(),
        .agent_cluster_cross_origin_isolation_mode = agent_cluster_cross_origin_isolation_mode,
        .agent_cluster_is_origin_keyed = true,
        .execution_ready = false,
        .discarded = false,
    }
    , m_address(allocate_an_address())
    , m_page(page)
    , m_keepalive_quota_accountant(Fetch::Infrastructure::KeepaliveQuotaAccountant::create())
{
    // NB: Rust reads a settings object as the EnvironmentSettingsObjectPrefix it starts with.
    static_assert(offsetof(EnvironmentSettingsObject, m_core) == offsetof(DOM::RustFFI::EnvironmentSettingsObjectPrefix, core));
    static_assert(offsetof(EnvironmentSettingsObject, m_core) >= sizeof(GC::Cell));

    // Register with the responsible event loop so we can perform step 4 of "perform a microtask checkpoint".
    responsible_event_loop().register_environment_settings_object({}, *this);
}

EnvironmentSettingsObject::~EnvironmentSettingsObject() = default;

void EnvironmentSettingsObject::finalize()
{
    responsible_event_loop().unregister_environment_settings_object({}, *this);
    Base::finalize();
    DOM::RustFFI::rust_html_destroy_environment_settings_object_core(&m_core);
}

void EnvironmentSettingsObject::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
    visitor.visit(m_responsible_event_loop);
    DOM::RustFFI::rust_html_trace_environment_settings_object(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
    visitor.visit(m_owned_worker_agents);

    // Keep the fetch records of the fetches that are still under way, since aborting the document or terminating its
    // fetch group has to reach them. A record whose fetch is over is left to the collector, and leaves the group as
    // it's finalized.
    for (auto& fetch_record : m_fetch_group) {
        auto controller = fetch_record.fetch_controller();
        if (fetch_record.request().done())
            continue;
        if (controller && !controller->control_block().is_ongoing())
            continue;
        // NB: The request is only done once the body of the response is read to its end, which script may never do.
        if (controller && controller->has_nothing_to_stop())
            continue;
        visitor.visit(fetch_record);
    }
}

void EnvironmentSettingsObject::discard_environment()
{
    // https://w3c.github.io/ServiceWorker/#ref-for-environment-discarding-steps
    // Each service worker client has the following environment discarding steps:

    // 1. Set client’s discarded flag.
    m_core.discarded = true;
}

EnvironmentId EnvironmentSettingsObject::id() const
{
    EnvironmentId id;
    DOM::RustFFI::rust_html_environment_settings_object_id(&m_core, &id, [](void* id, ReadonlyBytes bytes) {
        *static_cast<EnvironmentId*>(id) = EnvironmentId::from_string(String::from_utf8_without_validation(bytes));
    });
    return id;
}

void EnvironmentSettingsObject::set_id(EnvironmentId const& id)
{
    DOM::RustFFI::rust_html_environment_settings_object_set_id(&m_core, id.to_string().bytes());
}

URL::URL EnvironmentSettingsObject::creation_url() const
{
    URL::URL url;
    DOM::RustFFI::rust_html_environment_settings_object_creation_url(&m_core, &url, URL::URL::set_from_rust_callback);
    return url;
}

void EnvironmentSettingsObject::set_creation_url(URL::URL const& url)
{
    auto rust_url = url.to_rust();
    DOM::RustFFI::rust_html_environment_settings_object_set_creation_url(&m_core, &rust_url);
}

Optional<URL::URL> EnvironmentSettingsObject::top_level_creation_url() const
{
    Optional<URL::URL> url;
    DOM::RustFFI::rust_html_environment_settings_object_top_level_creation_url(&m_core, &url, [](void* url, URL::FFI::RustUrl const* rust_url) {
        auto& optional_url = *static_cast<Optional<URL::URL>*>(url);
        optional_url = URL::URL {};
        optional_url->set_from_rust(*rust_url);
    });
    return url;
}

void EnvironmentSettingsObject::set_top_level_creation_url(Optional<URL::URL> const& url)
{
    if (!url.has_value()) {
        DOM::RustFFI::rust_html_environment_settings_object_set_top_level_creation_url(&m_core, nullptr);
        return;
    }
    auto rust_url = url->to_rust();
    DOM::RustFFI::rust_html_environment_settings_object_set_top_level_creation_url(&m_core, &rust_url);
}

static void set_optional_origin(void* optional_origin, URL::FFI::FfiOrigin const* origin)
{
    *static_cast<Optional<URL::Origin>*>(optional_origin) = URL::RustIntegration::origin_from_ffi(*origin);
}

Optional<URL::Origin> EnvironmentSettingsObject::top_level_origin() const
{
    Optional<URL::Origin> origin;
    DOM::RustFFI::rust_html_environment_settings_object_top_level_origin(&m_core, &origin, set_optional_origin);
    return origin;
}

void EnvironmentSettingsObject::set_top_level_origin(Optional<URL::Origin> const& origin)
{
    if (!origin.has_value()) {
        DOM::RustFFI::rust_html_environment_settings_object_set_top_level_origin(&m_core, nullptr);
        return;
    }
    URL::RustIntegration::lend_origin_to_ffi(*origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        DOM::RustFFI::rust_html_environment_settings_object_set_top_level_origin(&m_core, &ffi_origin);
    });
}

URL::URL EnvironmentSettingsObject::api_base_url() const
{
    URL::URL url;
    web_html_environment_settings_object_api_base_url(*this, &url, URL::URL::set_from_rust_callback);
    return url;
}

URL::Origin EnvironmentSettingsObject::origin() const
{
    Optional<URL::Origin> origin;
    web_html_environment_settings_object_origin(*this, &origin, set_optional_origin);
    return origin.release_value();
}

bool EnvironmentSettingsObject::has_cross_site_ancestor() const
{
    return web_html_environment_settings_object_has_cross_site_ancestor(*this);
}

CanUseCrossOriginIsolatedAPIs EnvironmentSettingsObject::cross_origin_isolated_capability() const
{
    return web_html_environment_settings_object_cross_origin_isolated_capability(*this) ? CanUseCrossOriginIsolatedAPIs::Yes : CanUseCrossOriginIsolatedAPIs::No;
}

double EnvironmentSettingsObject::time_origin() const
{
    return web_html_environment_settings_object_time_origin(*this);
}

void EnvironmentSettingsObject::add_owned_worker_agent(WorkerAgentParent& worker_agent)
{
    m_owned_worker_agents.append(worker_agent);
}

void EnvironmentSettingsObject::remove_owned_worker_agent(WorkerAgentParent& worker_agent)
{
    m_owned_worker_agents.remove_first_matching([&](auto& agent) {
        return agent.ptr() == &worker_agent;
    });
}

void EnvironmentSettingsObject::release_owned_worker_agents()
{
    GC::RootVector owned_worker_agents { move(m_owned_worker_agents) };
    for (auto& worker_agent : owned_worker_agents)
        worker_agent->terminate();
}

Page& EnvironmentSettingsObject::page()
{
    return *m_page;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-global
Bindings::Wrappable& EnvironmentSettingsObject::global_object_impl()
{
    // An environment settings object's Realm then has a [[GlobalObject]] field, which contains the environment settings object's global object.
    // NB: The core keeps what that object wraps.
    return *m_core.global_scope;
}

Bindings::Wrappable const& EnvironmentSettingsObject::global_object_impl() const
{
    return const_cast<EnvironmentSettingsObject&>(*this).global_object_impl();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#responsible-event-loop
EventLoop& EnvironmentSettingsObject::responsible_event_loop()
{
    // An environment settings object's responsible event loop is its global object's relevant agent's event loop.
    // This is here in case the realm that is holding onto this ESO is destroyed before the ESO is. The responsible event loop pointer is needed in the ESO destructor to deregister from the event loop.
    // FIXME: Figure out why the realm can be destroyed before the ESO, as the realm is holding onto this with an OwnPtr, but the heap block deallocator calls the ESO destructor directly instead of through the realm destructor.
    if (m_responsible_event_loop)
        return *m_responsible_event_loop;

    m_responsible_event_loop = relevant_agent(*this).event_loop;
    return *m_responsible_event_loop;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#check-if-we-can-run-script
// NB: The script bypasses disabled scripting if it is of a wrapper world other than the main one.
// INTEROP: The sandboxing of a page without "allow-scripts" and its settings that disable scripting do not stop script
//          of another world, such as the content script of an extension, as they do not stop it being injected.
RunScriptDecision can_run_script(EnvironmentSettingsObject const& settings, BypassDisabledScripting bypass_disabled_scripting)
{
    // 1. If the global object specified by settings is a Window object whose Document object is not fully active,
    //     then return "do not run".
    if (auto const* window = as_if<Window>(settings.global_object_impl())) {
        if (!window->associated_document().is_fully_active())
            return RunScriptDecision::DoNotRun;
    }

    // 2. If scripting is disabled for settings, then return "do not run".
    if (is_scripting_disabled(settings) && bypass_disabled_scripting == BypassDisabledScripting::No)
        return RunScriptDecision::DoNotRun;

    // 3. Return "run".
    return RunScriptDecision::Run;
}

void prepare_to_run_script(EnvironmentSettingsObject& settings)
{
    web_html_prepare_to_run_script(settings);
}

void clean_up_after_running_script(EnvironmentSettingsObject const& settings)
{
    web_html_clean_up_after_running_script(const_cast<EnvironmentSettingsObject&>(settings));
}

void prepare_to_run_callback(EnvironmentSettingsObject& settings)
{
    web_html_prepare_to_run_a_callback(settings);
}

void clean_up_after_running_callback(EnvironmentSettingsObject const& settings)
{
    web_html_clean_up_after_running_a_callback(const_cast<EnvironmentSettingsObject&>(settings));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-script
bool is_scripting_enabled(EnvironmentSettingsObject const& settings)
{
    // Scripting is enabled for an environment settings object settings when all of the following conditions are true:
    // The user agent supports scripting.
    // NOTE: This is always true in LibWeb :^)

    // FIXME: Do the right thing for workers.
    auto const* window = as_if<Window>(settings.global_object_impl());
    if (!window)
        return true;

    // The user has not disabled scripting for realm at this time. (User agents may provide users with the option to disable scripting globally, or in a finer-grained manner, e.g., on a per-origin basis, down to the level of individual realms.)
    auto const& document = window->associated_document();

    // NB: WebUI pages are internal pages requiring javascript, so we do not consider user configuration for these.
    if (!document.page().is_scripting_enabled() && !URL::is_webui_url(document.url()))
        return false;

    // Either settings's global object is not a Window object, or settings's global object's associated Document's active sandboxing flag set does not have its sandboxed scripts browsing context flag set.
    if (has_flag(document.active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedScripts))
        return false;

    return true;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-noscript
bool is_scripting_disabled(EnvironmentSettingsObject const& settings)
{
    // Scripting is disabled for an environment settings object when scripting is not enabled for it, i.e., when any of the above conditions are false.
    return !is_scripting_enabled(settings);
}

bool web_html_is_scripting_disabled(EnvironmentSettingsObject& settings)
{
    return is_scripting_disabled(settings);
}

GC::Ptr<EnvironmentSettingsObject> environment_settings_object_at(EnvironmentSettingsObjectAddress address)
{
    return current_event_loop().environment_settings_object_at(address);
}

GC::Ptr<EnvironmentSettingsObject> environment_settings_object_with_id(EnvironmentId const& id)
{
    return current_event_loop().environment_settings_object_with_id(id);
}

EnvironmentSettingsObject& incumbent_settings_object()
{
    return *static_cast<EnvironmentSettingsObject*>(web_html_incumbent_settings_object());
}

Window& incumbent_window()
{
    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-incumbent-global
    // Similarly, the incumbent global object is the global object of the incumbent settings object.
    auto* window = as_if<Window>(incumbent_settings_object().global_object_impl());
    VERIFY(window);
    return *window;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#current-settings-object
EnvironmentSettingsObject& current_settings_object()
{
    return *static_cast<EnvironmentSettingsObject*>(web_html_current_settings_object());
}

EnvironmentSettingsObject& relevant_settings_object(Window const& window)
{
    return const_cast<Window&>(window).relevant_settings_object();
}

EnvironmentSettingsObject& relevant_settings_object(WorkerGlobalScope const& worker_global_scope)
{
    return relevant_settings_object_of_global_scope(worker_global_scope);
}

EnvironmentSettingsObject& relevant_settings_object_of_global_scope(DOM::EventTarget const& global_scope)
{
    VERIFY(is<Window>(global_scope) || is<WorkerGlobalScope>(global_scope));
    // NB: The relevant realm of a global is the realm of its wrapper in the main world.
    return *static_cast<EnvironmentSettingsObject*>(Bindings::web_bindings_main_world_wrapper_settings_object(&global_scope));
}

EnvironmentSettingsObject& relevant_settings_object(DOM::Node const& node)
{
    // Then, the relevant settings object for a platform object o is the environment settings object of the relevant Realm for o.
    return const_cast<DOM::Document&>(node.document()).relevant_settings_object();
}

Window& relevant_window(DOM::Node const& node)
{
    // NB: The relevant global object of a node is the relevant global object of its node document.
    return as<Window>(*node.document().relevant_global_event_target());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#entry-settings-object
EnvironmentSettingsObject& entry_settings_object()
{
    return *static_cast<EnvironmentSettingsObject*>(web_html_entry_settings_object());
}

bool is_secure_context(EnvironmentSettingsObject const& environment)
{
    return web_html_is_secure_context(environment);
}

void web_html_environment_settings_object_copy_active_service_worker(EnvironmentSettingsObject& settings_object, EnvironmentSettingsObject const& source)
{
    settings_object.active_service_worker = source.active_service_worker;
}

// NB: LibWebCommon runs these steps, which the Hub process also needs.
bool web_html_is_secure_context_given_top_level(URL::FFI::RustUrl const& top_level_creation_url, URL::FFI::FfiOrigin const* top_level_origin)
{
    URL::URL url;
    url.set_from_rust(top_level_creation_url);
    return is_secure_context(url, top_level_origin ? URL::RustIntegration::origin_from_ffi(*top_level_origin) : Optional<URL::Origin> {});
}

// https://html.spec.whatwg.org/multipage/webappapis.html#non-secure-context
bool is_non_secure_context(EnvironmentSettingsObject const& environment)
{
    // An environment is a non-secure context if it is not a secure context.
    return !is_secure_context(environment);
}

SerializedEnvironment EnvironmentSettingsObject::serialized_environment() const
{
    return SerializedEnvironment {
        .creation_url = creation_url(),
        .top_level_creation_url = top_level_creation_url(),
        .top_level_origin = top_level_origin(),
    };
}

SerializedEnvironmentSettingsObject EnvironmentSettingsObject::serialize()
{
    auto serialized_global = [this]() -> SerializedGlobal {
        bool relevant_settings_object_is_secure_context = is_secure_context(*this);
        auto relevant_settings_object_policy_container = policy_container()->serialize();
        auto& global = global_object_impl();
        if (auto const* window = as_if<Window>(global)) {
            auto navigable = window->navigable();
            return SerializedWindow {
                .associated_document {
                    .url = window->associated_document().url(),
                    .fallback_base_url = window->associated_document().fallback_base_url(),
                    .site_for_cookies = window->associated_document().site_for_cookies(),
                    .relevant_settings_object_is_secure_context = relevant_settings_object_is_secure_context,
                    .relevant_settings_object_policy_container = move(relevant_settings_object_policy_container),
                },
                .navigable_is_top_level = navigable && navigable->is_top_level_traversable(),
            };
        }
        auto const* worker_global_scope = as_if<WorkerGlobalScope>(global);
        VERIFY(worker_global_scope);
        auto const* dedicated_worker_global_scope = as_if<DedicatedWorkerGlobalScope>(worker_global_scope);
        auto supported_animation_frame_provider = dedicated_worker_global_scope && dedicated_worker_global_scope->is_supported();
        return SerializedWorkerGlobalScope {
            .site_for_cookies = worker_global_scope->site_for_cookies(),
            .relevant_settings_object_is_secure_context = relevant_settings_object_is_secure_context,
            .relevant_settings_object_policy_container = move(relevant_settings_object_policy_container),
            .is_supported_animation_frame_provider = supported_animation_frame_provider,
        };
    }();

    return SerializedEnvironmentSettingsObject {
        .id = id(),
        .environment = serialized_environment(),
        .api_base_url = api_base_url(),
        .origin = origin(),
        .has_cross_site_ancestor = has_cross_site_ancestor(),
        .is_part_of_the_browser = Fetch::Fetching::is_part_of_the_browser(*this),
        .policy_container = policy_container()->serialize(),
        .cross_origin_isolated_capability = cross_origin_isolated_capability(),
        .prohibits_mixed_security_contexts = MixedContent::does_settings_prohibit_mixed_security_contexts(*this),
        .agent_cluster_id = agent_cluster_id(),
        .agent_cluster_cross_origin_isolation_mode = agent_cluster_cross_origin_isolation_mode(),
        .time_origin = this->time_origin(),
        .global = move(serialized_global),
    };
}

HostedEnvironmentSettings EnvironmentSettingsObject::settings_for_the_hub()
{
    auto global = [this]() -> Variant<HostedEnvironmentSettings::Window, HostedEnvironmentSettings::Worker> {
        if (auto const* window = as_if<Window>(global_object_impl()))
            return HostedEnvironmentSettings::Window { .document_url = window->associated_document().url() };
        auto const* dedicated_worker_global_scope = as_if<DedicatedWorkerGlobalScope>(global_object_impl());
        return HostedEnvironmentSettings::Worker {
            .agent_cluster_cross_origin_isolation_mode = agent_cluster_cross_origin_isolation_mode(),
            .is_supported_animation_frame_provider = dedicated_worker_global_scope && dedicated_worker_global_scope->is_supported(),
        };
    }();

    return HostedEnvironmentSettings {
        .id = id(),
        .api_base_url = api_base_url(),
        .policy_container = policy_container()->serialize(),
        .cross_origin_isolated_capability = cross_origin_isolated_capability(),
        .agent_cluster_id = agent_cluster_id(),
        .time_origin = this->time_origin(),
        .global = move(global),
    };
}

}
