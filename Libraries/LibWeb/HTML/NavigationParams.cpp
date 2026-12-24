/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/navigation_params.rs.
LocalNavigable* web_html_navigation_params_navigable(NavigationParams const&);
Fetch::Infrastructure::ResponseView* web_html_navigation_params_response(NavigationParams const&);

// Called by Bindings/Rust/src/html/navigable.rs.
DOM::Document* web_html_navigable_container_document(LocalNavigable const&);
bool web_html_navigable_is_top_level_traversable(LocalNavigable const&);
void web_html_navigable_reload(LocalNavigable&);
void web_html_navigable_id(LocalNavigable const&, CrossProcessId&);
BrowsingContext* web_html_navigable_active_browsing_context(LocalNavigable&);
Window* web_html_navigable_active_window(LocalNavigable&);
DOM::Document* web_html_browsing_context_active_document(BrowsingContext const&);
}

GC_DEFINE_ALLOCATOR(NavigationParams);

void NavigationParams::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(navigable);
    visitor.visit(response);
    visitor.visit(commit_early_hints);
    visitor.visit(window_to_reuse);
    visitor.visit(reserved_environment_target_browsing_context);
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

DOM::Document* web_html_navigable_container_document(LocalNavigable const& navigable)
{
    return navigable.container_document().ptr();
}

bool web_html_navigable_is_top_level_traversable(LocalNavigable const& navigable)
{
    return navigable.is_top_level_traversable();
}

void web_html_navigable_reload(LocalNavigable& navigable)
{
    navigable.reload();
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

}
