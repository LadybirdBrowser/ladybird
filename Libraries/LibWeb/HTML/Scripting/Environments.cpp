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
#include <LibGC/WeakInlines.h>
#include <LibURL/InternalURLs.h>
#include <LibWeb/Bindings/HostDefined.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/FetchRecord.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HTML/WorkletGlobalScope.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/MixedContent/SettingsObject.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRegistration.h>
#include <LibWeb/StorageAPI/StorageManager.h>
#include <LibWeb/WebLocks/LockManager.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>

namespace Web::HTML {

// NB: The Rust bindings implement calling scripts and the entry and incumbent concepts, in
//     Libraries/LibWeb/Bindings/Rust/src/html/environments.rs.
extern "C" {
void web_html_prepare_to_run_script(JS::VM&, EnvironmentSettingsObject&);
void web_html_clean_up_after_running_script(JS::VM&, EnvironmentSettingsObject&);
void web_html_prepare_to_run_a_callback(JS::VM&, EnvironmentSettingsObject&);
void web_html_clean_up_after_running_a_callback(JS::VM&, EnvironmentSettingsObject&);
void* web_html_incumbent_settings_object(JS::VM&);
void* web_html_entry_realm(JS::VM&);

// NB: What the Rust bindings read of an environment settings object, and how they perform a microtask checkpoint.
extern size_t const web_html_environment_settings_object_realm_execution_context_offset;
size_t const web_html_environment_settings_object_realm_execution_context_offset = EnvironmentSettingsObject::realm_execution_context_offset();

void web_html_perform_a_microtask_checkpoint();
void web_html_perform_a_microtask_checkpoint()
{
    perform_a_microtask_checkpoint();
}
}

GC_DEFINE_ALLOCATOR(Environment);

GC::Ref<Environment> Environment::create(EnvironmentId id, URL::URL creation_url, Optional<URL::URL> top_level_creation_url,
    Optional<URL::Origin> top_level_origin, GC::Ptr<BrowsingContext> target_browsing_context)
{
    return GC::Heap::the().allocate<Environment>(move(id), move(creation_url), move(top_level_creation_url), move(top_level_origin), move(target_browsing_context));
}

Environment::Environment(EnvironmentId id, URL::URL creation_url, Optional<URL::URL> top_level_creation_url, Optional<URL::Origin> top_level_origin, GC::Ptr<BrowsingContext> target_browsing_context)
    : id(move(id))
    , creation_url(move(creation_url))
    , top_level_creation_url(move(top_level_creation_url))
    , top_level_origin(move(top_level_origin))
    , target_browsing_context(target_browsing_context)
{
}

Environment::~Environment() = default;

static EnvironmentSettingsObjectAddress allocate_an_address()
{
    static Atomic<u64> s_next_address { 1 };
    return EnvironmentSettingsObjectAddress { s_next_address.fetch_add(1) };
}

EnvironmentSettingsObject::EnvironmentSettingsObject(NonnullOwnPtr<JS::ExecutionContext> realm_execution_context)
    : m_realm_execution_context(move(realm_execution_context))
    , m_address(allocate_an_address())
    , m_keepalive_quota_accountant(Fetch::Infrastructure::KeepaliveQuotaAccountant::create())
{
    m_module_map = GC::Heap::the().allocate<ModuleMap>();

    // Register with the responsible event loop so we can perform step 4 of "perform a microtask checkpoint".
    responsible_event_loop().register_environment_settings_object({}, *this);
}

void EnvironmentSettingsObject::finalize()
{
    responsible_event_loop().unregister_environment_settings_object({}, *this);
    Base::finalize();
}

void EnvironmentSettingsObject::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_responsible_event_loop);
    visitor.visit(m_module_map);
    m_realm_execution_context->visit_edges(visitor);
    visitor.visit(m_storage_manager);
    visitor.visit(m_lock_manager);
    visitor.visit(m_service_worker_registration_object_map);
    visitor.visit(m_service_worker_object_map);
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
        visitor.visit(fetch_record);
    }
}

void EnvironmentSettingsObject::discard_environment()
{
    // https://w3c.github.io/ServiceWorker/#ref-for-environment-discarding-steps
    // Each service worker client has the following environment discarding steps:

    // 1. Set client’s discarded flag.
    set_discarded(true);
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

JS::ExecutionContext& EnvironmentSettingsObject::realm_execution_context()
{
    // NOTE: All environment settings objects are created with a realm execution context, so it's stored and returned here in the base class.
    return *m_realm_execution_context;
}

JS::ExecutionContext const& EnvironmentSettingsObject::realm_execution_context() const
{
    // NOTE: All environment settings objects are created with a realm execution context, so it's stored and returned here in the base class.
    return *m_realm_execution_context;
}

ModuleMap& EnvironmentSettingsObject::module_map()
{
    return *m_module_map;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-object%27s-realm
JS::Realm& EnvironmentSettingsObject::realm()
{
    // An environment settings object's realm execution context's Realm component is the environment settings object's Realm.
    return *realm_execution_context().realm();
}

JS::Realm const& EnvironmentSettingsObject::realm() const
{
    return *realm_execution_context().realm();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-global
JS::Object& EnvironmentSettingsObject::global_object()
{
    // An environment settings object's Realm then has a [[GlobalObject]] field, which contains the environment settings object's global object.
    return realm().global_object();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#responsible-event-loop
EventLoop& EnvironmentSettingsObject::responsible_event_loop()
{
    // An environment settings object's responsible event loop is its global object's relevant agent's event loop.
    // This is here in case the realm that is holding onto this ESO is destroyed before the ESO is. The responsible event loop pointer is needed in the ESO destructor to deregister from the event loop.
    // FIXME: Figure out why the realm can be destroyed before the ESO, as the realm is holding onto this with an OwnPtr, but the heap block deallocator calls the ESO destructor directly instead of through the realm destructor.
    if (m_responsible_event_loop)
        return *m_responsible_event_loop;

    m_responsible_event_loop = relevant_agent(global_object()).event_loop;
    return *m_responsible_event_loop;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#check-if-we-can-run-script
RunScriptDecision can_run_script(EnvironmentSettingsObject const& settings)
{
    // 1. If the global object specified by settings is a Window object whose Document object is not fully active,
    //     then return "do not run".
    if (auto const* window = window_from_global_object(settings.global_object())) {
        if (!window->associated_document().is_fully_active())
            return RunScriptDecision::DoNotRun;
    }

    // 2. If scripting is disabled for settings, then return "do not run".
    if (is_scripting_disabled(settings))
        return RunScriptDecision::DoNotRun;

    // 3. Return "run".
    return RunScriptDecision::Run;
}

void prepare_to_run_script(EnvironmentSettingsObject& settings)
{
    web_html_prepare_to_run_script(settings.vm(), settings);
}

void clean_up_after_running_script(EnvironmentSettingsObject const& settings)
{
    web_html_clean_up_after_running_script(settings.vm(), const_cast<EnvironmentSettingsObject&>(settings));
}

void prepare_to_run_callback(EnvironmentSettingsObject& settings)
{
    web_html_prepare_to_run_a_callback(settings.vm(), settings);
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#parse-a-url
Optional<URL::URL> EnvironmentSettingsObject::parse_url(Utf16View url)
{
    // 1. Let baseURL be environment's base URL, if environment is a Document object; otherwise environment's API base URL.
    auto base_url = api_base_url();

    // 2. Return the result of applying the URL parser to url, with baseURL.
    return DOMURL::parse(url, base_url);
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
Optional<URL::URL> EnvironmentSettingsObject::encoding_parse_url(Utf16View url)
{
    // 1. Let encoding be UTF-8.
    auto encoding = "UTF-8"_utf16;

    // 2. If environment is a Document object, then set encoding to environment's character encoding.

    // 3. Otherwise, if environment's relevant global object is a Window object, set encoding to environment's relevant
    //    global object's associated Document's character encoding.
    if (auto const* window = window_from_global_object(global_object()))
        encoding = window->associated_document().encoding_or_default();

    // 4. Let baseURL be environment's base URL, if environment is a Document object; otherwise environment's API base URL.
    auto base_url = api_base_url();

    // 5. Return the result of applying the URL parser to url, with baseURL and encoding.
    return DOMURL::parse(url, base_url, encoding.utf16_view());
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-and-serializing-a-url
Optional<Utf16String> EnvironmentSettingsObject::encoding_parse_and_serialize_url(Utf16View url)
{
    // 1. Let url be the result of encoding-parsing a URL given url, relative to environment.
    auto parsed_url = encoding_parse_url(url);

    // 2. If url is failure, then return failure.
    if (!parsed_url.has_value())
        return {};

    // 3. Return the result of applying the URL serializer to url.
    return utf16_string_from_url_ascii(parsed_url->serialize());
}

void clean_up_after_running_callback(EnvironmentSettingsObject const& settings)
{
    web_html_clean_up_after_running_a_callback(settings.vm(), const_cast<EnvironmentSettingsObject&>(settings));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-script
bool is_scripting_enabled(EnvironmentSettingsObject const& settings)
{
    // Scripting is enabled for an environment settings object settings when all of the following conditions are true:
    // The user agent supports scripting.
    // NOTE: This is always true in LibWeb :^)

    // FIXME: Do the right thing for workers.
    auto const* window = window_from_global_object(settings.global_object());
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

// https://html.spec.whatwg.org/multipage/webappapis.html#module-type-allowed
bool module_type_allowed(EnvironmentSettingsObject const& settings, Utf16View module_type)
{
    // 1. If moduleType is not "javascript-or-wasm", "css", "json", or "text", then return false.
    if (module_type != "javascript-or-wasm"sv && module_type != "css"sv && module_type != "json"sv && module_type != "text"sv)
        return false;

    // 2. If moduleType is "css" and the CSSStyleSheet interface is not exposed in settings's realm, then return false.
    if (module_type == "css"sv && !Bindings::is_exposed(Bindings::InterfaceName::CSSStyleSheet, settings.realm()))
        return false;

    // 3. Return true.
    return true;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#add-module-to-resolved-module-set
void add_module_to_resolved_module_set(EnvironmentSettingsObject& settings_object, Utf16View serialized_base_url, Utf16View normalized_specifier, Optional<URL::URL> const& as_url)
{
    // 1. Let global be settingsObject's global object.
    auto& global = settings_object.global_object();

    // 2. If global does not implement Window, then return.
    auto* window = window_from_global_object(global);
    if (!window)
        return;

    // 3. Let record be a new specifier resolution record, with serialized base URL set to serializedBaseURL,
    //    specifier set to normalizedSpecifier, and specifier as a URL set to asURL.
    //
    // NOTE: We set 'specifier as a URL set to asURL' as a bool to simplify logic when merging import maps.
    SpecifierResolution resolution {
        .serialized_base_url = Utf16String::from_utf16(serialized_base_url),
        .specifier = Utf16String::from_utf16(normalized_specifier),
        .specifier_is_null_or_url_like_that_is_special = !as_url.has_value() || as_url->is_special(),
    };

    // 4. Append record to global's resolved module set.
    window->append_resolved_module(move(resolution));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-incumbent-realm
JS::Realm& incumbent_realm()
{
    // Then, the incumbent realm is the realm of the incumbent settings object.
    return incumbent_settings_object().realm();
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
    return *static_cast<EnvironmentSettingsObject*>(web_html_incumbent_settings_object(JS::VM::the()));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-incumbent-global
JS::Object& incumbent_global_object()
{
    // Similarly, the incumbent global object is the global object of the incumbent settings object.
    return incumbent_settings_object().global_object();
}

Window& incumbent_window()
{
    auto* window = window_from_global_object(incumbent_global_object());
    VERIFY(window);
    return *window;
}

// https://whatpr.org/html/9893/webappapis.html#concept-realm-settings-object
EnvironmentSettingsObject& principal_realm_settings_object(JS::Realm& realm)
{
    // A principal realm has a [[HostDefined]] field, which contains the principal realm's settings object.
    auto& host_defined = Bindings::host_defined_of(realm);
    if (host_defined.is_principal_host_defined())
        return Bindings::principal_host_defined_environment_settings_object(realm);

    return Bindings::principal_host_defined_environment_settings_object(*host_defined.principal_realm);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#current-settings-object
EnvironmentSettingsObject& current_settings_object()
{
    // Then, the current settings object is the environment settings object of the current realm.
    return principal_realm_settings_object(*JS::VM::the().current_realm());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#current-global-object
JS::Object& current_global_object()
{
    // Similarly, the current global object is the global object of the current realm.
    return JS::VM::the().current_realm()->global_object();
}

Window& current_window()
{
    auto* window = window_from_global_object(current_global_object());
    VERIFY(window);
    return *window;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-realm
JS::Realm& relevant_realm(JS::Object const& object)
{
    // The relevant Realm for a platform object is the value of its [[Realm]] field.
    return object.shape().realm();
}

JS::Realm& relevant_realm(DOM::Node const& node)
{
    return relevant_settings_object(node).realm();
}

JS::Realm& relevant_realm(Window const& window)
{
    return const_cast<Window&>(window).relevant_settings_object().realm();
}

JS::Realm& relevant_realm(WorkerGlobalScope const& worker_global_scope)
{
    return const_cast<WorkerGlobalScope&>(worker_global_scope).realm();
}

JS::Realm& relevant_realm(WindowOrWorkerGlobalScopeMixin const& global_scope)
{
    auto& event_target = global_scope.this_impl();
    if (auto* window = as_if<Window>(&event_target))
        return window->principal_realm();

    auto* worker_global_scope = as_if<WorkerGlobalScope>(&event_target);
    VERIFY(worker_global_scope);
    return worker_global_scope->realm();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
EnvironmentSettingsObject& relevant_settings_object(JS::Object const& object)
{
    // Then, the relevant settings object for a platform object o is the environment settings object of the relevant realm for o.
    return Bindings::principal_host_defined_environment_settings_object(relevant_realm(object));
}

EnvironmentSettingsObject& relevant_settings_object(Window const& window)
{
    return const_cast<Window&>(window).relevant_settings_object();
}

EnvironmentSettingsObject& relevant_settings_object(WorkerGlobalScope const& worker_global_scope)
{
    return Bindings::principal_host_defined_environment_settings_object(relevant_realm(worker_global_scope));
}

EnvironmentSettingsObject& relevant_settings_object(WindowOrWorkerGlobalScopeMixin const& global_scope)
{
    return Bindings::principal_host_defined_environment_settings_object(relevant_realm(global_scope));
}

EnvironmentSettingsObject& relevant_settings_object(DOM::Node const& node)
{
    // Then, the relevant settings object for a platform object o is the environment settings object of the relevant Realm for o.
    return const_cast<DOM::Document&>(node.document()).relevant_settings_object();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
JS::Object& relevant_global_object(JS::Object const& object)
{
    // Similarly, the relevant global object for a platform object o is the global object of the relevant Realm for o.
    return relevant_realm(object).global_object();
}

JS::Object& relevant_global_object(DOM::Node const& node)
{
    return relevant_realm(node).global_object();
}

JS::Object& relevant_global_object(Window const& window)
{
    return relevant_realm(window).global_object();
}

JS::Object& relevant_global_object(WorkerGlobalScope const& worker_global_scope)
{
    return relevant_realm(worker_global_scope).global_object();
}

JS::Object& relevant_global_object(WindowOrWorkerGlobalScopeMixin const& global_scope)
{
    return relevant_realm(global_scope).global_object();
}

Window* window_from_global_object(JS::Object& object)
{
    return Bindings::window_from_global_object(object);
}

Window const* window_from_global_object(JS::Object const& object)
{
    return Bindings::window_from_global_object(object);
}

WindowOrWorkerGlobalScopeMixin* window_or_worker_global_scope_from_global_object(JS::Object& object)
{
    if (auto* window = window_from_global_object(object))
        return window;
    return Bindings::worker_global_scope_from_global_object(object);
}

WindowOrWorkerGlobalScopeMixin const* window_or_worker_global_scope_from_global_object(JS::Object const& object)
{
    if (auto const* window = window_from_global_object(object))
        return window;
    return Bindings::worker_global_scope_from_global_object(object);
}

Window& relevant_window(JS::Object const& object)
{
    auto* window = window_from_global_object(relevant_global_object(object));
    VERIFY(window);
    return *window;
}

Window& relevant_window(DOM::Node const& node)
{
    auto* window = window_from_global_object(relevant_global_object(node));
    VERIFY(window);
    return *window;
}

Window& relevant_window(Window const& window)
{
    return const_cast<Window&>(window);
}

WindowOrWorkerGlobalScopeMixin& relevant_window_or_worker_global_scope(JS::Object const& object)
{
    auto* global_scope = window_or_worker_global_scope_from_global_object(relevant_global_object(object));
    VERIFY(global_scope);
    return *global_scope;
}

WindowOrWorkerGlobalScopeMixin& relevant_window_or_worker_global_scope(DOM::Node const& node)
{
    auto* global_scope = window_or_worker_global_scope_from_global_object(relevant_global_object(node));
    VERIFY(global_scope);
    return *global_scope;
}

WindowOrWorkerGlobalScopeMixin& relevant_window_or_worker_global_scope(DOM::EventTarget const& event_target)
{
    if (auto* window = as_if<Window>(const_cast<DOM::EventTarget*>(&event_target)))
        return *window;

    auto* worker_global_scope = as_if<WorkerGlobalScope>(const_cast<DOM::EventTarget*>(&event_target));
    VERIFY(worker_global_scope);
    return *worker_global_scope;
}

WindowOrWorkerGlobalScopeMixin& relevant_window_or_worker_global_scope(Window const& window)
{
    return const_cast<Window&>(window);
}

JS::Realm& entry_realm()
{
    return *static_cast<JS::Realm*>(web_html_entry_realm(JS::VM::the()));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#entry-settings-object
EnvironmentSettingsObject& entry_settings_object()
{
    // Then, the entry settings object is the environment settings object of the entry realm.
    return Bindings::principal_host_defined_environment_settings_object(entry_realm());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#entry-global-object
JS::Object& entry_global_object()
{
    // Similarly, the entry global object is the global object of the entry realm.
    return entry_realm().global_object();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#secure-context
bool is_secure_context(Environment const& environment)
{
    // 1. If environment is an environment settings object, then:
    if (auto const* environment_settings_object = as_if<EnvironmentSettingsObject>(environment)) {
        // 1. Let global be environment's global object.
        auto const& global = environment_settings_object->global_object();

        // 2. If global is a WorkerGlobalScope, then:
        if (auto const* worker = Bindings::worker_global_scope_from_global_object(global)) {
            // 1. If global's owner set[0]'s relevant settings object is a secure context, then return true.
            // NOTE: We only need to check the 0th item since they will necessarily all be consistent.
            if (worker->owner_set().at(0).visit([](auto const& owner) { return owner.relevant_settings_object_is_secure_context; }))
                return true;

            // 2. Return false.
            return false;
        }

        // 3. If global is a WorkletGlobalScope, then return true.
        // NOTE: Worklets can only be created in secure contexts.
        if (Bindings::impl_from<WorkletGlobalScope>(&global))
            return true;
    }

    // 2. If environment's top-level creation URL's scheme is "data", then return false.
    if (environment.top_level_creation_url.value().scheme() == "data"sv)
        return false;

    // 3. If the result of Is url potentially trustworthy? given environment's top-level creation URL is "Potentially Trustworthy", then return true.
    if (SecureContexts::is_url_potentially_trustworthy(environment.top_level_creation_url.value()) == SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return true;

    // 4. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#non-secure-context
bool is_non_secure_context(Environment const& environment)
{
    // An environment is a non-secure context if it is not a secure context.
    return !is_secure_context(environment);
}

SerializedEnvironment Environment::serialized_environment() const
{
    return SerializedEnvironment {
        .creation_url = creation_url,
        .top_level_creation_url = top_level_creation_url,
        .top_level_origin = top_level_origin,
    };
}

SerializedEnvironmentSettingsObject EnvironmentSettingsObject::serialize()
{
    auto serialized_global = [this]() -> SerializedGlobal {
        bool relevant_settings_object_is_secure_context = is_secure_context(*this);
        auto relevant_settings_object_policy_container = policy_container()->serialize();
        auto& global = global_object();
        if (auto const* window = window_from_global_object(global)) {
            auto navigable = window->navigable();
            return SerializedWindow {
                .associated_document {
                    .url = window->associated_document().url(),
                    .site_for_cookies = window->associated_document().site_for_cookies(),
                    .relevant_settings_object_is_secure_context = relevant_settings_object_is_secure_context,
                    .relevant_settings_object_policy_container = move(relevant_settings_object_policy_container),
                },
                .navigable_is_top_level = navigable && navigable->is_top_level_traversable(),
            };
        }
        VERIFY(Bindings::worker_global_scope_from_global_object(global));
        auto const* worker_global_scope = Bindings::worker_global_scope_from_global_object(global);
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
        .id = this->id,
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

GC::Ref<StorageAPI::StorageManager> EnvironmentSettingsObject::storage_manager()
{
    if (!m_storage_manager)
        m_storage_manager = StorageAPI::StorageManager::create(realm());
    return *m_storage_manager;
}

GC::Ref<WebLocks::LockManager> EnvironmentSettingsObject::lock_manager()
{
    if (!m_lock_manager)
        m_lock_manager = WebLocks::LockManager::create(*this);
    return *m_lock_manager;
}

// https://w3c.github.io/ServiceWorker/#get-the-service-worker-registration-object
GC::Ref<ServiceWorker::ServiceWorkerRegistration> EnvironmentSettingsObject::get_service_worker_registration_object(ServiceWorker::Registration const& registration)
{
    // 1. Let objectMap be environment’s service worker registration object map.
    auto& object_map = this->m_service_worker_registration_object_map;

    // 2. If objectMap[registration] does not exist, then:
    if (!object_map.contains(&registration)) {
        // 1. Let registrationObject be a new ServiceWorkerRegistration in environment’s Realm.
        // 2. Set registrationObject’s service worker registration to registration.
        // 3. Set registrationObject’s installing attribute to null.
        // 4. Set registrationObject’s waiting attribute to null.
        // 5. Set registrationObject’s active attribute to null.
        // 6. If registration’s installing worker is not null, then set registrationObject’s installing attribute to the result of getting the service worker object that represents registration’s installing worker in environment.
        // 7. If registration’s waiting worker is not null, then set registrationObject’s waiting attribute to the result of getting the service worker object that represents registration’s waiting worker in environment.
        // 8. If registration’s active worker is not null, then set registrationObject’s active attribute to the result of getting the service worker object that represents registration’s active worker in environment.
        // NB: The object is made with its attributes, once the objects of the workers are got.
        auto get_worker_object = [&](ServiceWorker::ServiceWorkerRecord* worker) -> GC::Ptr<ServiceWorker::ServiceWorker> {
            if (!worker)
                return nullptr;
            return get_service_worker_object(worker);
        };
        auto installing = get_worker_object(registration.installing_worker());
        auto waiting = get_worker_object(registration.waiting_worker());
        auto active = get_worker_object(registration.active_worker());
        auto registration_object = ServiceWorker::ServiceWorkerRegistration::create(*this, registration, installing, waiting, active);

        // 9. Set objectMap[registration] to registrationObject.
        object_map.set(&registration, registration_object);
    }

    // 3. Return objectMap[registration].
    return *object_map.get(&registration);
}

GC::Ref<ServiceWorker::ServiceWorker> EnvironmentSettingsObject::get_service_worker_object(ServiceWorker::ServiceWorkerRecord* service_worker)
{
    // 1. Let objectMap be environment’s service worker object map.
    auto& object_map = this->m_service_worker_object_map;

    // 2. If objectMap[serviceWorker] does not exist, then:
    if (!object_map.contains(service_worker)) {
        // 1. Let serviceWorkerObj be a new ServiceWorker in environment’s Realm, and associate it with serviceWorker.
        // 2. Set serviceWorkerObj’s state to serviceWorker’s state.
        auto service_worker_obj = ServiceWorker::ServiceWorker::create(*this, *service_worker);

        // 3. Set objectMap[serviceWorker] to serviceWorkerObj.
        object_map.set(service_worker, service_worker_obj);
    }

    // 3. Return objectMap[serviceWorker].
    return *object_map.get(service_worker);
}

}
