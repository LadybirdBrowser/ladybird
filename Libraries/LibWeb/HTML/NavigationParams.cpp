/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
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

NavigationBodyDelivery NavigationParams::body_delivery() const
{
    return body_delivery_of(*response);
}

NavigationBodyDelivery body_delivery_of(Fetch::Infrastructure::ResponseView const& response)
{
    return response.body_delivery().visit(
        [](Empty) -> NavigationBodyDelivery {
            return Empty {};
        },
        [](Fetch::Infrastructure::Response::NetworkTransport const& network_transport) -> NavigationBodyDelivery {
            return network_transport.handle;
        },
        [](Fetch::Infrastructure::Response::ServiceWorkerBodyChannel) -> NavigationBodyDelivery {
            // NB: Only the Hub's responses have this, never a document's.
            return Empty {};
        },
        [](Fetch::Infrastructure::Response::ServiceWorkerBodyReader const& service_worker_body_reader) -> NavigationBodyDelivery {
            if (auto reader = service_worker_body_reader.reader.strong_ref())
                return reader.release_nonnull();
            return Empty {};
        });
}

bool stop_body_delivery(NavigationBodyDelivery const& body_delivery)
{
    return body_delivery.visit(
        [](Empty) {
            return false;
        },
        [](NonnullRefPtr<Fetch::Engine::NetworkTransportHandle> const& network_transport) {
            network_transport->post_stop();
            return true;
        },
        [](NonnullRefPtr<ServiceWorker::ResponseBodyReader> const& reader) {
            if (reader->has_finished())
                return false;
            reader->stop();
            return true;
        });
}

}
