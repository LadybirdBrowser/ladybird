/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWebView/DownloadRequestContext.h>
#include <LibWebView/PartitionedRequestServerClient.h>

namespace WebView {

using Web::Fetch::Infrastructure::ClientContext;
using Web::Fetch::Infrastructure::ClientContextSnapshot;
using Web::Fetch::Infrastructure::HasCrossSiteAncestor;
using Web::Fetch::Infrastructure::KeepaliveQuotaAccountant;
using Web::Fetch::Infrastructure::Request;
using Web::Fetch::Infrastructure::ReservedClientContext;
using Web::Fetch::Infrastructure::ReservedClientContextSnapshot;

static NonnullRefPtr<Request> copy_without_body(Request const& request)
{
    auto copy = request.clone();
    copy->set_body(Empty {});
    return copy;
}

static NonnullRefPtr<Request> request_of_the_browser(URL::URL url)
{
    auto request = Request::create();
    request->set_url(move(url));
    return request;
}

static URL::Origin origin_of_site(Optional<Utf16String> const& site)
{
    if (site.has_value()) {
        if (auto url = URL::Parser::basic_parse(site->to_utf8()); url.has_value())
            return url->origin();
    }
    return URL::Origin::create_opaque();
}

static NonnullRefPtr<Request> restore_request(DownloadRequestContext::Saved const& saved, URL::URL url, HTTP::Cookie::SameSiteStatus same_site_status)
{
    auto request = request_of_the_browser(url);
    if (!saved.is_started_by_page)
        return request;

    auto is_same_site = same_site_status == HTTP::Cookie::SameSiteStatus::SameSite;
    auto is_top_level_navigation = saved.same_site_context.is_top_level_navigation;
    auto initiator_origin = is_same_site ? url.origin() : URL::Origin::create_opaque();
    auto has_cross_site_ancestor = saved.has_cross_site_ancestor ? HasCrossSiteAncestor::Yes : HasCrossSiteAncestor::No;
    Web::HTML::SerializedEnvironment environment {
        .creation_url = url,
        .top_level_creation_url = {},
        .top_level_origin = origin_of_site(saved.top_level_site),
    };

    if (saved.has_fixed_same_site_status)
        request->set_reloaded_document_same_site_status(same_site_status);
    if (!saved.same_site_context.is_safe_method)
        request->set_method("POST"sv);

    if (is_top_level_navigation) {
        request->set_mode(Request::Mode::Navigate);
        request->set_destination(Request::Destination::Document);
    } else if (saved.is_subframe_document) {
        request->set_mode(Request::Mode::Navigate);
        request->set_destination(Request::Destination::IFrame);
        request->set_reserved_client_snapshot(make_ref_counted<ReservedClientContextSnapshot>(ReservedClientContext {
            .id = {},
            .environment = environment,
            .kind = ReservedClientContext::Environment {
                .target_browsing_context = ReservedClientContext::TargetBrowsingContext::Nested,
                .parent = ReservedClientContext::Parent {
                    .active_document_origin = origin_of_site(saved.parent_site),
                    .active_document_has_cross_site_ancestor = has_cross_site_ancestor,
                },
            },
        }));
    }

    request->set_client_snapshot(make_ref_counted<ClientContextSnapshot>(ClientContext {
        .origin = origin_of_site(saved.frame_site),
        .site_for_cookies = move(initiator_origin),
        .environment = move(environment),
        .has_cross_site_ancestor = has_cross_site_ancestor,
        .navigable_id = {},
        .top_level_traversable_id = {},
        .document_id = {},
        .id = {},
        .active_service_worker = {},
        .referrer_source = {},
        .content_blocker_source_url = {},
        .web_request_document_url = {},
        .keepalive_quota_accountant = KeepaliveQuotaAccountant::create(),
    }));
    return request;
}

DownloadRequestContext::DownloadRequestContext(URL::URL url)
    : m_original_request(request_of_the_browser(move(url)))
    , m_request(m_original_request->clone())
{
}

DownloadRequestContext::DownloadRequestContext(Request const& request)
    : m_original_request(copy_without_body(request))
    , m_request(m_original_request->clone())
{
}

DownloadRequestContext::DownloadRequestContext(Saved const& saved, URL::URL original_url, URL::URL current_url)
    : m_original_request(restore_request(saved, move(original_url), saved.original_same_site_status))
    , m_request(restore_request(saved, move(current_url), saved.same_site_context.status))
{
}

DownloadRequestContext::DownloadRequestContext(DownloadRequestContext const& other)
    : m_original_request(other.m_original_request)
    , m_request(other.m_request->clone())
{
}

DownloadRequestContext::DownloadRequestContext(DownloadRequestContext&&) = default;
DownloadRequestContext& DownloadRequestContext::operator=(DownloadRequestContext&&) = default;
DownloadRequestContext::~DownloadRequestContext() = default;

void DownloadRequestContext::set_current_url(URL::URL const& url)
{
    if (!m_request->current_url().equals(url, URL::ExcludeFragment::Yes))
        m_request->url_list().append(url);
}

void DownloadRequestContext::start_over()
{
    m_request = m_original_request->clone();
}

HTTP::Cookie::SameSiteContext DownloadRequestContext::same_site_context() const
{
    return m_request->same_site_context();
}

Optional<HTTP::NetworkIsolationKey> DownloadRequestContext::network_isolation_key() const
{
    if (is_started_by_page())
        return Web::Fetch::Infrastructure::determine_the_network_partition_key(*m_request);
    return first_party_network_isolation_key(m_request->current_url());
}

bool DownloadRequestContext::is_started_by_page() const
{
    return m_request->client_snapshot() || m_request->reserved_client_snapshot() || m_request->mode() == Request::Mode::Navigate;
}

bool DownloadRequestContext::may_include_credentials() const
{
    return network_isolation_key().has_value();
}

DownloadRequestContext::Saved DownloadRequestContext::save() const
{
    Saved saved {
        .is_started_by_page = is_started_by_page(),
        .same_site_context = same_site_context(),
        .original_same_site_status = m_original_request->same_site_status(),
        .has_fixed_same_site_status = !m_request->client_snapshot() || m_request->reloaded_document_same_site_status().has_value(),
    };
    if (auto key = network_isolation_key(); key.has_value() && saved.is_started_by_page && !saved.same_site_context.is_top_level_navigation) {
        saved.top_level_site = move(key->top_level_site);
        saved.frame_site = move(key->frame_site);
        saved.is_subframe_document = key->is_subframe_document;
        saved.has_cross_site_ancestor = key->has_cross_site_ancestor;
        if (saved.is_subframe_document) {
            auto const* environment = m_request->reserved_client_snapshot()->kind.get_pointer<ReservedClientContext::Environment>();
            if (environment && environment->parent.has_value()) {
                auto const& parent = *environment->parent;
                if (parent.active_document_origin.has_value())
                    saved.parent_site = URL::Site::serialize_for_partitioning(*parent.active_document_origin);
                saved.has_cross_site_ancestor = parent.active_document_has_cross_site_ancestor == HasCrossSiteAncestor::Yes;
            }
        }
    }
    return saved;
}

}
