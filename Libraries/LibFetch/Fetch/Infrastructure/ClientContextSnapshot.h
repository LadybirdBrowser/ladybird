/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Infrastructure/KeepaliveQuotaAccountant.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironment.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/MixedContent/ProhibitsMixedSecurityContexts.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerIds.h>

namespace Web::Fetch::Infrastructure {

enum class HasCrossSiteAncestor : u8 {
    No,
    Yes,
};

// What fetching reads from a settings object beside its environment.
struct SettingsObjectContext {
    URL::Origin origin;
    HasCrossSiteAncestor has_cross_site_ancestor { HasCrossSiteAncestor::No };
};

// What fetching reads from a request's client.
struct ClientContext {
    enum class GlobalKind : u8 {
        Window,
        Worker,
        Other,
    };

    enum class IsSecureContext : u8 {
        No,
        Yes,
    };

    // Whether the global object is a Window whose navigable is non-null and has no parent.
    enum class IsWindowOfATopLevelNavigable : u8 {
        No,
        Yes,
    };

    // Whether the global object is a Window whose associated Document is that of a decoded SVG image.
    enum class IsWindowOfADecodedSVGImage : u8 {
        No,
        Yes,
    };

    // Whether the global object is that of one of the browser's own pages, or of a worker that one of them created.
    enum class IsPartOfTheBrowser : u8 {
        No,
        Yes,
    };

    enum class IsServiceWorker : u8 {
        No,
        Yes,
    };

    URL::Origin origin;
    URL::Origin site_for_cookies;
    HTML::SerializedEnvironment environment;
    GlobalKind global_kind { GlobalKind::Other };
    IsWindowOfATopLevelNavigable is_window_of_a_top_level_navigable { IsWindowOfATopLevelNavigable::No };
    IsWindowOfADecodedSVGImage is_window_of_a_decoded_svg_image { IsWindowOfADecodedSVGImage::No };
    IsPartOfTheBrowser is_part_of_the_browser { IsPartOfTheBrowser::No };
    IsServiceWorker is_service_worker { IsServiceWorker::No };
    HasCrossSiteAncestor has_cross_site_ancestor { HasCrossSiteAncestor::No };
    HTML::CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability { HTML::CanUseCrossOriginIsolatedAPIs::No };
    IsSecureContext is_secure_context { IsSecureContext::No };
    MixedContent::ProhibitsMixedSecurityContexts prohibits_mixed_security_contexts { MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts };

    // The cache mode while loading of the associated Document, if the global object is a Window.
    HTTP::CacheMode cache_mode_while_loading { HTTP::CacheMode::Default };

    double time_origin { 0 };

    // The navigable of the Window that is the global object, if it has one and this process hosts the Window, and
    // that navigable's top-level traversable.
    Optional<HTML::CrossProcessId> navigable_id;
    Optional<HTML::CrossProcessId> top_level_traversable_id;

    // The associated Document of the Window that is the global object, if this process hosts the Window and the Hub
    // knows the Document.
    Optional<HTML::CrossProcessId> document_id;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    HTML::EnvironmentId id;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-active-service-worker
    Optional<ServiceWorker::ServiceWorkerId> active_service_worker;

    // The URL a "client" referrer is determined from, or none for no referrer.
    Optional<URL::URL> referrer_source;

    // The URL the content blocker treats as the source of a request that is not for a document.
    URL::URL content_blocker_source_url;

    // The URL that extensions are given for the document that makes the request.
    URL::URL web_request_document_url;

    NonnullRefPtr<KeepaliveQuotaAccountant> keepalive_quota_accountant;
};

// A request's client context, taken when the fetch started, or, for a client another process hosts, made from what
// that process serialized.
struct FETCH_API ClientContextSnapshot final : public AtomicRefCounted<ClientContextSnapshot>
    , public ClientContext {
    explicit ClientContextSnapshot(ClientContext context)
        : ClientContext(move(context))
    {
    }
};

// What fetching reads from a request's reserved client.
struct ReservedClientContext {
    using IsSecureContext = ClientContext::IsSecureContext;

    enum class TargetBrowsingContext : u8 {
        None,
        TopLevel,
        Nested,
    };

    // The active document of the parent of the target browsing context's navigable.
    struct Parent {
        Optional<URL::Origin> active_document_origin;
        HasCrossSiteAncestor active_document_has_cross_site_ancestor { HasCrossSiteAncestor::No };
    };

    // A reserved client that is an environment but not a settings object.
    struct Environment {
        TargetBrowsingContext target_browsing_context { TargetBrowsingContext::None };
        Optional<Parent> parent;
    };

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    HTML::EnvironmentId id;

    HTML::SerializedEnvironment environment;
    IsSecureContext is_secure_context { IsSecureContext::No };
    // A reserved client that is a settings object holds its settings object context.
    Variant<Environment, SettingsObjectContext> kind;
};

// A request's reserved client context as it was when the reserved client was set.
struct FETCH_API ReservedClientContextSnapshot final : public AtomicRefCounted<ReservedClientContextSnapshot>
    , public ReservedClientContext {
    explicit ReservedClientContextSnapshot(ReservedClientContext context)
        : ReservedClientContext(move(context))
    {
    }
};

}
