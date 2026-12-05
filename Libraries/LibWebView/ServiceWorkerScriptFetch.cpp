/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibFetch/Fetch/Engine/WholeBodyRead.h>
#include <LibFetch/Fetch/Fetching/RemoteClientContext.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/FetchBody.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibHTTP/Header.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/ServiceWorkerScriptFetch.h>

namespace WebView {

NonnullRefPtr<ServiceWorkerScriptFetch> ServiceWorkerScriptFetch::start(BrowsingSession& session, Job job, Client client, Function<void(Result)> on_complete)
{
    using Request = Web::Fetch::Infrastructure::Request;

    // https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
    // 1. Let request be a new request whose URL is url, client is fetchClient, destination is destination, initiator
    //    type is "other", mode is "same-origin", credentials mode is "same-origin", parser metadata is
    //    "not-parser-inserted", and whose use-URL-credentials flag is set.
    auto fetch_client = Web::HTML::RemoteEnvironmentSettings::create(client.settings);
    auto request = Request::create();
    request->set_url(job.script_url);
    request->set_client(fetch_client);
    request->set_destination(Request::Destination::ServiceWorker);
    request->set_initiator_type(Request::InitiatorType::Other);
    request->set_mode(Request::Mode::SameOrigin);
    request->set_credentials_mode(Request::CredentialsMode::SameOrigin);
    request->set_parser_metadata(Request::ParserMetadata::NotParserInserted);
    request->set_use_url_credentials(true);

    // 2. If performFetch was given, run performFetch with request, true, and with processResponseConsumeBody as defined
    //    below.

    // https://w3c.github.io/ServiceWorker/#update-algorithm
    // To perform the fetch hook given request, run the following steps:
    // 1. Append `Service-Worker`/`script` to request's header list.
    // NOTE: See the definition of the Service-Worker header in Appendix B: Extended HTTP headers.
    request->header_list()->append(HTTP::Header::isomorphic_encode("Service-Worker"sv, "script"sv));

    // 2. Set request's cache mode to "no-cache" if any of the following are true:
    //    - registration's update via cache mode is not "all".
    //    - job's force bypass cache flag is set.
    //    - FIXME: newestWorker is not null and registration is stale.
    if (job.update_via_cache != Web::ServiceWorker::ServiceWorkerUpdateViaCache::All || job.force_bypass_cache)
        request->set_cache_mode(HTTP::CacheMode::NoCache);

    // 3. Set request's service-workers mode to "none".
    request->set_service_workers_mode(Request::ServiceWorkersMode::None);

    // 4. If the isTopLevel flag is unset, then return the result of fetching request.
    // NB: The Hub fetches only the job's script, for which the flag is set.

    // 5. Set request's redirect mode to "error".
    request->set_redirect_mode(Request::RedirectMode::Error);

    // 6. Fetch request, and asynchronously wait to run the remaining steps as part of fetch's processResponse for the
    //    response response.
    // NB: The remaining steps are in process_response().

    request->set_traversable_for_user_prompts(Request::TraversableForUserPrompts::NoTraversable);
    request->set_policy_container(Web::HTML::create_a_policy_container_from_serialized_policy_container(client.settings.policy_container));
    Web::Fetch::Infrastructure::ClientContext client_context { *Web::Fetch::Fetching::snapshot_client_context(fetch_client) };
    client_context.navigable_id = client.navigable_id;
    client_context.top_level_traversable_id = client.top_level_traversable_id;
    request->set_client_snapshot(make_ref_counted<Web::Fetch::Infrastructure::ClientContextSnapshot>(move(client_context)));

    auto content_blocking = Application::the().content_blocking_enabled() ? NetworkLoader::ContentBlocking::Enabled : NetworkLoader::ContentBlocking::Disabled;
    auto network_loader = NetworkLoader::create(NetworkLoader::client_provider_for(session, {}), content_blocking, MayReadLocalFile::No);

    auto fetch = adopt_ref(*new ServiceWorkerScriptFetch(move(job), move(client), move(on_complete)));
    auto weak_fetch = fetch->make_weak_ptr();
    fetch->m_fetch = WebView::fetch(session, request, move(network_loader), FetchController::ResponseBody::Delivered, FetchController::ManualRedirects::NotProcessed,
        {
            .process_response = [weak_fetch](auto response, auto body) {
                if (auto fetch = weak_fetch.strong_ref())
                    fetch->process_response(move(response), move(body)); },
            .on_violation = [weak_fetch](auto violation) {
                if (auto fetch = weak_fetch.strong_ref())
                    fetch->report_violation(violation); },
            .on_transport_activity = {},
        });
    return fetch;
}

ServiceWorkerScriptFetch::ServiceWorkerScriptFetch(Job job, Client client, Function<void(Result)> on_complete)
    : m_job(move(job))
    , m_client(move(client))
    , m_on_complete(move(on_complete))
{
}

ServiceWorkerScriptFetch::~ServiceWorkerScriptFetch() = default;

void ServiceWorkerScriptFetch::report_violation(Web::ContentSecurityPolicy::RequestViolation const& violation)
{
    auto const* remote_client = violation.reported_to.get_pointer<Web::ContentSecurityPolicy::RequestViolation::RemoteClient>();
    if (m_cancelled || !remote_client || violation.effective_directive != Web::ContentSecurityPolicy::Directives::Names::WorkerSrc)
        return;
    if (m_client.report_violation)
        m_client.report_violation(Web::ContentSecurityPolicy::RemoteViolationDirective::WorkerSrc, remote_client->policy_index, violation.resource);
}

static ByteString join_path_segments_with_slashes(URL::URL const& url)
{
    StringBuilder builder;
    builder.append('/');
    builder.join('/', url.path_segments());
    return builder.to_byte_string();
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerScriptFetch::process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Web::Fetch::Engine::LocalBodyPresentation body)
{
    if (m_cancelled)
        return;

    // NB: These are the steps of the perform the fetch hook that run as part of fetch's processResponse.

    // 7. Extract a MIME type from the response's header list. If this MIME type (ignoring parameters) is not a
    //    JavaScript MIME type, then:
    auto mime_type = Web::Fetch::Infrastructure::extract_mime_type(response->header_list());
    if (!mime_type.has_value() || !mime_type->is_javascript()) {
        // 1. Invoke Reject Job Promise with job and "SecurityError" DOMException.
        // 2. Asynchronously complete these steps with a network error.
        complete(Web::ServiceWorker::ServiceWorkerJobError::SecurityError);
        return;
    }

    // 8. Let serviceWorkerAllowed be the result of get `Service-Worker-Allowed` from response's header list.
    // NOTE: See the definition of the Service-Worker-Allowed header in Appendix B: Extended HTTP headers.
    auto service_worker_allowed_bytes = response->header_list()->get("Service-Worker-Allowed"sv);

    // 9. If serviceWorkerAllowed is not null, then set serviceWorkerAllowed to the result of isomorphic decode
    //    serviceWorkerAllowed.
    Optional<Utf16String> service_worker_allowed;
    if (service_worker_allowed_bytes.has_value())
        service_worker_allowed = TextCodec::isomorphic_decode_to_utf16(*service_worker_allowed_bytes);

    // 10. Set policyContainer to the result of creating a policy container from a fetch response given response.
    // NB: The service worker's process creates it each time the worker is run, from the response that is stored.

    // 11. Let scopeURL be registration's scope url.
    auto const& scope_url = m_job.scope_url;

    // 12. Let maxScopeString be null.
    Optional<ByteString> max_scope_string;

    // 13. If serviceWorkerAllowed is null, then:
    if (!service_worker_allowed.has_value()) {
        // 1. Let resolvedScope be the result of parsing "./" using job's script url as the base URL.
        auto resolved_scope = URL::Parser::basic_parse("./"sv, m_job.script_url);

        // 2. Set maxScopeString to "/", followed by the strings in resolvedScope's path (including empty strings),
        //    separated from each other by "/".
        max_scope_string = join_path_segments_with_slashes(*resolved_scope);
    }
    // 14. Else:
    else {
        // 1. Let maxScope be the result of parsing serviceWorkerAllowed using job's script url as the base URL.
        auto max_scope = URL::Parser::basic_parse(service_worker_allowed->utf16_view(), m_job.script_url);

        // 2. If maxScope is failure, then:
        if (!max_scope.has_value()) {
            // 1. Asynchronously complete these steps with a network error.
            complete(Web::ServiceWorker::ServiceWorkerJobError::TypeError);
            return;
        }

        // 3. If maxScope's origin is job's script url's origin, then:
        if (max_scope->origin().is_same_origin(m_job.script_url.origin())) {
            // 1. Set maxScopeString to "/", followed by the strings in maxScope's path (including empty strings),
            //    separated from each other by "/".
            max_scope_string = join_path_segments_with_slashes(*max_scope);
        }
    }

    // 15. Let scopeString be "/", followed by the strings in scopeURL's path (including empty strings), separated from
    //     each other by "/".
    auto scope_string = join_path_segments_with_slashes(scope_url);

    // 16. If maxScopeString is null or scopeString does not start with maxScopeString, then:
    if (!max_scope_string.has_value() || !scope_string.starts_with(*max_scope_string)) {
        // 1. Invoke Reject Job Promise with job and "SecurityError" DOMException.
        // 2. Asynchronously complete these steps with a network error.
        complete(Web::ServiceWorker::ServiceWorkerJobError::SecurityError);
        return;
    }

    // 17. Let url be request's url.
    // 18. Set updatedResourceMap[url] to response.
    // FIXME: 19. If response's cache state is not "local", set registration's last update check time to the current
    //            time.
    // FIXME: 20. Set hasUpdatedResources to true if any of the following are true:
    //            - newestWorker is null.
    //            - newestWorker's script url is not url or newestWorker's type is not job's worker type.
    //            - newestWorker's script resource map[url]'s body is not byte-for-byte identical with response's body.
    // FIXME: 21. If hasUpdatedResources is false and newestWorker's classic scripts imported flag is set, then:

    // 22. Asynchronously complete these steps with response.
    // NB: The response's body is read for the processResponseConsumeBody steps of the script fetch.
    auto const* delivered_body = body.get_pointer<Web::Fetch::Engine::Delivered<Web::Fetch::Engine::NonNullLocalBodyHandle>>();
    if (!delivered_body) {
        process_response_consume_body(move(response), {});
        return;
    }
    if (auto const* bytes = delivered_body->handle().get_pointer<Core::ImmutableBytes>()) {
        process_response_consume_body(move(response), MUST(ByteBuffer::copy(bytes->bytes())));
        return;
    }
    auto const& channel = delivered_body->handle().get<NonnullRefPtr<Web::Fetch::Engine::FetchByteChannel>>();
    auto length = response->body().has_value() ? response->body()->length() : Optional<u64> {};
    Web::Fetch::Engine::read_whole_body(Web::Fetch::Infrastructure::ResponseBody { channel, length }, [weak_this = make_weak_ptr(), response = move(response)](Web::Fetch::Engine::WholeBodyReadResult result) mutable {
        auto self = weak_this.strong_ref();
        if (!self || self->m_cancelled)
            return;
        if (auto* bytes = result.get_pointer<ByteBuffer>())
            self->process_response_consume_body(move(response), move(*bytes));
        else
            self->process_response_consume_body(move(response), {});
    });
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
void ServiceWorkerScriptFetch::process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Optional<ByteBuffer> body_bytes)
{
    // 1. Set response to response's unsafe response.
    response = response->unsafe_response();

    if (body_bytes.has_value())
        m_fetch->did_read_response_body(response);

    // 2. If any of the following are true:
    //    - bodyBytes is null or failure; or
    //    - response's status is not an ok status,
    //    then run onComplete given null, and abort these steps.
    if (!body_bytes.has_value() || !Web::Fetch::Infrastructure::is_ok_status(response->status())) {
        complete(Web::ServiceWorker::ServiceWorkerJobError::TypeError);
        return;
    }

    // 3. If all of the following are true:
    //    - response's URL's scheme is an HTTP(S) scheme; and
    //    - the result of extracting a MIME type from response's header list is not a JavaScript MIME type,
    //    then run onComplete given null, and abort these steps.
    // NB: The perform the fetch hook rejected a response that has no JavaScript MIME type.

    // 4. Let sourceText be the result of UTF-8 decoding bodyBytes.
    // 5. Let script be the result of creating a classic script using sourceText, settingsObject, response's URL, and
    //    the default script fetch options.
    // 6. Run onComplete given script.
    // NB: The process that runs the service worker creates the script.
    complete(Script { move(response), body_bytes.release_value() });
}

void ServiceWorkerScriptFetch::complete(Result result)
{
    if (m_cancelled)
        return;

    // A fetch that completes before its response's body ends has no use for the rest of it.
    NonnullRefPtr protect = *this;
    auto on_complete = move(m_on_complete);
    cancel();
    if (on_complete)
        on_complete(move(result));
}

void ServiceWorkerScriptFetch::cancel()
{
    if (m_cancelled)
        return;
    m_cancelled = true;
    m_on_complete = nullptr;
    if (m_fetch)
        m_fetch->cancel();
}

}
