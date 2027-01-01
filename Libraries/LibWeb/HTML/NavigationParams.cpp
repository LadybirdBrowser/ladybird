/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/NavigationSourceSnapshot.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/navigation_params.rs.
LocalNavigable* web_html_navigation_params_navigable(NavigationParams const&);
Fetch::Infrastructure::ResponseView* web_html_navigation_params_response(NavigationParams const&);
void web_html_navigation_params_set_up_a_window_environment_settings_object(NavigationParams const&, GC::Cell* realm_execution_context);
void web_html_navigation_params_set_active_service_worker(NavigationParams const&, EnvironmentSettingsObject&);

// Called by Bindings/Rust/src/html/navigable.rs.
bool web_html_navigable_container_name_is(Navigable const&, FlatPtr name);
void web_html_navigable_set_target_name(LocalNavigable&, FlatPtr name);
void web_html_remote_navigable_request_set_opener(RemoteNavigable&, Navigable const& opener);
bool web_html_navigable_is_closing(Navigable const&);
void web_html_navigable_set_closing(Navigable&, bool);
bool web_html_navigable_is_script_closable(Navigable&);
bool web_html_navigable_active_document_is_completely_loaded(Navigable const&);
void web_html_remote_navigable_request_close(RemoteNavigable&, DOM::Document& incumbent_document);
void web_html_remote_navigable_request_window_focus(RemoteNavigable&);
void web_html_remote_navigable_document_tree_child_navigables(RemoteNavigable const&, void* navigables, void (*on_navigable)(void*, Navigable*));
void web_html_navigable_definitely_close(LocalNavigable&);
void web_html_navigable_stop_loading(LocalNavigable&);
void web_html_navigable_report_opener_browsing_context(LocalNavigable&);
void web_html_navigable_viewport_rect(LocalNavigable const&, CSSPixelRect&);
}

GC_DEFINE_ALLOCATOR(NavigationParams);

void NavigationParams::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(navigable);
    visitor.visit(response);
    visitor.visit(commit_early_hints);
    visitor.visit(window_to_reuse);
    visitor.visit(browsing_context);
}

RefPtr<Fetch::Engine::NetworkTransportHandle> NavigationParams::body_delivery() const
{
    if (auto const& network_transport = response->network_transport(); network_transport.has_value())
        return network_transport->handle;
    return nullptr;
}

LocalNavigable* web_html_navigation_params_navigable(NavigationParams const& navigation_params)
{
    return navigation_params.navigable.ptr();
}

Fetch::Infrastructure::ResponseView* web_html_navigation_params_response(NavigationParams const& navigation_params)
{
    return navigation_params.response.ptr();
}

void web_html_navigation_params_set_up_a_window_environment_settings_object(NavigationParams const& navigation_params, GC::Cell* realm_execution_context)
{
    auto const& initialization = navigation_params.initialization;
    auto const& new_window = initialization.window.get<NewWindow>();
    WindowEnvironmentSettingsObject::setup(
        navigation_params.browsing_context->page(),
        initialization.creation_url,
        *realm_execution_context,
        new_window.top_level_creation_url,
        new_window.top_level_origin,
        new_window.agent_cluster_id,
        new_window.cross_origin_isolation_mode,
        initialization.environment_id);
}

void web_html_navigation_params_set_active_service_worker(NavigationParams const& navigation_params, EnvironmentSettingsObject& settings_object)
{
    settings_object.active_service_worker = navigation_params.initialization.active_service_worker;
}

bool web_html_navigable_container_name_is(Navigable const& navigable, FlatPtr raw_name)
{
    auto container_name = navigable.container_name();
    return container_name.has_value() && container_name->raw_identity() == raw_name;
}

void web_html_remote_navigable_request_set_opener(RemoteNavigable& navigable, Navigable const& opener)
{
    navigable.page().client().request_set_opener_of_remote_navigable(navigable, opener);
}

void web_html_navigable_set_target_name(LocalNavigable& navigable, FlatPtr raw_name)
{
    auto name = Utf16String::from_raw(raw_name);
    navigable.active_session_history_entry()->document_state()->set_navigable_target_name(name);
    navigable.page().client().page_did_set_navigable_target_name(navigable.id(), navigable.active_document()->id(), name);
}

bool web_html_navigable_is_closing(Navigable const& navigable)
{
    return navigable.is_closing();
}

void web_html_navigable_set_closing(Navigable& navigable, bool is_closing)
{
    navigable.set_closing(is_closing);
}

bool web_html_navigable_is_script_closable(Navigable& navigable)
{
    return navigable.is_script_closable();
}

bool web_html_navigable_active_document_is_completely_loaded(Navigable const& navigable)
{
    return navigable.active_document_is_completely_loaded();
}

void web_html_remote_navigable_request_close(RemoteNavigable& navigable, DOM::Document& incumbent_document)
{
    auto source_snapshot = create_navigation_source_snapshot(snapshot_source_snapshot_params(incumbent_document));
    navigable.page().client().request_close_of_remote_traversable(navigable, *incumbent_document.navigable(), move(source_snapshot));
}

void web_html_remote_navigable_request_window_focus(RemoteNavigable& navigable)
{
    navigable.page().client().request_window_focus_of_remote_navigable(navigable);
}

void web_html_remote_navigable_document_tree_child_navigables(RemoteNavigable const& navigable, void* navigables, void (*on_navigable)(void*, Navigable*))
{
    // NB: The children are in the order the UI process learned of their creation, not in tree order.
    for (auto const& child : navigable.children()) {
        if (child->container_is_in_document_tree())
            on_navigable(navigables, child.ptr());
    }
}

void web_html_navigable_definitely_close(LocalNavigable& navigable)
{
    as<LocalTraversableNavigable>(navigable).definitely_close_top_level_traversable();
}

void web_html_navigable_stop_loading(LocalNavigable& navigable)
{
    navigable.stop_loading();
}

void web_html_navigable_report_opener_browsing_context(LocalNavigable& navigable)
{
    navigable.report_opener_browsing_context();
}

void web_html_navigable_viewport_rect(LocalNavigable const& navigable, CSSPixelRect& viewport_rect)
{
    viewport_rect = navigable.viewport_rect();
}

bool stop_body_delivery(RefPtr<Fetch::Engine::NetworkTransportHandle> const& network_transport)
{
    if (!network_transport)
        return false;
    network_transport->post_stop();
    return true;
}

}
