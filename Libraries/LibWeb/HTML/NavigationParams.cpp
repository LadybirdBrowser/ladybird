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
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/XFrameOptions.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(NavigationParams);
GC_DEFINE_ALLOCATOR(NonFetchSchemeNavigationParams);

void NavigationParams::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(navigable);
    visitor.visit(response);
    visitor.visit(commit_early_hints);
    visitor.visit(reserved_environment);
    visitor.visit(browsing_context);
}

RefPtr<Fetch::Engine::NetworkTransportHandle> NavigationParams::body_delivery() const
{
    if (auto const& network_transport = response->network_transport(); network_transport.has_value())
        return network_transport->handle;
    return nullptr;
}

bool stop_body_delivery(RefPtr<Fetch::Engine::NetworkTransportHandle> const& network_transport)
{
    if (!network_transport)
        return false;
    network_transport->post_stop();
    return true;
}

void NonFetchSchemeNavigationParams::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(navigable);
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#check-a-navigation-response's-adherence-to-x-frame-options
bool check_a_navigation_responses_adherence_to_x_frame_options(GC::Ptr<Fetch::Infrastructure::ResponseView> response, LocalNavigable* navigable, ContentSecurityPolicy::PolicyList const& csp_list, URL::Origin destination_origin)
{
    // NB: Each container document is the next parent navigable's active document, and a parent navigable answers for
    //     a document hosted in another process.
    Vector<URL::Origin> container_document_origins;
    for (auto ancestor = navigable->parent(); ancestor; ancestor = ancestor->parent()) {
        // AD-HOC: An ancestor whose document was destroyed has no active document, so its origin counts as opaque.
        auto origin = ancestor->active_document_origin();
        container_document_origins.append(origin.has_value() ? origin.release_value() : URL::Origin::create_opaque());
    }
    return check_a_navigation_responses_adherence_to_x_frame_options(*response->header_list(), container_document_origins, csp_list, destination_origin);
}

}
