/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Forward.h>
#include <LibGC/Ptr.h>
#include <LibURL/Origin.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/Bindings/PerformanceNavigationTiming.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicy.h>
#include <LibWebCommon/HTML/CrossOriginIsolationMode.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigation-params
struct NavigationParams : GC::Cell {
    GC_CELL(NavigationParams, GC::Cell);
    GC_DECLARE_ALLOCATOR(NavigationParams);

    // null or a navigation ID
    Optional<Utf16String> id;

    // the navigable to be navigated
    GC::Ptr<LocalNavigable> navigable;

    DocumentInitialization initialization;
    GC::Ptr<Window> window_to_reuse;

    // a response that ultimately was navigated to (potentially a network error)
    GC::Ptr<Fetch::Infrastructure::ResponseView> response;

    // null or a fetch controller
    // AD-HOC: The fetch controller stays in the process that ran the navigation fetch. These navigation params carry
    //         its full timing info instead, or null if there was no fetch.
    RefPtr<Fetch::Infrastructure::FetchTimingInfo> fetch_timing_info { nullptr };

    // AD-HOC: The browsing context obtained for the new Document when the response arrived.
    GC::Ptr<BrowsingContext> browsing_context;

    // AD-HOC: The unsafe shared current time from before navigable's active document unloaded.
    Optional<double> unsafe_navigation_start_time;

    // A window environment reserved during the fetch takes over this target browsing context.
    GC::Ptr<BrowsingContext> reserved_environment_target_browsing_context;

    // null or an algorithm accepting a Document, once it has been created
    GC::Ptr<GC::Function<void(DOM::Document&)>> commit_early_hints { nullptr };

    // a policy container to use for the new Document
    RefPtr<PolicyContainer> policy_container;

    // a referrer policy, used in the internal ancestor origin objects list creation steps
    ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy { ReferrerPolicy::ReferrerPolicy::EmptyString };

    // a NavigationTimingType used for creating the navigation timing entry for the new Document
    Bindings::NavigationTimingType navigation_timing_type { Bindings::NavigationTimingType::Navigate };

    // a URL or null used to populate the new Document's about base URL
    Optional<URL::URL> about_base_url;

    // The network transport of the response's body, if this process adopted one.
    [[nodiscard]] RefPtr<Fetch::Engine::NetworkTransportHandle> body_delivery() const;

protected:
    void visit_edges(Visitor& visitor) override;

    NavigationParams(
        Optional<Utf16String> id,
        GC::Ptr<LocalNavigable> navigable,
        DocumentInitialization initialization,
        GC::Ref<Fetch::Infrastructure::ResponseView> response,
        RefPtr<PolicyContainer> policy_container,
        ReferrerPolicy::ReferrerPolicy iframe_element_referrer_policy,
        Bindings::NavigationTimingType navigation_timing_type,
        Optional<URL::URL> about_base_url)
        : id(move(id))
        , navigable(navigable)
        , initialization(move(initialization))
        , response(response)
        , policy_container(policy_container)
        , iframe_element_referrer_policy(iframe_element_referrer_policy)
        , navigation_timing_type(navigation_timing_type)
        , about_base_url(move(about_base_url))
    {
    }
};

// Returns whether a network transport was stopped.
WEB_API bool stop_body_delivery(RefPtr<Fetch::Engine::NetworkTransportHandle> const&);

}
