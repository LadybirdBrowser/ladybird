/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibFetch/HTML/WorkerScriptRequests.h>
#include <LibIPC/File.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

WorkerAgentManager& WorkerAgentManager::the()
{
    static auto& manager = *new WorkerAgentManager;
    return manager;
}

// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworker
// NB: The owner names outside settings, an environment its page hosts, and the request carries the settings that the
//     Hub built from its records of them.
WorkerAgentManager::StartedWorkerAgent WorkerAgentManager::start_worker_agent(WebContentClient& owner_client, Web::PageId page_id, CanonicalEnvironmentSettingsObject const& outside_settings, Web::HTML::WorkerAgentStartRequest request)
{
    auto owner = Owner {
        .client = owner_client,
        .page_id = page_id,
        .token = request.owner_token,
    };
    auto is_private = owner_client.is_private();

    // NB: The process of a dedicated worker's owner starts it, and only registers it here.
    if (request.agent_type != Web::HTML::AgentType::SharedWorker)
        return {};

    // 8. Let callerIsSecureContext be true if outsideSettings is a secure context; otherwise, false.
    auto caller_is_secure_context = outside_settings.is_secure_context();

    // 9. Let outsideStorageKey be the result of running obtain a storage key for non-storage purposes given
    //    outsideSettings.
    auto outside_storage_key = obtain_a_storage_key_for_non_storage_purposes(outside_settings);

    // 11. Enqueue the following steps to the shared worker manager:

    // 11.1. Let workerGlobalScope be null.
    WorkerAgent* worker_global_scope = nullptr;

    // 11.2. For each scope in the list of all SharedWorkerGlobalScope objects:
    //       1. If all of the following are true:
    //          - scope's constructor storage key equals outsideStorageKey;
    //          - scope's closing flag is false;
    //          - scope's constructor URL equals urlRecord; and
    //          - scope's name equals options["name"],
    //          then:
    //          1. Set workerGlobalScope to scope.
    //          2. Break.
    SharedWorkerKey key {
        .session_id = owner_client.session().id(),
        .storage_key = move(outside_storage_key),
        .url = request.url,
        .name = Utf16String::from_utf8(request.name),
        .top_level_site = network_isolation_top_level_site(outside_settings),
        .has_cross_site_ancestor = outside_settings.has_cross_site_ancestor(),
    };
    if (auto agent_id = m_shared_workers.get(key); agent_id.has_value()) {
        if (auto agent = m_agents.find(*agent_id); agent != m_agents.end() && !agent->value.closing)
            worker_global_scope = &agent->value;
        else
            m_shared_workers.remove(key);
    }

    // 11.3. If workerGlobalScope is not null, but the user agent has been configured to disallow communication between
    //       the worker represented by the workerGlobalScope and the scripts whose settings object is outsideSettings,
    //       then set workerGlobalScope to null.
    // NB: The key holds what keeps a worker and an owner apart, so step 11.2 does not find such a worker.

    // 11.4. If workerGlobalScope is not null, and any of the following are true:
    //       - workerGlobalScope's type is not equal to options["type"];
    //       - workerGlobalScope's credentials is not equal to options["credentials"]; or
    //       - workerGlobalScope's extended lifetime is not equal to options["extendedLifetime"],
    //       then:
    if (worker_global_scope
        && (worker_global_scope->worker_type != request.type
            || worker_global_scope->credentials != request.credentials
            || worker_global_scope->extended_lifetime != request.extended_lifetime)) {
        // 1. Queue a global task on the DOM manipulation task source given worker's relevant global object to fire an
        //    event named error at worker.
        // NB: The owner queues the task when it gets no agent back.

        // 2. Abort these steps.
        return {};
    }

    // 11.5. If workerGlobalScope is not null:
    if (worker_global_scope) {
        // 1. Let insideSettings be workerGlobalScope's relevant settings object.
        auto const& inside_settings = *worker_global_scope->client->inside_settings();

        // 2. Let workerIsSecureContext be true if insideSettings is a secure context; otherwise, false.
        auto worker_is_secure_context = inside_settings.is_secure_context();

        // 3. If workerIsSecureContext is not callerIsSecureContext:
        if (worker_is_secure_context != caller_is_secure_context) {
            // 1. Queue a global task on the DOM manipulation task source given worker's relevant global object to fire
            //    an event named error at worker.
            // NB: The owner queues the task when it gets no agent back.

            // 2. Abort these steps.
            return {};
        }

        // 4. Associate worker with workerGlobalScope.
        // 5. Let insidePort be a new MessagePort in insideSettings's realm.
        // 6. Entangle outsidePort and insidePort.
        // 7. Queue a global task on the DOM manipulation task source given workerGlobalScope to fire an event named
        //    connect at workerGlobalScope, using MessageEvent, with the data attribute initialized to the empty string,
        //    the ports attribute initialized to a new frozen array containing only insidePort, and the source attribute
        //    initialized to insidePort.
        // NB: The worker's process does this, and appends to its own owner set.
        auto serialized_outside_settings = outside_settings.serialize(request.outside_settings);
        if (auto& pending_start = worker_global_scope->pending_start; pending_start.has_value())
            pending_start->waiting_connections.append({ .outside_port = move(request.outside_port), .outside_settings = move(serialized_outside_settings) });
        else
            worker_global_scope->client->async_connect_shared_worker(move(request.outside_port), move(serialized_outside_settings));

        // 8. Append the relevant owner to add given outsideSettings to workerGlobalScope's owner set.
        worker_global_scope->owners.append(owner);
        worker_global_scope->extended_lifetime_timer = nullptr;

        return { worker_global_scope->id, {}, worker_global_scope->client->host() == &owner_client };
    }

    if (has_reached_worker_limit(is_private, outside_settings))
        return {};

    // 11.6. Otherwise, in parallel, run a worker given worker, urlRecord, outsideSettings, outsidePort, and options.
    // AD-HOC: A shared worker's thread is in the process of the owner that starts it, if that process may host it, and
    //         otherwise in a process of its own.
    auto agent_id = ++m_next_agent_id;
    RefPtr<WebContentClient> host;
    if (owner_process_may_host_shared_worker(owner, outside_settings))
        host = owner_client;
    bool const host_has_only_this_worker = !host;
    Optional<IPC::ChannelEnd<WebWorkerServerEndpoint>> worker_end;
    auto client_or_error = [&]() -> ErrorOr<NonnullRefPtr<WebWorkerClient>> {
        auto channel = TRY((IPC::create_channel<WebWorkerClientEndpoint, WebWorkerServerEndpoint>()));
        if (host_has_only_this_worker) {
            host = TRY(Application::the().launch_web_content_process_without_page(owner_client.session()));
            host->async_start_worker_thread(move(channel.second), request.agent_type);
        } else {
            worker_end = move(channel.second);
        }
        return create_worker_client(channel.first, agent_id, request.agent_type, *host, [&](RequestServerSiteBindings& bindings) {
            bindings.bind_sites_of(owner_client.request_server_site_bindings());
        });
    }();
    // A worker the system cannot give a thread fails to load, as one whose script cannot be fetched does.
    if (client_or_error.is_error()) {
        dbgln("Unable to start a worker: {}", client_or_error.error());
        if (host_has_only_this_worker && host)
            host->close_server_if_unused();
        return {};
    }
    auto client = client_or_error.release_value();

    Vector<Owner> owners;
    owners.append(owner);

    WorkerAgent agent {
        .id = agent_id,
        .client = client,
        .worker_type = request.type,
        .credentials = request.credentials,
        .extended_lifetime = request.extended_lifetime,
        .extended_lifetime_timer = {},
        .shared_worker_key = move(key),
        .owners = move(owners),
        .script_fetch = {},
        .pending_start = {},
        .outside_settings_owner = owner,
    };
    m_shared_workers.set(agent.shared_worker_key, agent_id);
    m_agents.set(agent_id, move(agent));

    set_up_worker(*client, request, outside_settings, owner_client.may_read_local_files());
    auto serialized_outside_settings = outside_settings.serialize(request.outside_settings);
    run_a_shared_worker(owner_client.session(), m_agents.find(agent_id)->value, move(request), move(serialized_outside_settings), host_has_only_this_worker);

    // NB: The task manager lists a process with the site of its pages. One that has none left only runs on for its shared
    //     workers, so it goes by the site of their origin.
    if (auto process = Application::process_manager().find_child(client->child_id()); process.has_value()) {
        if (auto const& worker_origin = client->inside_settings()->origin(); !worker_origin.is_opaque() && !worker_origin.is_file_origin())
            process->set_site_url(URL::Parser::basic_parse(worker_origin.serialize()));
    }

    return { agent_id, move(worker_end), !host_has_only_this_worker };
}

// NB: The owner names outside settings, an environment it hosts.
void WorkerAgentManager::register_dedicated_worker(WebContentClient& owner_client, CanonicalEnvironmentSettingsObject const& outside_settings, Web::HTML::WorkerAgentStartRequest request, IPC::ChannelEnd<WebWorkerClientEndpoint> end)
{
    DedicatedWorkerOwner owner {
        .is_private = owner_client.is_private(),
        .process = owner_client,
        .request_server_site_bindings = owner_client.request_server_site_bindings(),
        .may_read_local_files = owner_client.may_read_local_files(),
    };
    register_dedicated_worker(owner, outside_settings, move(request), move(end));
}

void WorkerAgentManager::register_dedicated_worker(WebWorkerClient& owner_client, CanonicalWorkerEnvironmentSettingsObject const& outside_settings, Web::HTML::WorkerAgentStartRequest request, IPC::ChannelEnd<WebWorkerClientEndpoint> end)
{
    auto host = owner_client.host();
    if (!host)
        return;
    DedicatedWorkerOwner owner {
        .is_private = owner_client.is_private(),
        .process = *host,
        .request_server_site_bindings = owner_client.request_server_site_bindings(),
        .may_read_local_files = owner_client.may_read_local_files(),
    };
    register_dedicated_worker(owner, outside_settings, move(request), move(end));
}

// NB: A worker that is not taken up here loses its connection before it starts, and its owner fires an error at it.
void WorkerAgentManager::register_dedicated_worker(DedicatedWorkerOwner const& owner, CanonicalEnvironmentSettingsObject const& outside_settings, Web::HTML::WorkerAgentStartRequest request, IPC::ChannelEnd<WebWorkerClientEndpoint> end)
{
    if (request.agent_type != Web::HTML::AgentType::DedicatedWorker)
        return;

    if (has_reached_worker_limit(owner.is_private, outside_settings))
        return;

    auto client_or_error = [&]() -> ErrorOr<NonnullRefPtr<WebWorkerClient>> {
        return create_worker_client(end, 0, Web::HTML::AgentType::DedicatedWorker, owner.process, [&](RequestServerSiteBindings& bindings) {
            bindings.bind_sites_of(owner.request_server_site_bindings);
        });
    }();
    if (client_or_error.is_error()) {
        dbgln("Unable to start a dedicated worker: {}", client_or_error.error());
        return;
    }

    auto client = client_or_error.release_value();
    set_up_worker(*client, request, outside_settings, owner.may_read_local_files);
    auto serialized_outside_settings = outside_settings.serialize(request.outside_settings);
    start_worker(*client, move(request), serialized_outside_settings, false, Web::HighResolutionTime::unsafe_shared_current_time(), {});
}

// NB: A top-level site may run only so many workers at once, wherever its documents and workers start them. An opaque
//     top-level origin is a site of its own. A worker counts until its thread is gone, and one whose creator's browsing
//     context has been discarded, leaving it no top-level origin, does not start.
bool WorkerAgentManager::has_reached_worker_limit(IsPrivate is_private, CanonicalEnvironmentSettingsObject const& outside_settings) const
{
    return has_reached_worker_limit(is_private, outside_settings.top_level_origin());
}

bool WorkerAgentManager::has_reached_worker_limit(IsPrivate is_private, Optional<URL::Origin> const& top_level_origin) const
{
    if (!top_level_origin.has_value())
        return true;
    size_t worker_count_of_top_level_site = 0;
    for (auto const& client : m_clients) {
        auto const& worker_top_level_origin = client->top_level_origin();
        if (client->is_private() == is_private && worker_top_level_origin.has_value() && worker_top_level_origin->is_same_site(*top_level_origin))
            ++worker_count_of_top_level_site;
    }
    return worker_count_of_top_level_site >= Web::HTML::maximum_worker_count;
}

ErrorOr<NonnullRefPtr<WebWorkerClient>> WorkerAgentManager::create_worker_client(IPC::ChannelEnd<WebWorkerClientEndpoint> const& end, Web::HTML::WorkerAgentId agent_id, Web::HTML::AgentType agent_type, WebContentClient& host, Function<void(RequestServerSiteBindings&)> const& bind_sites)
{
    // A worker belongs to the browsing session of the process its thread runs in.
    auto& session = host.session();
    auto client = TRY(end.connect<WebWorkerClient>(session, agent_id, agent_type));
    client->set_host(host);

    // A worker makes its requests for the sites its owner makes them for, and a service worker for the partition of
    // its registration.
    bind_sites(client->request_server_site_bindings());

    // The worker's requests go through the RequestServers of the sites it is bound to.
    TRY(client->request_server_site_bindings().connect(session));
    client->async_set_site_compatibility_data(Application::the().site_compatibility_data());
    client->async_set_permission_snapshot(session.permission_manager->snapshot_for({}));
    // The User-Agent string, the navigator compatibility mode, and the preferred languages live in this process.
    // Pages get them through their view; a worker gets the same values here, so its navigator never contradicts
    // the page's.
    client->async_set_user_agent(Application::the().user_agent_string());
    client->async_set_navigator_compatibility_mode(Application::the().navigator_compatibility_mode());
    client->async_set_preferred_languages(Application::settings().languages());

    m_clients.append(client);
    host.did_change_activity();
    return client;
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#dedicated-and-shared-requests
static URL::Origin worker_site_for_cookies(URL::Origin const& worker_origin, ReadonlySpan<URL::Origin> document_sites_for_cookies)
{
    // 1. Let site be worker's origin.
    auto const& site = worker_origin;

    // 2. For each document in worker's Documents:
    for (auto const& document_site : document_sites_for_cookies) {
        // 1. Let document-site be document's "site for cookies" (as defined in Section 5.2.1).
        // 2. If document-site is not same-site with site, return an origin set to an opaque origin.
        if (!document_site.is_same_site(site)) {
            return URL::Origin::create_opaque();
        }
    }

    // 3. Return site.
    return site;
}

// https://w3c.github.io/webappsec-mixed-content/#categorize-settings-object
static Web::MixedContent::ProhibitsMixedSecurityContexts does_worker_prohibit_mixed_security_contexts(URL::Origin const& worker_origin, Web::MixedContent::ProhibitsMixedSecurityContexts outside_settings_prohibits_mixed_security_contexts)
{
    // 1. If settings' origin is a potentially trustworthy origin, then return "Prohibits Mixed Security Contexts".
    // INTEROP: As in other browsers, the origin of a WebExtension does not prohibit them by itself, and a worker of an
    //          extension is restricted as its owner is.
    if (!worker_origin.is_opaque() && URL::is_extension_scheme(worker_origin.scheme().value_or({})))
        return outside_settings_prohibits_mixed_security_contexts;
    if (Web::SecureContexts::is_origin_potentially_trustworthy(worker_origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;

    // 2. If settings' global object is a window, then:
    // NB: A worker's is not.

    // 3. Return "Does Not Restrict Mixed Security Contexts".
    return Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts;
}

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers:concept-settings-object-has-cross-site-ancestor
static bool worker_has_cross_site_ancestor(bool outside_settings_has_cross_site_ancestor, URL::URL const& worker_url)
{
    // 1. If outside settings's has cross-site ancestor is true, then return true.
    if (outside_settings_has_cross_site_ancestor) {
        return true;
    }

    // 2. If worker global scope's url's scheme is "data", then return true.
    if (worker_url.scheme() == "data"sv) {
        return true;
    }

    // 3. Return false.
    return false;
}

// https://html.spec.whatwg.org/multipage/workers.html#set-up-a-worker-environment-settings-object
// NB: The worker's process sets up its own settings object with the origin and id of this one, and holds the realm.
NonnullOwnPtr<CanonicalWorkerEnvironmentSettingsObject> WorkerAgentManager::set_up_a_worker_environment_settings_object(Web::HTML::WorkerAgentStartRequest const& request, CanonicalEnvironmentSettingsObject const& outside_settings)
{
    // 1. Let realm be the value of execution context's Realm component.
    // 2. Let worker global scope be realm's global object.

    // 3. Let origin be a unique opaque origin if worker global scope's url's scheme is "data"; otherwise outside
    //    settings's origin.
    auto origin = request.url.scheme() == "data"sv ? URL::Origin::create_opaque() : outside_settings.origin();

    // NB: The "site for cookies" of a worker that owns this one already stands for the Documents of that worker. Every
    //     later owner of a shared worker would give the same result, as its SharedWorkerKey decides it.
    // AD-HOC: A shared worker without owners keeps this result, for which the steps would return the worker's origin.
    auto owner_site_for_cookies = outside_settings.site_for_cookies();
    auto site_for_cookies = worker_site_for_cookies(origin, { &owner_site_for_cookies, 1 });
    auto prohibits_mixed_security_contexts = does_worker_prohibit_mixed_security_contexts(origin, outside_settings.prohibits_mixed_security_contexts());

    // 4. Let settings object be a new environment settings object whose algorithms are defined as follows:
    // NB: A worker is a secure context if the first of its owners is, which is the owner that starts it.
    CanonicalWorkerEnvironmentSettingsObject::Records records {
        .origin = move(origin),
        .creation_url = {},
        .top_level_origin = {},
        .has_cross_site_ancestor = worker_has_cross_site_ancestor(outside_settings.has_cross_site_ancestor(), request.url),
        .is_secure_context = outside_settings.is_secure_context(),
        .is_part_of_the_browser = outside_settings.is_part_of_the_browser(),
        .prohibits_mixed_security_contexts = prohibits_mixed_security_contexts,
        .site_for_cookies = move(site_for_cookies),
    };
    if (records.origin.is_same_origin(outside_settings.origin()))
        records.isolation_key = outside_settings.isolation_key();

    // 5. Set settings object's id to a new unique opaque string, creation URL to worker global scope's url, top-level
    //    creation URL to null, target browsing context to null, and active service worker to null.
    auto id = Web::HTML::EnvironmentId::generate();
    records.creation_url = request.url;

    // 6. If worker global scope is a DedicatedWorkerGlobalScope object, then set settings object's top-level origin to
    //    outside settings's top-level origin.
    // 7. Otherwise, set settings object's top-level origin to an implementation-defined value.
    // NB: As storage partitioning in other browsers does, a shared worker takes the top-level origin of the outside
    //     settings it is created for, too.
    records.top_level_origin = outside_settings.top_level_origin();

    // 8. Set realm's [[HostDefined]] field to settings object.

    // 9. Return settings object.
    return make<CanonicalWorkerEnvironmentSettingsObject>(move(records), move(id));
}

void WorkerAgentManager::set_up_worker(WebWorkerClient& client, Web::HTML::WorkerAgentStartRequest& request, CanonicalEnvironmentSettingsObject const& outside_settings, bool owner_may_read_local_files)
{
    auto session = client.session();
    // NB: Only a worker of the entry's own origin can fetch the script, so no other keeps the entry or learns its token.
    Function<bool(URL::Origin const&)> const owner_may_have_entries_of = [&](URL::Origin const& entry_origin) {
        return Web::FileAPI::check_for_same_partition_blob_url_usage(entry_origin, outside_settings.origin());
    };
    auto script_entry = rebind_blob_url_entry_named_by_process(session ? session->blob_url_store.ptr() : nullptr, request.url, owner_may_have_entries_of);
    if (script_entry.has_value() && !owner_may_have_entries_of(script_entry->origin))
        request.url.set_blob_url_entry({});

    auto inside_settings = set_up_a_worker_environment_settings_object(request, outside_settings);
    inside_settings->set_outside_settings_id(outside_settings.id());
    inside_settings->set_execution_ready_flag(false);
    auto environment_id = inside_settings->id();
    auto inside_origin = inside_settings->origin();

    // NB: A worker reads local files as its owner does. A worker of a file origin that local file content starts is
    //     local file content too.
    auto may_read_local_files = inside_origin.is_file_origin() && owner_may_read_local_files;
    client.set_inside_settings(move(inside_settings), may_read_local_files);

    // NB: The worker's URL was parsed with its blob URL entry, so revoking the URL must not stop the worker from
    //     fetching its script.
    if (auto session = client.session())
        client.keep_script_blob_url_until_script_loads(BlobURLHandle::for_url(session->blob_url_store.ptr(), request.url));

    // https://w3c.github.io/ServiceWorker/#control-and-use-worker-client
    // When the fetch is routed through HTTP fetch, the worker client's active service worker is set to the result of
    // the service worker registration matching. Otherwise, if the worker client's origin is an opaque origin, or the
    // request's URL is a blob URL and the worker client's origin is not the same as the origin of the last item in the
    // worker client's global object's owner set, the worker client's active service worker is set to null. Otherwise,
    // it is set to the active service worker of the environment settings object of the last item in the worker client's
    // global object's owner set.
    // NB: The owner that starts the worker is the last item of its owner set.
    if (!Web::Fetch::Infrastructure::is_http_or_https_scheme(request.url.scheme()) && !inside_origin.is_opaque()
        && (request.url.scheme() != "blob"sv || inside_origin.is_same_origin(outside_settings.origin())))
        (void)ServiceWorkerRegistry::client_inherits_active_service_worker(environment_id, outside_settings.id());
}

void WorkerAgentManager::start_worker(WebWorkerClient& client, Web::HTML::WorkerAgentStartRequest request, Web::HTML::SerializedEnvironmentSettingsObject const& outside_settings, bool has_process_to_itself, Web::HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, Optional<Web::HTML::WorkerScriptResponse> script_response)
{
    auto const& inside_settings = *client.inside_settings();
    auto active_service_worker = ServiceWorkerRegistry::active_service_worker_of_client(inside_settings.id());
    client.async_start_worker(request.url, request.type, request.credentials, request.name, move(request.outside_port), outside_settings, request.agent_type, inside_settings.origin(), inside_settings.id(), has_process_to_itself, unsafe_worker_creation_time, move(active_service_worker), move(script_response));
}

static NonnullRefPtr<Web::Fetch::Infrastructure::ReservedClientContextSnapshot const> snapshot_reserved_client(CanonicalWorkerEnvironmentSettingsObject const& settings)
{
    using Context = Web::Fetch::Infrastructure::ReservedClientContext;

    return make_ref_counted<Web::Fetch::Infrastructure::ReservedClientContextSnapshot>(Context {
        .id = settings.id(),
        .environment = {
            .creation_url = *settings.creation_url(),
            .top_level_creation_url = settings.top_level_creation_url(),
            .top_level_origin = settings.top_level_origin(),
        },
        .is_secure_context = settings.is_secure_context() ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .kind = Web::Fetch::Infrastructure::SettingsObjectContext {
            .origin = settings.origin(),
            .has_cross_site_ancestor = settings.has_cross_site_ancestor() ? Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes : Web::Fetch::Infrastructure::HasCrossSiteAncestor::No,
        },
    });
}

// https://whatpr.org/html/12837/workers.html#run-a-worker
void WorkerAgentManager::run_a_shared_worker(BrowsingSession& session, WorkerAgent& agent, Web::HTML::WorkerAgentStartRequest start_request, Web::HTML::SerializedEnvironmentSettingsObject outside_settings, bool has_process_to_itself)
{
    using Request = Web::Fetch::Infrastructure::Request;

    // 1. Let is shared be true if worker is a SharedWorker object, and false otherwise.
    // NB: Only shared workers fetch their main script in the Hub.

    // 2. Let unsafeWorkerCreationTime be the unsafe shared current time.
    auto unsafe_worker_creation_time = Web::HighResolutionTime::unsafe_shared_current_time();

    // 3. Let topLevelOrigin be outside settings's top-level origin if is shared is false; otherwise an
    //    implementation-defined value.
    // 4. Let reservedEnvironment be a new environment with the following fields:
    // NB: The Hub's record of inside settings stands for reservedEnvironment.
    auto const& reserved_environment = *agent.client->inside_settings();

    // 5. Let destination be "sharedworker" if is shared is true, and "worker" otherwise.
    auto destination = Request::Destination::SharedWorker;

    // 6. Let request be null.
    // 7. If options["type"] is "classic", then set request to the result of creating a classic worker script request
    //    given url, outside settings, and destination.
    // 8. Otherwise:
    //    1. Let moduleFetchOptions be a script fetch options whose cryptographic nonce is the empty string, integrity
    //       metadata is the empty string, parser metadata is "not-parser-inserted", credentials mode is
    //       options["credentials"], referrer policy is the empty string, and fetch priority is "auto".
    //    2. Set request to the result of creating a module script request given url, outside settings, destination,
    //       moduleFetchOptions, "client", "javascript-or-wasm", and true.
    auto fetch_client = Web::HTML::RemoteEnvironmentSettings::create(outside_settings);
    auto request = start_request.type == Web::HTML::WorkerType::Classic
        ? Web::HTML::create_a_classic_worker_script_request(start_request.url, move(fetch_client), destination)
        : Web::HTML::create_a_module_worker_script_request(start_request.url, move(fetch_client), destination, static_cast<Request::CredentialsMode>(start_request.credentials));

    // 9. Set request's reserved client to reservedEnvironment.
    request->set_reserved_client_snapshot(snapshot_reserved_client(reserved_environment));

    // 10. Fetch request with processResponseConsumeBody set to the following steps given response response and null,
    //     failure, or a byte sequence bodyBytes:
    agent.script_fetch = SharedWorkerScriptFetch::start(session, agent.client, move(request),
        {
            .report_violation = [this, agent_id = agent.id](u64 policy_index, String effective_directive, URL::URL resource) { worker_did_report_outside_settings_content_security_policy_violation(agent_id, policy_index, move(effective_directive), move(resource)); },
            .process_response_consume_body = [this, agent_id = agent.id](auto response, auto body_bytes) { process_shared_worker_script_response(agent_id, move(response), move(body_bytes)); },
        });
    agent.pending_start = PendingStart {
        .start_request = move(start_request),
        .outside_settings = move(outside_settings),
        .has_process_to_itself = has_process_to_itself,
        .unsafe_worker_creation_time = unsafe_worker_creation_time,
    };
}

// https://whatpr.org/html/12837/workers.html#run-a-worker
void WorkerAgentManager::process_shared_worker_script_response(Web::HTML::WorkerAgentId agent_id, NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response, Optional<Web::HTML::WorkerScriptBody> body_bytes)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end() || maybe_agent->value.closing)
        return;

    // 1. If bodyBytes is null or failure, or response's status is not an ok status, then:
    auto const& unsafe_response = *response->unsafe_response();
    if (!body_bytes.has_value() || !Web::Fetch::Infrastructure::is_ok_status(unsafe_response.status())) {
        // 1. Queue a global task on the DOM manipulation task source given worker's relevant global object to fire an
        //    event named error at worker.

        // 2. Run the environment discarding steps for reservedEnvironment.
        // 3. Abort these steps.
        worker_did_fail_loading_script(agent_id);
        return;
    }

    // 2. Run a worker from a main script response given worker, url, outside settings, outside port, options,
    //    reservedEnvironment, response, bodyBytes, and unsafeWorkerCreationTime.
    // NB: The header list of the filtered response has no Set-Cookie header.
    run_a_shared_worker_from_a_main_script_response(maybe_agent->value,
        {
            .url = unsafe_response.url().value_or({}),
            .status = unsafe_response.status(),
            .header_list = response->header_list()->headers(),
            .body = body_bytes.release_value(),
        });
}

// https://whatpr.org/html/12837/workers.html#run-a-worker-from-a-main-script-response
void WorkerAgentManager::run_a_shared_worker_from_a_main_script_response(WorkerAgent& agent, Web::HTML::WorkerScriptResponse response)
{
    agent.client->inside_settings()->set_creation_url(response.url);

    auto pending_start = agent.pending_start.release_value();
    start_worker(agent.client, move(pending_start.start_request), pending_start.outside_settings, pending_start.has_process_to_itself, pending_start.unsafe_worker_creation_time, move(response));
    for (auto& connection : pending_start.waiting_connections)
        agent.client->async_connect_shared_worker(move(connection.outside_port), move(connection.outside_settings));
}

// Sites decide what runs together in a process, as for the documents of CanonicalNavigable::process_to_host(). The worker's
// origin is that of the document starting it, so the process of that document already holds the worker's site.
bool WorkerAgentManager::owner_process_may_host_shared_worker(Owner const& owner, CanonicalEnvironmentSettingsObject const& outside_settings)
{
    if (!owner.client || owner.client->has_requested_close())
        return false;
    auto* page = owner.client->page(owner.page_id);
    if (!page)
        return false;

    // NB: Nothing in a cross-origin isolated process may have been loaded without the consent of its origin. A shared
    //     worker is in an agent cluster of its own, and needs no such consent unless its response says so.
    return !page->hosted_environment_is_cross_origin_isolated(outside_settings.id()).value_or(true);
}

bool WorkerAgentManager::hosts_shared_worker(WebContentClient const& process) const
{
    return any_of(m_agents, [&](auto const& entry) {
        return entry.value.client->host() == &process;
    });
}

bool WorkerAgentManager::hosts_service_worker(WebContentClient const& process) const
{
    // A service worker that is closing has no inside settings any more. Its thread may be stuck for a while, but it
    // does not keep the process.
    return any_of(m_clients, [&](auto const& client) {
        return client->agent_type() == Web::HTML::AgentType::ServiceWorker && client->inside_settings() && client->host() == &process;
    });
}

bool WorkerAgentManager::runs_alone_in_its_host(WebWorkerClient const& client) const
{
    auto* host = client.host();
    if (!host || hosts_shared_worker(*host))
        return false;
    auto shares_host = any_of(m_clients, [&](auto const& other) {
        return other.ptr() != &client && other->host() == host;
    });
    if (shares_host)
        return false;
    bool has_page = false;
    host->for_each_page([&](WebContentPage&) {
        has_page = true;
        return IterationDecision::Break;
    });
    return !has_page;
}

ErrorOr<WorkerAgentManager::ServiceWorkerAgent> WorkerAgentManager::start_service_worker_agent(BrowsingSession& session, URL::Origin origin, URL::URL script_url, Optional<URL::Origin> top_level_origin, bool has_cross_site_ancestor)
{
    if (has_reached_worker_limit(session.is_private(), top_level_origin))
        return Error::from_string_literal("The top-level site runs too many workers");

    auto agent_id = ++m_next_agent_id;
    auto channel = TRY((IPC::create_channel<WebWorkerClientEndpoint, WebWorkerServerEndpoint>()));
    auto host = TRY(Application::the().launch_web_content_process_without_page(session));
    host->async_start_worker_thread(move(channel.second), Web::HTML::AgentType::ServiceWorker);

    auto client_or_error = create_worker_client(channel.first, agent_id, Web::HTML::AgentType::ServiceWorker, *host, [&](RequestServerSiteBindings& bindings) {
        bindings.bind_sites_of_service_worker(origin, *top_level_origin, has_cross_site_ancestor);
    });
    if (client_or_error.is_error()) {
        host->close_server_if_unused();
        return client_or_error.release_error();
    }
    auto client = client_or_error.release_value();

    // NB: A service worker is a secure context, as its registration requires. It has no Documents, so its "site for
    //     cookies" is that of a top-level document of its origin, unless it has a cross-site ancestor.
    auto site_for_cookies = has_cross_site_ancestor ? URL::Origin::create_opaque() : origin;
    auto inside_settings = make<CanonicalWorkerEnvironmentSettingsObject>(
        CanonicalWorkerEnvironmentSettingsObject::Records {
            .origin = origin,
            .creation_url = move(script_url),
            .top_level_origin = top_level_origin,
            .has_cross_site_ancestor = has_cross_site_ancestor,
            .is_secure_context = true,
            .is_part_of_the_browser = false,
            .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts,
            .site_for_cookies = move(site_for_cookies),
        },
        Web::HTML::EnvironmentId::generate());
    auto environment_id = inside_settings->id();
    client->set_inside_settings(move(inside_settings), false);

    // The task manager lists a process with the site of its pages, and this one has none.
    if (auto process = Application::process_manager().find_child(client->child_id()); process.has_value()) {
        if (!origin.is_opaque())
            process->set_site_url(URL::Parser::basic_parse(origin.serialize()));
    }

    return ServiceWorkerAgent {
        .id = agent_id,
        .client = move(client),
        .environment_id = move(environment_id),
    };
}

void WorkerAgentManager::close_service_worker_agent(Web::HTML::WorkerAgentId agent_id)
{
    auto client_index = m_clients.find_first_index_if([&](auto const& client) {
        return client->agent_id() == agent_id && client->agent_type() == Web::HTML::AgentType::ServiceWorker;
    });
    if (!client_index.has_value())
        return;
    auto client = m_clients[*client_index];
    if (!client->inside_settings())
        return;

    // A thread leaves as soon as it gets out of the builtin or the request it may be in, and nothing waits for it.
    client->forget_inside_settings_of_closing_worker();
    if (client->is_open())
        client->async_close_worker();
    if (auto host = client->host()) {
        Core::deferred_invoke([host = host->make_weak_ptr<WebContentClient>()] {
            if (auto process = host.strong_ref())
                process->close_server_if_unused();
        });
    }
}

void WorkerAgentManager::for_each_client_with_inside_settings(Function<IterationDecision(WebWorkerClient&, CanonicalWorkerEnvironmentSettingsObject const&)> const& callback)
{
    auto clients = m_clients;
    for (auto& client : clients) {
        auto const* inside_settings = client->inside_settings();
        if (inside_settings && callback(*client, *inside_settings) == IterationDecision::Break)
            return;
    }
}

void WorkerAgentManager::for_each_client(Function<IterationDecision(WebWorkerClient&)> const& callback) const
{
    auto clients = m_clients;
    for (auto& client : clients) {
        if (callback(*client) == IterationDecision::Break)
            return;
    }
}

void WorkerAgentManager::for_each_agent_environment(Function<void(WebWorkerClient&, CanonicalWorkerEnvironmentSettingsObject const&, BrowsingSession const*, Web::HTML::AgentType)> const& callback) const
{
    auto clients = m_clients;
    for (auto& client : clients) {
        if (auto const* inside_settings = client->inside_settings())
            callback(*client, *inside_settings, client->session().ptr(), client->agent_type());
    }
}

void WorkerAgentManager::update_permission_snapshot(PermissionManager const& manager)
{
    for_each_client_with_inside_settings([&](WebWorkerClient& client, auto const&) {
        auto session = client.session();
        if (session && session->permission_manager.ptr() == &manager)
            client.async_set_permission_snapshot(manager.snapshot_for(client.permission_origins()));
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::update_site_compatibility_data(JsonValue const& data)
{
    for_each_client_with_inside_settings([&](WebWorkerClient& client, auto const&) {
        client.async_set_site_compatibility_data(data);
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::update_user_agent(String const& user_agent)
{
    for_each_client_with_inside_settings([&](WebWorkerClient& client, auto const&) {
        client.async_set_user_agent(user_agent);
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::update_navigator_compatibility_mode(Web::NavigatorCompatibilityMode mode)
{
    for_each_client_with_inside_settings([&](WebWorkerClient& client, auto const&) {
        client.async_set_navigator_compatibility_mode(mode);
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::update_preferred_languages(Vector<String> const& preferred_languages)
{
    for_each_client_with_inside_settings([&](WebWorkerClient& client, auto const&) {
        client.async_set_preferred_languages(preferred_languages);
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::notify_compositor_process_reconnected(u64 compositor_generation)
{
    for_each_client_with_inside_settings([compositor_generation](WebWorkerClient& client, auto const&) {
        client.async_compositor_process_reconnected(compositor_generation);
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::close_worker_agent(WebContentClient& client, Web::HTML::WorkerAgentId agent_id, Web::HTML::WorkerAgentOwnerToken owner_token)
{
    Owner identity {
        .client = client,
        .token = owner_token,
    };
    remove_owner(agent_id, identity);
}

void WorkerAgentManager::remove_web_content_owner(WebContentClient& client)
{
    Vector<Web::HTML::WorkerAgentId> agents_to_close;
    for (auto& entry : m_agents) {
        auto& agent = entry.value;
        agent.owners.remove_all_matching([&](Owner const& owner) {
            return owner.client.ptr() == &client;
        });
        forget_removed_outside_settings_owner(agent);
        if (agent.owners.is_empty())
            agents_to_close.append(agent.id);
    }

    for (auto agent_id : agents_to_close)
        remove_agent(agent_id, AgentRemovalCause::OwnerSetEmptied);
}

void WorkerAgentManager::remove_web_content_page_owner(WebContentClient& client, Web::PageId page_id)
{
    Vector<Web::HTML::WorkerAgentId> agents_to_close;
    for (auto& entry : m_agents) {
        auto& agent = entry.value;
        auto did_remove_owner = agent.owners.remove_all_matching([&](Owner const& owner) {
            return owner.client.ptr() == &client && owner.page_id == page_id;
        });
        if (!did_remove_owner)
            continue;
        forget_removed_outside_settings_owner(agent);
        if (agent.owners.is_empty())
            agents_to_close.append(agent.id);
    }

    for (auto agent_id : agents_to_close)
        remove_agent(agent_id, AgentRemovalCause::OwnerSetEmptied);
}

void WorkerAgentManager::remove_private_workers_without_owners()
{
    Vector<Web::HTML::WorkerAgentId> agents_to_close;
    for (auto const& entry : m_agents) {
        if (entry.value.client->is_private() == IsPrivate::Yes && entry.value.owners.is_empty())
            agents_to_close.append(entry.key);
    }

    for (auto agent_id : agents_to_close)
        remove_agent(agent_id, AgentRemovalCause::AgentTerminated);
}

// https://html.spec.whatwg.org/multipage/web-messaging.html#dom-broadcastchannel-postmessage
// NB: The processes holding the destinations of step 6 are those hosting an environment whose storage key is
//     sourceStorageKey. Each finds the destinations among its own BroadcastChannel objects.
void WorkerAgentManager::post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage posted_message, CanonicalEnvironmentSettingsObject const& source_settings, IPC::ConnectionBase const& source_connection, IsPrivate is_private)
{
    // 4. Let sourceOrigin be this's relevant settings object's origin.
    // 5. Let sourceStorageKey be the result of running obtain a storage key for non-storage purposes with this's relevant
    //    settings object.
    // NB: The process posting the message names this's relevant settings object.
    auto source_storage_key = obtain_a_storage_key_for_non_storage_purposes(source_settings);
    Web::HTML::BroadcastChannelMessage message {
        .storage_key = source_storage_key,
        .channel_name = move(posted_message.channel_name),
        .source_origin = source_settings.origin(),
        .serialized_message = move(posted_message.serialized_message),
        .shared_store_lifeline = move(posted_message.shared_store_lifeline),
    };

    WebContentClient::for_each_client([&](auto& client) {
        if (&client == &source_connection || client.is_private() != is_private)
            return IterationDecision::Continue;
        if (client.hosts_an_environment_with_storage_key(source_storage_key))
            client.async_broadcast_channel_message(message);
        return IterationDecision::Continue;
    });

    for_each_client_with_inside_settings([&](WebWorkerClient& client, CanonicalWorkerEnvironmentSettingsObject const& inside_settings) {
        if (&client != &source_connection && client.is_private() == is_private && obtain_a_storage_key_for_non_storage_purposes(inside_settings) == source_storage_key)
            client.async_broadcast_channel_message(message);
        return IterationDecision::Continue;
    });
}

void WorkerAgentManager::for_each_request_server_site_bindings(Function<IterationDecision(RequestServerSiteBindings&)> const& callback)
{
    for_each_client_with_inside_settings([&](WebWorkerClient& client, auto const&) {
        return callback(client.request_server_site_bindings());
    });
}

WebContentClient* WorkerAgentManager::host_of_request_server_client(int client_id) const
{
    for (auto const& client : m_clients) {
        if (client->request_server_site_bindings().has_client(client_id))
            return client->host();
    }
    return nullptr;
}

ErrorOr<void> WorkerAgentManager::simulate_request_server_connection_loss_for_testing(WebContentClient& owner, Web::PageId page_id)
{
    auto is_owned_by_page = [&](WorkerAgent const& agent) {
        return any_of(agent.owners, [&](Owner const& candidate) {
            return candidate.client.ptr() == &owner && candidate.page_id == page_id;
        });
    };
    auto runs_a_shared_worker = [&](WebWorkerClient const& client) {
        return any_of(m_agents, [&](auto const& entry) { return entry.value.client.ptr() == &client; });
    };

    Vector<NonnullRefPtr<WebWorkerClient>> clients;
    for (auto& entry : m_agents) {
        auto& agent = entry.value;
        if (agent.client->is_open() && is_owned_by_page(agent))
            clients.append(agent.client);
    }
    for (auto& client : m_clients) {
        if (client->is_open() && client->host() == &owner && !runs_a_shared_worker(*client))
            clients.append(client);
    }

    for (auto& client : clients) {
        auto& bindings = client->request_server_site_bindings();
        Vector<Optional<Utf16String>> top_level_sites { OptionalNone {} };
        for (auto& top_level_site : bindings.top_level_sites())
            top_level_sites.append(move(top_level_site));

        for (auto const& top_level_site : top_level_sites) {
            auto request_server_connection = TRY(bindings.replace_client(top_level_site));
            auto response = client->send_sync_but_allow_failure<Messages::WebWorkerServer::SimulateRequestServerConnectionLossAndReconnectForTesting>(move(request_server_connection.end), request_server_connection.client_id, top_level_site);
            if (!response)
                return Error::from_string_literal("WebWorker disconnected while reconnecting to RequestServer");
        }
    }

    return {};
}

void WorkerAgentManager::notify_worker_script_load_failure(Owner const& owner)
{
    if (owner.client)
        owner.client->async_did_worker_agent_fail_loading_script(owner.token);
}

void WorkerAgentManager::notify_worker_content_security_policy_violation(Owner const& owner, u64 policy_index, String const& effective_directive, URL::URL const& resource)
{
    if (owner.client)
        owner.client->async_did_worker_agent_report_content_security_policy_violation(owner.token, policy_index, effective_directive, resource);
}

void WorkerAgentManager::notify_worker_close(Owner const& owner)
{
    if (owner.client)
        owner.client->async_did_worker_agent_close(owner.token);
}

void WorkerAgentManager::notify_worker_death(Owner const& owner)
{
    if (owner.client)
        owner.client->async_did_worker_agent_die(owner.token);
}

void WorkerAgentManager::worker_did_finish_loading_script(Web::HTML::WorkerAgentId agent_id)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    auto& agent = maybe_agent->value;
    if (agent.pending_start.has_value())
        return;
    agent.script_fetch = nullptr;
    agent.outside_settings_owner = {};
}

void WorkerAgentManager::worker_did_fail_loading_script(Web::HTML::WorkerAgentId agent_id)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    auto& agent = maybe_agent->value;
    if (agent.closing)
        return;

    agent.closing = true;
    agent.outside_settings_owner = {};
    auto owners = agent.owners;
    for (auto const& owner : owners)
        notify_worker_script_load_failure(owner);

    Core::deferred_invoke([this, agent_id] {
        remove_agent(agent_id, AgentRemovalCause::AgentTerminated);
    });
}

void WorkerAgentManager::worker_did_report_outside_settings_content_security_policy_violation(Web::HTML::WorkerAgentId agent_id, u64 policy_index, String effective_directive, URL::URL resource)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    // NB: Only the worker's script fetch uses outside settings as its client, so its violations are only reported
    //     until that fetch completes, and only to the owner that started the worker, while it still owns it.
    auto const& agent = maybe_agent->value;
    if (agent.closing || !agent.outside_settings_owner.has_value())
        return;
    notify_worker_content_security_policy_violation(*agent.outside_settings_owner, policy_index, effective_directive, resource);
}

void WorkerAgentManager::worker_did_close(Web::HTML::WorkerAgentId agent_id)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    auto& agent = maybe_agent->value;
    if (agent.closing)
        return;

    agent.closing = true;
    auto owners = agent.owners;
    for (auto const& owner : owners)
        notify_worker_close(owner);

    Core::deferred_invoke([this, agent_id] {
        remove_agent(agent_id, AgentRemovalCause::AgentTerminated);
    });
}

void WorkerAgentManager::shared_worker_did_close(Web::HTML::WorkerAgentId agent_id)
{
    // NB: The script can run on, and its thread with it, but no constructor may connect to this worker any more.
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;
    auto const& key = maybe_agent->value.shared_worker_key;
    if (m_shared_workers.get(key) == agent_id)
        m_shared_workers.remove(key);
}

void WorkerAgentManager::worker_did_die(Web::HTML::WorkerAgentId agent_id)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    // A close we initiated is expected to drop the connection; any other loss must not look like a clean close.
    auto& agent = maybe_agent->value;
    if (agent.closing) {
        worker_did_close(agent_id);
        return;
    }

    agent.closing = true;
    auto owners = agent.owners;
    for (auto const& owner : owners)
        notify_worker_death(owner);

    Core::deferred_invoke([this, agent_id] {
        remove_agent(agent_id, AgentRemovalCause::AgentTerminated);
    });
}

void WorkerAgentManager::remove_agent(Web::HTML::WorkerAgentId agent_id, AgentRemovalCause cause)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    // A worker still reachable from an owner is actively needed, and closing it here would be the
    // wrapper-lifetime bug this ownership model exists to prevent.
    if (cause == AgentRemovalCause::OwnerSetEmptied) {
        VERIFY(maybe_agent->value.owners.is_empty());

        // https://html.spec.whatwg.org/multipage/workers.html#in-extended-lifetime-worker
        // A shared worker with an extended lifetime stays protected for the extended lifetime shared worker timeout
        // after its owner set empties, and a new owner may connect to it meanwhile.
        auto& agent = maybe_agent->value;
        if (agent.extended_lifetime) {
            if (!agent.extended_lifetime_timer) {
                agent.extended_lifetime_timer = Core::Timer::create_single_shot(m_extended_lifetime_shared_worker_timeout, [this, agent_id] {
                    remove_agent(agent_id, AgentRemovalCause::ExtendedLifetimeEnded);
                });
                agent.extended_lifetime_timer->start();
            }
            return;
        }
    }

    auto agent = move(maybe_agent->value);
    m_agents.remove(agent_id);

    // NB: The extended lifetime timer may be what is removing the agent, so it outlives its own handler.
    if (agent.extended_lifetime_timer)
        Core::deferred_invoke([timer = move(agent.extended_lifetime_timer)] { });

    // NB: A new worker may have taken this one's place by now.
    if (m_shared_workers.get(agent.shared_worker_key) == agent_id)
        m_shared_workers.remove(agent.shared_worker_key);

    // NB: The owner of a page can be removing the agent from the destructor of the host, which nothing can take a
    //     reference to any more.
    if (agent.client->host()) {
        Core::deferred_invoke([host = agent.client->host()->make_weak_ptr<WebContentClient>()] {
            if (auto process = host.strong_ref())
                process->close_server_if_unused();
        });
    }

    agent.closing = true;
    if (agent.script_fetch)
        agent.script_fetch->cancel();
    agent.client->forget_inside_settings_of_closing_worker();

    // NB: A thread leaves as soon as it gets out of the builtin or the request it may be in, and nothing waits for it.
    //     Until it is gone, it counts toward the workers of its top-level site.
    if (agent.client->is_open())
        agent.client->async_close_worker();
}

void WorkerAgentManager::worker_thread_did_exit(WebWorkerClient& client)
{
    Vector<NonnullRefPtr<WebWorkerClient>> exited_clients;
    for (size_t i = m_clients.size(); i > 0; --i) {
        if (m_clients[i - 1].ptr() == &client)
            exited_clients.append(m_clients.take(i - 1));
    }
    // NB: The client is still tearing down its connection, so the last references to it go once it is done.
    Core::deferred_invoke([exited_clients = move(exited_clients)] { });
}

bool WorkerAgentManager::is_same_owner(Owner const& owner, Owner const& identity)
{
    return owner.token == identity.token && owner.client.ptr() == identity.client.ptr();
}

void WorkerAgentManager::forget_removed_outside_settings_owner(WorkerAgent& agent)
{
    if (!agent.outside_settings_owner.has_value())
        return;
    if (!any_of(agent.owners, [&](Owner const& owner) { return is_same_owner(owner, *agent.outside_settings_owner); }))
        agent.outside_settings_owner = {};
}

void WorkerAgentManager::remove_owner(Web::HTML::WorkerAgentId agent_id, Owner const& identity)
{
    auto maybe_agent = m_agents.find(agent_id);
    if (maybe_agent == m_agents.end())
        return;

    auto& agent = maybe_agent->value;
    auto agent_owned_by_specified_owner = agent.owners.remove_all_matching([&](Owner const& owner) {
        return is_same_owner(owner, identity);
    });
    forget_removed_outside_settings_owner(agent);

    if (!agent_owned_by_specified_owner)
        return;

    if (agent.owners.is_empty())
        remove_agent(agent_id, AgentRemovalCause::OwnerSetEmptied);
}

}
