/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Hex.h>
#include <AK/LexicalPath.h>
#include <AK/QuickSort.h>
#include <AK/Random.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCrypto/Authentication/HMAC.h>
#include <LibFileSystem/FileSystem.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

static ByteString certificate_exception_key(ByteString const& host, u16 port)
{
    return ByteString::formatted("{}:{}", host, port);
}

// Entries last accessed in the same time bucket are evicted together.
static constexpr auto cache_access_granularity = AK::Duration::from_seconds(1);

// Leave room for new writes to avoid evicting after every write.
static constexpr u64 cache_eviction_target_percent = 90;

static constexpr auto cache_eviction_timeout = AK::Duration::from_seconds(10);

static constexpr size_t site_cache_key_size = 32;

RequestServerInstance::RequestServerInstance(BrowsingSession& session, Optional<Utf16String> site, ByteString cache_path)
    : m_session(session.make_weak_ptr())
    , m_site(move(site))
    , m_cache_path(move(cache_path))
{
}

RequestServerInstance::~RequestServerInstance() = default;

bool RequestServerInstance::is_idle() const
{
    // NB: RequestServer reports over one connection that a client is gone, and over another that a request of the UI
    //     process has finished. So the last client can go before the UI process hears of the end of a download.
    return m_client_ids.is_empty()
        && !m_has_detached_websockets
        && !(m_ui_client && m_ui_client->has_unfinished_requests());
}

bool RequestServerInstance::has_client_or_ui_client(int client_id) const
{
    return has_client(client_id) || (m_ui_client && m_ui_client->request_server_client_id() == client_id);
}

bool RequestServerInstance::navigation_client_matches(int client_id, Optional<u64> performance_owner, Optional<NavigationFrame> frame) const
{
    auto client = m_navigation_clients.get(client_id);
    return client.has_value() && client->performance_owner == performance_owner && client->frame == frame;
}

bool RequestServerInstance::navigation_client_may_use_cookies_under(int client_id, Utf16String const& top_level_site) const
{
    auto client = m_navigation_clients.get(client_id);
    return client.has_value() && client->top_level_site == top_level_site;
}

Optional<NavigationFrame> RequestServerInstance::navigation_client_frame(int client_id) const
{
    auto client = m_navigation_clients.get(client_id);
    return client.has_value() ? client->frame : Optional<NavigationFrame> {};
}

Optional<u64> RequestServerInstance::navigation_client_performance_owner(int client_id) const
{
    auto client = m_navigation_clients.get(client_id);
    return client.has_value() ? client->performance_owner : Optional<u64> {};
}

RequestServerManager& RequestServerManager::the()
{
    return Application::request_server_manager();
}

RequestServerManager::RequestServerManager()
    : m_maximum_site_instances(Application::request_server_options().maximum_site_request_servers)
{
#ifdef AK_OS_WINDOWS
    m_system_certificates = make<SystemCertificates>(read_certificate_stores_of_windows, [this](auto changed) { did_read_system_certificates(changed); });
#endif

    if (!uses_site_request_servers())
        return;

    m_site_cache_key = load_or_create_site_cache_key();
}

RequestServerManager::~RequestServerManager() = default;

ErrorOr<NonnullRefPtr<RequestServerInstance>> RequestServerManager::browser_instance(BrowsingSession& session)
{
    for (auto& instance : m_instances) {
        if (instance->m_session.ptr() == &session && !instance->site().has_value())
            return instance;
    }
    return launch(session, {});
}

ErrorOr<NonnullRefPtr<RequestServerInstance>> RequestServerManager::instance_for_site(BrowsingSession& session, Utf16String const& top_level_site)
{
    if (!uses_site_request_servers())
        return browser_instance(session);

    for (auto& instance : m_instances) {
        if (instance->m_session.ptr() != &session)
            continue;
        if (instance->site() == top_level_site || any_of(instance->m_fallback_client_sites, [&](auto const& client) { return client.value == top_level_site; }))
            return instance;
    }

    auto site_instance_count = [&] {
        size_t count = 0;
        for (auto const& instance : m_instances) {
            if (instance->m_session.ptr() == &session && instance->site().has_value())
                ++count;
        }
        return count;
    };
    if (site_instance_count() >= m_maximum_site_instances) {
        retire_idle_instances();
        if (site_instance_count() >= m_maximum_site_instances)
            return browser_instance(session);
    }

    return launch(session, top_level_site);
}

RefPtr<RequestServerInstance> RequestServerManager::instance_for_client(int client_id)
{
    for (auto& instance : m_instances) {
        if (instance->has_client_or_ui_client(client_id))
            return instance;
    }
    return nullptr;
}

void RequestServerManager::for_each_instance(Function<IterationDecision(RequestServerInstance&)> const& callback)
{
    for (auto& instance : Vector { m_instances }) {
        if (callback(*instance) == IterationDecision::Break)
            return;
    }
}

ErrorOr<NonnullRefPtr<RequestServerInstance>> RequestServerManager::launch(NonnullRefPtr<BrowsingSession> session, Optional<Utf16String> site)
{
    auto cache_path = site.has_value() ? cache_path_for_site(*site) : Application::request_server_options().cache_path;
    auto instance = adopt_ref(*new RequestServerInstance(session, move(site), move(cache_path)));
    TRY(launch_process(*instance));
    m_instances.append(instance);
    if (m_dormant_site_caches.has_value() && is_live_cache_path(instance->cache_path()))
        m_dormant_site_caches->remove(instance->cache_path());
    return instance;
}

void RequestServerManager::read_system_certificates_for(RequestServerInstance& instance)
{
    instance.m_has_system_certificates = false;
    instance.m_may_ask_for_system_certificates = false;
    if (m_system_certificates)
        m_system_certificates->read();
}

void RequestServerManager::did_read_system_certificates(SystemCertificates::Changed changed)
{
    for (auto& instance : m_instances) {
        if (changed == SystemCertificates::Changed::No && instance->m_has_system_certificates)
            continue;
        instance->m_has_system_certificates = true;
        instance->m_may_ask_for_system_certificates = !m_system_certificates->know_all_restrictions();
        instance->control_client().async_set_system_certificates(m_system_certificates->roots(), m_system_certificates->intermediates(), m_system_certificates->disallowed(), m_system_certificates->know_all_restrictions());
    }
}

ErrorOr<void> RequestServerManager::launch_process(RequestServerInstance& instance)
{
    // Private sessions keep nothing on disk. Every RequestServer of a session would open the same cache otherwise.
    // A site's responses only pass through the RequestServer with no site on their way to the site's own.
    auto is_private = instance.session()->is_private();
    auto keeps_disk_cache = is_private == IsPrivate::No && (instance.site().has_value() || !uses_site_request_servers());
    auto disk_cache_mode = keeps_disk_cache ? Application::request_server_options().http_disk_cache_mode : HTTPDiskCacheMode::Disabled;
    auto control_client = TRY(launch_request_server_process(instance.cache_path(), instance.site(), is_private, disk_cache_mode));

    auto weak_instance = instance.make_weak_ptr();
    control_client->on_client_disconnected = [weak_instance](int client_id) {
        if (auto instance = weak_instance.strong_ref())
            the().client_disconnected(*instance, client_id);
    };
    control_client->on_detached_websockets_changed = [weak_instance](bool has_detached_websockets) {
        auto instance = weak_instance.strong_ref();
        if (!instance)
            return;
        instance->m_has_detached_websockets = has_detached_websockets;
        the().did_finish_work(*instance);
    };
    control_client->on_request_server_died = [weak_instance] {
        if (auto instance = weak_instance.strong_ref())
            the().did_lose_process(*instance);
    };
    control_client->on_disk_cache_size_changed = [weak_instance](u64 size) {
        if (auto instance = weak_instance.strong_ref())
            the().disk_cache_size_changed(*instance, size);
    };
    control_client->on_needs_system_certificates = [weak_instance] {
        if (auto instance = weak_instance.strong_ref(); instance && instance->m_may_ask_for_system_certificates)
            the().read_system_certificates_for(*instance);
    };
    control_client->on_look_up_known_hsts_host = [weak_instance](int client_id, String const& host) {
        auto instance = weak_instance.strong_ref();
        if (!instance || !instance->has_client(client_id))
            return true;
        return instance->session()->is_known_hsts_host(host);
    };
    control_client->on_rejected_certificate = [weak_instance](ByteString const& host, u16 port, ByteString const& fingerprint, Requests::CertificateError errors, ByteString const& details) {
        if (auto instance = weak_instance.strong_ref())
            the().did_reject_certificate(*instance->session(), { .host = host, .port = port, .fingerprint = fingerprint, .errors = errors, .error_details = details });
    };
    Application::the().configure_request_server_control_client(*control_client, instance);

    for (auto const& exception : instance.session()->trusted_certificates)
        (void)send_sync_to_helper<Messages::RequestServerControl::TrustCertificate>(*control_client, exception.host, exception.port, exception.fingerprint, exception.errors, exception.error_details);

    instance.m_control_client = move(control_client);
    // NB: Until they arrive, the RequestServer connects to nothing.
    read_system_certificates_for(instance);
    // NB: The client that is replaced may not have heard yet that its process went away. Its host lookups end with it.
    instance.m_ui_client = nullptr;

    auto connection = TRY(connect_new_client(instance, *instance.session(), RequestServer::SiteBinding::Unrestricted));
    instance.m_ui_client = TRY(connection.end.connect<Requests::RequestClient>(connection.client_id));
    instance.m_ui_client->on_request_ended = [weak_instance] {
        if (auto instance = weak_instance.strong_ref())
            the().did_finish_work(*instance);
    };

    return {};
}

// The UI process tells the clients of all of its RequestServers apart by ID.
static int allocate_client_id()
{
    for (;;) {
        auto client_id = static_cast<int>(get_random<u32>() & NumericLimits<int>::max());
        if (client_id != 0 && !Application::the().session_for_request_server_client(client_id))
            return client_id;
    }
}

ErrorOr<RequestServerClientConnection> RequestServerManager::connect_new_client(RequestServerInstance& instance, BrowsingSession& session, RequestServer::SiteBinding site_binding, Optional<Utf16String> const& top_level_site, Vector<RequestServer::SiteGrant> const& sites)
{
    auto is_private = session.is_private() == IsPrivate::Yes ? RequestServer::IsPrivate::Yes : RequestServer::IsPrivate::No;

    auto channel = TRY((IPC::create_channel<RequestServerEndpoint, RequestClientEndpoint>()));
    auto client_id = allocate_client_id();
    instance.control_client().async_connect_new_client(client_id, channel.first, is_private, site_binding, sites, expect_helper_to_reply(instance.control_client()));

    Application::the().did_connect_request_server_client(client_id, session, site_binding);
    if (site_binding != RequestServer::SiteBinding::Unrestricted) {
        instance.m_client_ids.set(client_id);
        if (uses_site_request_servers() && !instance.site().has_value() && top_level_site.has_value())
            instance.m_fallback_client_sites.set(client_id, *top_level_site);
        instance.m_idle_timer = nullptr;
        instance.m_retire_once_idle = false;
    }
    return RequestServerClientConnection { .end = move(channel.second), .client_id = client_id };
}

ErrorOr<RequestServerClientConnection> RequestServerManager::connect_navigation_client(BrowsingSession& session, Optional<NavigationRequestSites> const& sites, Optional<u64> performance_owner, Optional<NavigationFrame> frame)
{
    auto instance = sites.has_value() ? TRY(instance_for_site(session, sites->top_level_site)) : TRY(browser_instance(session));
    auto top_level_site = sites.map([](auto const& sites) { return sites.top_level_site; });
    // NB: The UI process builds the network isolation keys and same-site contexts of its navigation requests itself, so
    //     its navigation clients get every grant.
    Vector<RequestServer::SiteGrant> grants;
    if (sites.has_value())
        grants.append({ .top_level_site = sites->top_level_site, .frame_site = sites->frame_site, .may_be_without_cross_site_ancestor = true, .may_be_same_site = true });
    auto connection = TRY(connect_new_client(*instance, session, RequestServer::SiteBinding::Bound, top_level_site, grants));
    instance->m_navigation_clients.set(connection.client_id, { move(top_level_site), performance_owner, frame });
    return connection;
}

ErrorOr<RequestServerClientConnection> RequestServerManager::connect_host_permission_client(BrowsingSession& session, Utf16String const& site, Utf16String extension_site)
{
    auto instance = TRY(instance_for_site(session, site));
    Vector<RequestServer::SiteGrant> grants { { .top_level_site = site, .frame_site = move(extension_site), .may_be_without_cross_site_ancestor = false, .may_be_same_site = true } };
    auto connection = TRY(connect_new_client(*instance, session, RequestServer::SiteBinding::Bound, site, grants));
    instance->m_host_permission_client_ids.set(connection.client_id);
    return connection;
}

void RequestServerManager::retire_without_delay_once_disconnected(int client_id)
{
    for (auto& instance : m_instances) {
        if (instance->site().has_value() && instance->has_client(client_id)) {
            instance->m_client_ids_retiring_without_delay.set(client_id);
            return;
        }
    }
}

void RequestServerManager::client_disconnected(RequestServerInstance& instance, int client_id)
{
    if (!instance.has_client_or_ui_client(client_id))
        return;
    Application::the().did_disconnect_request_server_client(client_id);
    instance.m_client_ids.remove(client_id);
    instance.m_fallback_client_sites.remove(client_id);
    instance.m_navigation_clients.remove(client_id);
    // NB: The process of an extension only disconnects such a client once it has been idle for a while.
    auto was_for_host_permission = instance.m_host_permission_client_ids.remove(client_id);
    auto retires_without_delay = instance.m_client_ids_retiring_without_delay.remove(client_id) || was_for_host_permission;

    if (!instance.site().has_value() || !instance.m_client_ids.is_empty())
        return;

    // NB: This runs inside a message handler of the instance's control connection, which retiring the instance drops.
    //     So even an instance that retires without delay is retired from the event loop.
    auto idle_timeout = retires_without_delay ? AK::Duration::zero() : Application::request_server_options().idle_site_request_server_timeout;
    auto weak_instance = instance.make_weak_ptr();
    instance.m_idle_timer = Core::Timer::create_single_shot(idle_timeout, [weak_instance] {
        if (auto instance = weak_instance.strong_ref())
            the().retire_once_idle(*instance);
    });
    instance.m_idle_timer->start();
}

void RequestServerManager::did_lose_process(RequestServerInstance& instance)
{
    if (Core::EventLoop::current().was_exit_requested())
        return;

    // Keep the session alive across callbacks while replacing the process.
    auto session = instance.m_session.strong_ref();
    if (!session)
        return;

    // The process took every client with it; nothing will report their disconnection.
    auto lost_client_ids = move(instance.m_client_ids);
    instance.m_has_detached_websockets = false;
    instance.m_retire_once_idle = false;
    instance.m_fallback_client_sites.clear();
    for (auto client_id : lost_client_ids)
        Application::the().did_disconnect_request_server_client(client_id);
    if (instance.m_ui_client)
        Application::the().did_disconnect_request_server_client(instance.m_ui_client->request_server_client_id());

    // The client may not have heard yet that its process went away, and its requests would never end without it. They end
    // once the process has been replaced, since whoever made them may turn to the replacement at once.
    if (instance.m_ui_client)
        Core::deferred_invoke([client = NonnullRefPtr { *instance.m_ui_client }] { client->shutdown(); });

    // A navigation's client is not replaced, so its navigation fails rather than repeat its requests. The process of an
    // extension asks for another client for a host permission when it next needs one.
    auto lost_navigation_clients = move(instance.m_navigation_clients);
    auto lost_host_permission_client_ids = move(instance.m_host_permission_client_ids);
    auto lost_a_process_client = any_of(lost_client_ids, [&](int client_id) { return !lost_navigation_clients.contains(client_id) && !lost_host_permission_client_ids.contains(client_id); });

    if (instance.site().has_value() && !lost_a_process_client) {
        retire(instance);
        return;
    }

    if (auto result = launch_process(instance); result.is_error()) {
        warnln("\033[31;1mUnable to launch replacement RequestServer: {}\033[0m", result.error());
        // Another RequestServer is launched when one is next asked for, such as by a process that lost its client.
        retire(instance);
        return;
    }

    auto reconnect = [&](RequestServerSiteBindings& bindings) {
        if (auto result = bindings.reconnect_lost_clients(instance, lost_client_ids); result.is_error())
            warnln("Unable to reconnect a process to its RequestServer: {}", result.error());
        return IterationDecision::Continue;
    };
    WebContentClient::for_each_client([&](WebContentClient& client) { return reconnect(client.request_server_site_bindings()); });
    WorkerAgentManager::the().for_each_request_server_site_bindings([&](RequestServerSiteBindings& bindings) { return reconnect(bindings); });
}

void RequestServerManager::retire(RequestServerInstance& instance)
{
    instance.m_retired = true;
    // A navigation may still hold the instance. Ignore late control messages and idle timeouts.
    instance.revoke_weak_ptrs();
    m_instances.remove_first_matching([&](auto const& candidate) { return candidate.ptr() == &instance; });

    if (m_dormant_site_caches.has_value() && instance.site().has_value() && instance.session()->is_private() == IsPrivate::No && !is_live_cache_path(instance.cache_path()))
        m_dormant_site_caches->set(instance.cache_path(), { .last_use = UnixDateTime::now(), .size = instance.m_disk_cache_size });

    // Reject outstanding control requests even if a navigation still holds the retired instance.
    instance.control_client().shutdown();
}

void RequestServerManager::retire_session(BrowsingSession& session)
{
    // The session can end before the last client disconnects, including on the server with no site.
    for (auto& instance : Vector { m_instances }) {
        if (instance->session() != &session)
            continue;
        retire(*instance);
        for (auto client_id : instance->m_client_ids)
            Application::the().did_disconnect_request_server_client(client_id);
        if (instance->m_ui_client)
            Application::the().did_disconnect_request_server_client(instance->m_ui_client->request_server_client_id());
    }
}

void RequestServerManager::retire_once_idle(RequestServerInstance& instance)
{
    if (!instance.site().has_value() || !instance.m_client_ids.is_empty())
        return;
    instance.m_retire_once_idle = true;
    if (instance.is_idle())
        retire(instance);
}

void RequestServerManager::did_finish_work(RequestServerInstance& instance)
{
    if (!instance.m_retire_once_idle || !instance.is_idle())
        return;
    // Retiring the instance drops the connection whose callback may be running.
    Core::deferred_invoke([weak_instance = instance.make_weak_ptr()] {
        if (auto instance = weak_instance.strong_ref(); instance && instance->m_retire_once_idle)
            the().retire_once_idle(*instance);
    });
}

void RequestServerManager::retire_idle_instances()
{
    for (auto& instance : Vector { m_instances })
        retire_once_idle(*instance);
}

static constexpr auto rejected_certificate_lifetime = AK::Duration::from_seconds(30);

static void remove_stale_rejections(Vector<BrowsingSession::RejectedCertificate>& rejections)
{
    auto now = MonotonicTime::now_coarse();
    rejections.remove_all_matching([&](auto const& rejection) { return now - rejection.rejected_at > rejected_certificate_lifetime; });
}

void RequestServerManager::did_reject_certificate(BrowsingSession& session, BrowsingSession::CertificateException certificate)
{
    auto& rejections = session.rejected_certificates.ensure(certificate_exception_key(certificate.host, certificate.port));
    remove_stale_rejections(rejections);
    // The latest rejection of a certificate has the errors it fails for now.
    rejections.remove_all_matching([&](auto const& rejection) { return rejection.certificate.fingerprint == certificate.fingerprint; });
    rejections.append({ .certificate = move(certificate), .rejected_at = MonotonicTime::now_coarse() });
}

// Warnings identify only the host and port. If recent rejections disagree, offering any certificate risks trusting
// one other than the certificate that triggered the warning.
Optional<BrowsingSession::RejectedCertificate> RequestServerManager::rejected_certificate(BrowsingSession& session, URL::URL const& url) const
{
    auto key = certificate_exception_key(url.serialized_host().to_byte_string(), url.port_or_default());
    auto rejections = session.rejected_certificates.get(key);
    if (!rejections.has_value())
        return {};

    remove_stale_rejections(*rejections);
    if (rejections->is_empty()) {
        session.rejected_certificates.remove(key);
        return {};
    }
    if (rejections->size() != 1)
        return {};
    return rejections->first();
}

void RequestServerManager::trust_certificate(BrowsingSession& session, BrowsingSession::CertificateException const& certificate)
{
    // A trusted certificate is no longer a candidate for a later warning about the same host and port.
    if (auto rejections = session.rejected_certificates.get(certificate_exception_key(certificate.host, certificate.port)); rejections.has_value())
        rejections->remove_all_matching([&](auto const& rejection) { return rejection.certificate == certificate; });

    if (session.trusted_certificates.contains_slow(certificate))
        return;

    // Match RequestServer's latest trusted errors for this certificate.
    session.trusted_certificates.remove_all_matching([&](auto const& trusted) {
        return trusted.host == certificate.host && trusted.port == certificate.port && trusted.fingerprint == certificate.fingerprint;
    });

    for (auto& instance : m_instances) {
        if (instance->session() == &session)
            (void)send_sync_to_helper<Messages::RequestServerControl::TrustCertificate>(instance->control_client(), certificate.host, certificate.port, certificate.fingerprint, certificate.errors, certificate.error_details);
    }

    session.trusted_certificates.append(certificate);
}

void RequestServerManager::disk_cache_settings_changed()
{
    auto settings = Application::settings().disk_cache_settings();
    for (auto& instance : m_instances)
        instance->control_client().async_set_disk_cache_settings(settings);

    evict_least_recently_used_cache_entries_if_needed();
}

void RequestServerManager::web_request_interception_changed()
{
    for (auto& instance : m_instances) {
        auto events = ExtensionWebRequests::observed_events(instance->session()->is_private());
        // Requests arrive on other connections, so the filter must be in place before the Hub answers the extension.
        (void)send_sync_to_helper<Messages::RequestServerControl::SetWebRequestInterception>(instance->control_client(), events.before_request, events.before_send_headers, events.headers_received, events.finished, events.request_body_url_patterns, events.observed_url_patterns);
    }
}

void RequestServerManager::dns_settings_changed()
{
    for (auto& instance : m_instances)
        apply_dns_settings(instance->control_client());
}

ByteString RequestServerManager::sites_directory() const
{
    return LexicalPath::join(Application::request_server_options().cache_path, "RequestServer"sv, "Sites"sv).string();
}

// The sandbox of a RequestServer does not stop it from asking whether a path exists, so a name that it could work out
// itself would tell it which other sites the user has visited.
ByteString RequestServerManager::cache_path_for_site(Utf16String const& site) const
{
    auto site_bytes = site.to_byte_string();
    auto digest = MUST(Crypto::Authentication::hmac(Crypto::Hash::HashKind::SHA256, m_site_cache_key, site_bytes.bytes()));
    return LexicalPath::join(sites_directory(), encode_hex(digest.bytes())).string();
}

ByteBuffer RequestServerManager::load_or_create_site_cache_key() const
{
    auto path = LexicalPath::join(Application::request_server_options().cache_path, "RequestServer"sv, "SiteCacheKey"sv);

    // NB: Only a regular file of the key's size is read, so a link or a special file such as a FIFO is never followed or
    //     waited on.
    auto read_key = [&]() -> ErrorOr<ByteBuffer> {
        auto mode = Core::File::OpenMode::Read | Core::File::OpenMode::NoFollow;
#if !defined(AK_OS_WINDOWS)
        // NB: Opening a FIFO for reading waits for a writer unless the open is non-blocking.
        mode |= Core::File::OpenMode::Nonblocking;
#endif
        auto file = TRY(Core::File::open(path.string(), mode));
        auto stat = TRY(file->stat());
        if (!S_ISREG(stat.st_mode) || static_cast<u64>(stat.st_size) != site_cache_key_size)
            return Error::from_errno(EINVAL);
        auto key = TRY(ByteBuffer::create_uninitialized(site_cache_key_size));
        TRY(file->read_until_filled(key.bytes()));
        return key;
    };
    if (auto key = read_key(); !key.is_error())
        return key.release_value();

    // Nothing can find the caches of sites that were named with another key.
    (void)FileSystem::remove(sites_directory(), FileSystem::RecursionMode::Allowed);

    auto key = MUST(ByteBuffer::create_uninitialized(site_cache_key_size));
    fill_with_random(key.bytes());

    auto store_key = [&]() -> ErrorOr<void> {
        TRY(Core::Directory::create(path.parent(), Core::Directory::CreateDirectories::Yes));
        // NB: The old key file is unlinked and a new one created, so that a link left in its place is never written through.
        (void)FileSystem::remove(path.string(), FileSystem::RecursionMode::Disallowed);
        auto file = TRY(Core::File::open(path.string(), Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew, 0600));
        return file->write_until_depleted(key.bytes());
    };
    if (auto result = store_key(); result.is_error())
        warnln("Unable to store the site cache key: {}", result.error());

    return key;
}

// Private sessions keep nothing in the cache directories of their RequestServers.
bool RequestServerManager::is_live_cache_path(ByteString const& path) const
{
    return any_of(m_instances, [&](auto const& instance) {
        return instance->session()->is_private() == IsPrivate::No && instance->cache_path() == path;
    });
}

Vector<ByteString> RequestServerManager::dormant_site_cache_paths()
{
    Vector<ByteString> paths;
    Core::DirIterator iterator(sites_directory(), Core::DirIterator::SkipParentAndBaseDir);
    while (iterator.has_next()) {
        auto path = iterator.next_full_path();
        if (!is_live_cache_path(path))
            paths.append(move(path));
    }
    return paths;
}

// NB: A RequestServer can plant links in its cache directory, so they are neither followed nor counted.
static void for_each_file_under(ByteString const& directory, Function<void(struct stat const&)> const& callback)
{
#ifdef AK_OS_WINDOWS
    // FIXME: Walk with directory handles, so that an entry swapped for a reparse point mid-walk is not followed.
    if (FileSystem::is_link(directory))
        return;
    Core::DirIterator iterator(directory, Core::DirIterator::SkipParentAndBaseDir);
    while (iterator.has_next()) {
        auto path = iterator.next_full_path();
        if (FileSystem::is_link(path))
            continue;
        auto stat = Core::File::stat(path);
        if (stat.is_error())
            continue;
        if (S_ISDIR(stat.value().st_mode))
            for_each_file_under(path, callback);
        else if (S_ISREG(stat.value().st_mode))
            callback(stat.value());
    }
#else
    // NB: The totals are kept and used again without another walk, so one entry that cannot be read must not cut them
    //     short.
    FileSystem::EntryCallback visit = [&](int, StringView, struct stat const& stat) -> ErrorOr<void> {
        if (S_ISREG(stat.st_mode))
            callback(stat);
        return {};
    };
    (void)FileSystem::for_each_entry_without_following_links(directory, visit, FileSystem::UnreadableEntries::Skip);
#endif
}

static UnixDateTime last_use_of_site_cache(ByteString const& path)
{
    UnixDateTime last_use;
    for_each_file_under(path, [&](struct stat const& stat) {
        last_use = max(last_use, UnixDateTime::from_seconds_since_epoch(stat.st_mtime));
    });
    return last_use;
}

RequestServerManager::DormantSiteCache RequestServerManager::measure_site_cache(ByteString const& path)
{
    DormantSiteCache cache;
    for_each_file_under(path, [&](struct stat const& stat) {
        cache.last_use = max(cache.last_use, UnixDateTime::from_seconds_since_epoch(stat.st_mtime));
        cache.size += stat.st_size;
    });
    return cache;
}

NonnullRefPtr<Core::Promise<Requests::CacheSizes>> RequestServerManager::estimate_cache_size_accessed_since(UnixDateTime since)
{
    struct Estimation : public RefCounted<Estimation> {
        Requests::CacheSizes sizes;
        size_t pending { 0 };
        NonnullRefPtr<Core::Promise<Requests::CacheSizes>> promise { Core::Promise<Requests::CacheSizes>::construct() };
    };
    auto estimation = adopt_ref(*new Estimation);

    for (auto const& path : dormant_site_cache_paths()) {
        for_each_file_under(path, [&](struct stat const& stat) {
            estimation->sizes.total += stat.st_size;
            if (UnixDateTime::from_seconds_since_epoch(stat.st_mtime) >= since)
                estimation->sizes.since_requested_time += stat.st_size;
        });
    }

    auto settle = [estimation] {
        if (--estimation->pending == 0)
            estimation->promise->resolve(estimation->sizes);
    };

    estimation->pending = m_instances.size() + 1;
    for (auto& instance : m_instances) {
        instance->control_client().estimate_cache_size_accessed_since(since)->when_resolved([estimation, settle](Requests::CacheSizes sizes) {
                                                                                estimation->sizes.total += sizes.total;
                                                                                estimation->sizes.since_requested_time += sizes.since_requested_time;
                                                                                settle();
                                                                            })
            .when_rejected([settle](Error&) { settle(); });
    }
    settle();

    return estimation->promise;
}

NonnullRefPtr<Core::Promise<Empty>> RequestServerManager::clear_cache(UnixDateTime since)
{
    struct Clearing : public RefCounted<Clearing> {
        size_t pending { 0 };
        NonnullRefPtr<Core::Promise<Empty>> promise { Core::Promise<Empty>::construct() };
    };
    auto clearing = adopt_ref(*new Clearing);

    // Dormant sites lose their whole cache if any file was used since the cutoff.
    for (auto const& path : dormant_site_cache_paths()) {
        if (last_use_of_site_cache(path) >= since)
            (void)FileSystem::remove(path, FileSystem::RecursionMode::Allowed);
    }
    m_dormant_site_caches.clear();

    auto settle = [clearing] {
        if (--clearing->pending == 0)
            clearing->promise->resolve({});
    };

    clearing->pending = m_instances.size() + 1;
    for (auto& instance : m_instances) {
        instance->control_client().clear_cache(since)->when_resolved([settle](Empty) { settle(); }).when_rejected([settle](Error&) { settle(); });
    }
    settle();

    return clearing->promise;
}

void RequestServerManager::clear_cache_of_site(Utf16String const& site)
{
    // FIXME: Without site RequestServers, the responses of all sites share one cache, which cannot tell them apart.
    if (!uses_site_request_servers())
        return;

    auto path = cache_path_for_site(site);
    if (!is_live_cache_path(path)) {
        auto result = FileSystem::remove(path, FileSystem::RecursionMode::Allowed);
        if (!m_dormant_site_caches.has_value())
            return;
        // NB: What could not be removed still counts against the size limit.
        if (result.is_error() && FileSystem::exists(path))
            m_dormant_site_caches->set(path, measure_site_cache(path));
        else
            m_dormant_site_caches->remove(path);
        return;
    }
    for (auto& instance : m_instances) {
        if (instance->cache_path() == path)
            (void)instance->control_client().clear_cache(UnixDateTime::earliest());
    }
}

HashMap<ByteString, RequestServerManager::DormantSiteCache>& RequestServerManager::dormant_site_caches()
{
    if (!m_dormant_site_caches.has_value()) {
        HashMap<ByteString, DormantSiteCache> caches;
        for (auto const& path : dormant_site_cache_paths())
            caches.set(path, measure_site_cache(path));
        m_dormant_site_caches = move(caches);
    }
    return *m_dormant_site_caches;
}

u64 RequestServerManager::maximum_disk_cache_size() const
{
    // Apply the per-server free-space limit to the combined caches too.
    auto maximum_size = Application::settings().disk_cache_settings().maximum_size;
    auto disk_space = FileSystem::compute_disk_space(LexicalPath { Application::request_server_options().cache_path });
    if (disk_space.is_error())
        return maximum_size;
    return static_cast<u64>(HTTP::compute_maximum_disk_cache_size(disk_space.value().free_bytes, maximum_size));
}

void RequestServerManager::disk_cache_size_changed(RequestServerInstance& instance, u64 size)
{
    instance.m_disk_cache_size = size;
    evict_least_recently_used_cache_entries_if_needed();
}

void RequestServerManager::evict_least_recently_used_cache_entries_if_needed()
{
    // Size reports after eviction trigger another pass if needed.
    if (Application::request_server_options().http_disk_cache_mode == HTTPDiskCacheMode::Disabled)
        return;
    if (m_cache_eviction_start_time.has_value() && MonotonicTime::now() - *m_cache_eviction_start_time < cache_eviction_timeout)
        return;

    auto maximum_size = maximum_disk_cache_size();

    u64 total_size = 0;
    for (auto const& [path, cache] : dormant_site_caches())
        total_size += cache.size;
    for (auto const& instance : m_instances)
        total_size += instance->m_disk_cache_size;
    if (total_size <= maximum_size)
        return;

    struct Eviction : public RefCounted<Eviction> {
        u64 id { 0 };
        Vector<Requests::CacheAccessBucket> buckets;
        size_t pending { 0 };
        u64 target_size { 0 };
    };
    auto eviction = adopt_ref(*new Eviction);
    eviction->id = ++m_cache_eviction_id;
    eviction->target_size = maximum_size / 100 * cache_eviction_target_percent;
    m_cache_eviction_start_time = MonotonicTime::now();

    auto settle = [eviction] {
        if (--eviction->pending > 0)
            return;

        auto& manager = the();
        if (manager.m_cache_eviction_id != eviction->id)
            return;
        manager.m_cache_eviction_start_time.clear();

        auto& dormant_caches = manager.dormant_site_caches();
        for (auto const& [path, cache] : dormant_caches)
            eviction->buckets.append({ .last_access_time = cache.last_use, .size = cache.size });
        if (eviction->buckets.is_empty())
            return;

        // Keep the most recently used buckets that fit, and at least the most recent one.
        quick_sort(eviction->buckets, [](auto const& a, auto const& b) { return a.last_access_time > b.last_access_time; });
        auto cutoff = eviction->buckets.first().last_access_time;
        u64 kept_size = 0;
        for (auto const& bucket : eviction->buckets) {
            kept_size += bucket.size;
            if (kept_size > eviction->target_size)
                break;
            cutoff = bucket.last_access_time;
        }

        for (auto& instance : manager.m_instances)
            instance->control_client().async_remove_cache_entries_accessed_before(cutoff);

        dormant_caches.remove_all_matching([&](auto const& path, auto const& cache) {
            if (cache.last_use >= cutoff)
                return false;
            (void)FileSystem::remove(path, FileSystem::RecursionMode::Allowed);
            return true;
        });
    };

    eviction->pending = m_instances.size() + 1;
    for (auto& instance : m_instances) {
        instance->control_client().retrieve_cache_access_profile(cache_access_granularity)->when_resolved([eviction, settle](Vector<Requests::CacheAccessBucket> buckets) {
                                                                                              eviction->buckets.extend(move(buckets));
                                                                                              settle();
                                                                                          })
            .when_rejected([settle](Error&) { settle(); });
    }
    settle();
}

}
