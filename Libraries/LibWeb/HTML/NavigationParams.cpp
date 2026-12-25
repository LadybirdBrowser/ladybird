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
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Scripting/WindowRealm.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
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
GC::Cell* web_html_navigation_params_create_window_realm(NavigationParams const&);
void web_html_navigation_params_set_up_a_window_environment_settings_object(NavigationParams const&, GC::Cell* realm_execution_context);
void web_html_navigation_params_set_active_service_worker(NavigationParams const&, EnvironmentSettingsObject&);

// Called by Bindings/Rust/src/html/navigable.rs.
DOM::Document* web_html_navigable_container_document(LocalNavigable const&);
bool web_html_navigable_is_top_level_traversable(LocalNavigable const&);
void web_html_navigable_id(LocalNavigable const&, CrossProcessId&);
BrowsingContext* web_html_navigable_active_browsing_context(LocalNavigable&);
Window* web_html_navigable_active_window(LocalNavigable&);
FlatPtr web_html_navigable_target_name(Navigable const&);
bool web_html_navigable_container_name_is(Navigable const&, FlatPtr name);
bool web_html_navigable_active_document_has_cross_site_ancestor(Navigable const&);
void web_html_navigable_set_target_name(LocalNavigable&, FlatPtr name);
Navigable* web_html_navigable_choose_a_navigable(LocalNavigable&, FlatPtr name, bool no_opener, bool popup, i32 const* width, i32 const* height, i32 const* screen_x, i32 const* screen_y, WindowType*);
void web_html_remote_navigable_request_set_opener(RemoteNavigable&, Navigable const& opener);
bool web_html_navigable_is_closing(LocalNavigable const&);
void web_html_navigable_set_closing(LocalNavigable&, bool);
bool web_html_navigable_is_script_closable(LocalNavigable&);
bool web_html_navigable_is_familiar_with(LocalNavigable&, Navigable&);
void web_html_navigable_definitely_close(LocalNavigable&);
void web_html_navigable_stop_loading(LocalNavigable&);
void web_html_navigable_report_opener_browsing_context(LocalNavigable&);
void web_html_navigable_viewport_rect(LocalNavigable const&, CSSPixelRect&);
DOM::Document* web_html_browsing_context_active_document(BrowsingContext const&);
WindowProxy* web_html_browsing_context_window_proxy(BrowsingContext&);
void web_html_browsing_context_set_is_popup(BrowsingContext&, bool);
WindowProxy* web_html_browsing_context_opener_browsing_context_window_proxy(BrowsingContext const&);
void web_html_browsing_context_set_opener_browsing_context(BrowsingContext&, BrowsingContext* opener);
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

GC::Cell* web_html_navigation_params_create_window_realm(NavigationParams const& navigation_params)
{
    GC::Ptr<Window> window;
    return create_window_realm(window, *navigation_params.browsing_context, navigation_params.initialization.window.get<NewWindow>().cross_origin_isolation_mode).ptr();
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

DOM::Document* web_html_navigable_container_document(LocalNavigable const& navigable)
{
    return navigable.container_document().ptr();
}

bool web_html_navigable_is_top_level_traversable(LocalNavigable const& navigable)
{
    return navigable.is_top_level_traversable();
}

void web_html_navigable_id(LocalNavigable const& navigable, CrossProcessId& id)
{
    id = navigable.id();
}

BrowsingContext* web_html_navigable_active_browsing_context(LocalNavigable& navigable)
{
    if (navigable.has_been_destroyed())
        return nullptr;
    return navigable.active_browsing_context().ptr();
}

Window* web_html_navigable_active_window(LocalNavigable& navigable)
{
    return navigable.active_window().ptr();
}

FlatPtr web_html_navigable_target_name(Navigable const& navigable)
{
    return Utf16String { navigable.target_name() }.to_raw_leaked();
}

bool web_html_navigable_container_name_is(Navigable const& navigable, FlatPtr raw_name)
{
    auto container_name = navigable.container_name();
    return container_name.has_value() && container_name->raw_identity() == raw_name;
}

Navigable* web_html_navigable_choose_a_navigable(LocalNavigable& navigable, FlatPtr raw_name, bool no_opener, bool popup, i32 const* width, i32 const* height, i32 const* screen_x, i32 const* screen_y, WindowType* window_type)
{
    auto device_pixels = [](i32 const* value) -> Optional<DevicePixels> {
        if (!value)
            return {};
        return DevicePixels { *value };
    };
    WebViewHints hints;
    hints.popup = popup;
    hints.width = device_pixels(width);
    hints.height = device_pixels(height);
    hints.screen_x = device_pixels(screen_x);
    hints.screen_y = device_pixels(screen_y);
    auto name = Utf16String::from_raw(raw_name);
    auto chosen = navigable.choose_a_navigable(name, no_opener ? TokenizedFeature::NoOpener::Yes : TokenizedFeature::NoOpener::No, ActivateTab::Yes, hints);
    *window_type = chosen.window_type;
    return chosen.navigable.ptr();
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

bool web_html_navigable_active_document_has_cross_site_ancestor(Navigable const& navigable)
{
    return navigable.active_document_has_cross_site_ancestor();
}

bool web_html_navigable_is_closing(LocalNavigable const& navigable)
{
    return navigable.is_closing();
}

void web_html_navigable_set_closing(LocalNavigable& navigable, bool is_closing)
{
    navigable.set_closing(is_closing);
}

bool web_html_navigable_is_script_closable(LocalNavigable& navigable)
{
    return navigable.is_script_closable();
}

bool web_html_navigable_is_familiar_with(LocalNavigable& navigable, Navigable& other)
{
    return navigable.is_familiar_with(other);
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

DOM::Document* web_html_browsing_context_active_document(BrowsingContext const& browsing_context)
{
    return const_cast<DOM::Document*>(browsing_context.active_document());
}

bool stop_body_delivery(RefPtr<Fetch::Engine::NetworkTransportHandle> const& network_transport)
{
    if (!network_transport)
        return false;
    network_transport->post_stop();
    return true;
}

WindowProxy* web_html_browsing_context_window_proxy(BrowsingContext& browsing_context)
{
    return browsing_context.window_proxy();
}

void web_html_browsing_context_set_is_popup(BrowsingContext& browsing_context, bool is_popup)
{
    browsing_context.set_is_popup(is_popup ? TokenizedFeature::Popup::Yes : TokenizedFeature::Popup::No);
}

WindowProxy* web_html_browsing_context_opener_browsing_context_window_proxy(BrowsingContext const& browsing_context)
{
    return browsing_context.opener_browsing_context_window_proxy().ptr();
}

void web_html_browsing_context_set_opener_browsing_context(BrowsingContext& browsing_context, BrowsingContext* opener)
{
    browsing_context.set_opener_browsing_context(opener);
}

}
