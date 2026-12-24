/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/ContentSecurityPolicy/Directives/HTMLIntegration.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/worker_global_scope.rs.
GC::ForeignCell* web_html_worker_global_scope_create(WorkerGlobalScope&, Page&, PolicyContainer&);
Page* web_html_worker_global_scope_page(GC::ForeignCell&);
void web_html_worker_global_scope_set_internal_port(GC::ForeignCell&, Bindings::RustInterfaceCell&);
void web_html_worker_global_scope_set_type(GC::ForeignCell&, WorkerType);
void web_html_worker_global_scope_url(GC::ForeignCell&, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_html_worker_global_scope_set_url(GC::ForeignCell&, URL::FFI::RustUrl const&);
void web_html_worker_global_scope_set_name(GC::ForeignCell&, FlatPtr name);
bool web_html_worker_global_scope_cross_origin_isolated_capability(GC::ForeignCell&);
void web_html_worker_global_scope_set_cross_origin_isolated_capability(GC::ForeignCell&, bool);
bool web_html_worker_global_scope_is_closing(GC::ForeignCell&);
PolicyContainer* web_html_worker_global_scope_policy_container(GC::ForeignCell&);
void web_html_worker_global_scope_set_policy_container(GC::ForeignCell&, PolicyContainer&);
void web_html_worker_global_scope_initialize_policy_container(GC::ForeignCell&, Fetch::Infrastructure::ResponseView const&, EnvironmentSettingsObject&);
bool web_html_worker_global_scope_check_embedder_policy(GC::ForeignCell&, EmbedderPolicyValue owner_policy);
void web_html_worker_global_scope_append_document_to_owner_set(GC::ForeignCell&, URL::FFI::FfiOrigin const& site_for_cookies, bool relevant_settings_object_is_secure_context, PolicyContainer&);
void web_html_worker_global_scope_append_worker_global_scope_to_owner_set(GC::ForeignCell&, URL::FFI::FfiOrigin const& site_for_cookies, bool relevant_settings_object_is_secure_context, PolicyContainer&, bool is_supported_animation_frame_provider);
void web_html_worker_global_scope_clear_owner_set(GC::ForeignCell&);
bool web_html_worker_global_scope_owner_is_secure_context(GC::ForeignCell&, size_t index);
void web_html_worker_global_scope_site_for_cookies(GC::ForeignCell&, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_html_close_a_worker(GC::ForeignCell&);
void web_html_terminate_a_worker(GC::ForeignCell&);
}

GC_DEFINE_ALLOCATOR(WorkerGlobalScope);

WorkerGlobalScope::WorkerGlobalScope(GC::Ref<Web::Page> page)
    : DOM::EventTarget()
    , m_state(*web_html_worker_global_scope_create(*this, page, PolicyContainer::create().leak_ref()))
{
    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE);
}

WorkerGlobalScope::~WorkerGlobalScope() = default;

Optional<URL::Origin> WorkerGlobalScope::extract_an_origin() const
{
    return window_or_worker_global_scope_extract_an_origin(relevant_settings_object(*this));
}

void WorkerGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_state);
}

Web::Page* WorkerGlobalScope::page()
{
    return web_html_worker_global_scope_page(m_state);
}

void WorkerGlobalScope::set_internal_port(GC::Ref<MessagePort> port)
{
    web_html_worker_global_scope_set_internal_port(m_state, port);
}

void WorkerGlobalScope::set_type(WorkerType type)
{
    web_html_worker_global_scope_set_type(m_state, type);
}

URL::URL WorkerGlobalScope::url() const
{
    URL::URL url;
    web_html_worker_global_scope_url(m_state, &url, URL::URL::set_from_rust_callback);
    return url;
}

void WorkerGlobalScope::set_url(URL::URL const& url)
{
    web_html_worker_global_scope_set_url(m_state, url.to_rust());
}

void WorkerGlobalScope::set_name(Utf16String const& name)
{
    web_html_worker_global_scope_set_name(m_state, name.raw_identity());
}

bool WorkerGlobalScope::cross_origin_isolated_capability() const
{
    return web_html_worker_global_scope_cross_origin_isolated_capability(m_state);
}

void WorkerGlobalScope::set_cross_origin_isolated_capability(bool cross_origin_isolated_capability)
{
    web_html_worker_global_scope_set_cross_origin_isolated_capability(m_state, cross_origin_isolated_capability);
}

bool WorkerGlobalScope::is_closing() const
{
    return web_html_worker_global_scope_is_closing(m_state);
}

NonnullRefPtr<PolicyContainer> WorkerGlobalScope::policy_container() const
{
    return *web_html_worker_global_scope_policy_container(m_state);
}

void WorkerGlobalScope::set_policy_container(NonnullRefPtr<PolicyContainer> policy_container)
{
    web_html_worker_global_scope_set_policy_container(m_state, policy_container.leak_ref());
}

void WorkerGlobalScope::initialize_policy_container(GC::Ref<Fetch::Infrastructure::ResponseView const> response, GC::Ref<EnvironmentSettingsObject> environment)
{
    web_html_worker_global_scope_initialize_policy_container(m_state, response, environment);
}

bool WorkerGlobalScope::check_embedder_policy(EmbedderPolicy const& owner_policy) const
{
    return web_html_worker_global_scope_check_embedder_policy(m_state, owner_policy.value);
}

void WorkerGlobalScope::append_to_owner_set(Owner const& owner)
{
    owner.visit([&](auto const& owner) {
        auto policy_container = create_a_policy_container_from_serialized_policy_container(owner.relevant_settings_object_policy_container);
        URL::RustIntegration::lend_origin_to_ffi(owner.site_for_cookies, [&](URL::FFI::FfiOrigin const& site_for_cookies) {
            if constexpr (IsSame<RemoveCVReference<decltype(owner)>, SerializedDocument>)
                web_html_worker_global_scope_append_document_to_owner_set(m_state, site_for_cookies, owner.relevant_settings_object_is_secure_context, policy_container.leak_ref());
            else
                web_html_worker_global_scope_append_worker_global_scope_to_owner_set(m_state, site_for_cookies, owner.relevant_settings_object_is_secure_context, policy_container.leak_ref(), owner.is_supported_animation_frame_provider);
        });
    });
}

void WorkerGlobalScope::clear_owner_set()
{
    web_html_worker_global_scope_clear_owner_set(m_state);
}

bool WorkerGlobalScope::owner_is_secure_context(size_t index) const
{
    return web_html_worker_global_scope_owner_is_secure_context(m_state, index);
}

URL::Origin WorkerGlobalScope::site_for_cookies() const
{
    Optional<URL::Origin> site_for_cookies;
    web_html_worker_global_scope_site_for_cookies(m_state, &site_for_cookies, [](void* site_for_cookies, URL::FFI::FfiOrigin const* origin) {
        *static_cast<Optional<URL::Origin>*>(site_for_cookies) = URL::RustIntegration::origin_from_ffi(*origin);
    });
    return site_for_cookies.release_value();
}

void WorkerGlobalScope::close_a_worker()
{
    web_html_close_a_worker(m_state);
}

void WorkerGlobalScope::terminate_a_worker()
{
    web_html_terminate_a_worker(m_state);
}

// https://w3c.github.io/webappsec-csp/#run-global-object-csp-initialization
ContentSecurityPolicy::Directives::Directive::Result WorkerGlobalScope::run_csp_initialization() const
{
    // 1. Let result be "Allowed".
    auto result = ContentSecurityPolicy::Directives::Directive::Result::Allowed;

    // 2. For each policy of global’s CSP list:
    for (auto const& policy : policy_container()->csp_list.policies()) {
        // 1. For each directive of policy:
        for (auto const& directive : policy->directives()) {
            // 1. Execute directive’s initialization algorithm on global. If its returned value is "Blocked", then set
            //    result to "Blocked".
            auto directive_result = ContentSecurityPolicy::Directives::initialization(directive, GC::Ref { *this }, policy);
            if (directive_result == ContentSecurityPolicy::Directives::Directive::Result::Blocked) {
                result = ContentSecurityPolicy::Directives::Directive::Result::Blocked;
            }
        }
    }

    // 3. Return result.
    return result;
}

}

namespace Web::Bindings {

void initialize_worker_web_interfaces(HTML::WorkerGlobalScope& worker_global_scope)
{
    web_bindings_initialize_web_interfaces(&worker_global_scope, to_underlying(worker_global_scope.interface_name()));
}

}
