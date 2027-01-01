/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/Atomic.h>
#include <AK/Debug.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Resource.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/GeneratedPagesLoader.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFetch/Loader/LocalResources.h>
#include <LibGC/Function.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibHTTP/HSTSPreloadData.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWebCommon/Loader/FileResponseHeaders.h>
#include <LibWebCommon/Loader/UserAgent.h>

namespace Web {

extern "C" {
// Called by Bindings/Rust/src/loader/resource_loader.rs.
bool web_loader_may_make_speculative_request();
void web_loader_prefetch_dns(DOM::Document&, URL::FFI::RustUrl const*, URL::FFI::RustUrl const* source_url);
void web_loader_preconnect(DOM::Document*, URL::FFI::RustUrl const*, URL::FFI::RustUrl const* source_url, bool use_credentials);
}

// The callbacks of a load that RequestServer does not serve, shared by each way the load can end.
struct LocalLoadCallbacks : public RefCounted<LocalLoadCallbacks> {
    LocalLoadCallbacks(ResourceLoader::OnHeadersReceived on_headers_received, ResourceLoader::OnDataReceived on_data_received, ResourceLoader::OnComplete on_complete)
        : on_headers_received(move(on_headers_received))
        , on_data_received(move(on_data_received))
        , on_complete(move(on_complete))
    {
    }

    ResourceLoader::OnHeadersReceived on_headers_received;
    ResourceLoader::OnDataReceived on_data_received;
    ResourceLoader::OnComplete on_complete;
};

}

GC_UNTRACED_CAPTURE_WITH_ROOTED_CALLBACKS(Web::LocalLoadCallbacks);

namespace Web {

extern "C" {
// Defined in Bindings/Rust/src/html/navigator.rs.
void web_html_set_source_text_syntaxes(bool indented_stack_frames_and_single_line_native_functions);
}

static RefPtr<ResourceLoader>& resource_loader()
{
    static thread_local NeverDestroyed<RefPtr<ResourceLoader>> resource_loader;
    return *resource_loader;
}

// NB: This is set from the command line, before any agent starts.
static Optional<URL::URL>& proxy_autoconfig_url_storage()
{
    static Optional<URL::URL>& proxy_autoconfig_url = *new Optional<URL::URL>;
    return proxy_autoconfig_url;
}

void ResourceLoader::set_proxy_autoconfig_url(URL::URL url)
{
    proxy_autoconfig_url_storage() = move(url);
}

Optional<URL::URL> const& ResourceLoader::proxy_autoconfig_url()
{
    return proxy_autoconfig_url_storage();
}

void ResourceLoader::initialize(GC::Heap& heap)
{
    resource_loader() = adopt_ref(*new ResourceLoader(heap));
}

void ResourceLoader::shut_down()
{
    resource_loader() = nullptr;
}

void ResourceLoader::finish_websockets()
{
    if (!m_websocket_finishing_deadline.has_value())
        m_websocket_finishing_deadline = MonotonicTime::now() + WEBSOCKET_FINISHING_TIME_LIMIT;
    for (auto& [_, client] : m_site_request_clients) {
        if (client)
            client->finish_websockets(*m_websocket_finishing_deadline);
    }
    if (m_request_client)
        m_request_client->finish_websockets(*m_websocket_finishing_deadline);
}

void ResourceLoader::stop_all_requests()
{
    finish_websockets();

    // NB: A stopped request removes itself from the set.
    auto active_requests = m_active_requests;
    for (auto const& request : active_requests)
        request->stop();

    // Releasing a client queues its unanswered lookups. Drain those callbacks while the agent's heap is alive.
    m_site_request_clients.clear();
    m_host_permission_clients.clear();
    m_request_client = nullptr;
    stop_waiting_for_next_client();
}

bool ResourceLoader::is_initialized()
{
    return resource_loader() != nullptr;
}

// Called by Bindings/Rust/src/fetch/fetching.rs.
extern "C" bool web_resource_loader_is_initialized();

bool web_resource_loader_is_initialized()
{
    return ResourceLoader::is_initialized();
}

ResourceLoader& ResourceLoader::the()
{
    if (!resource_loader()) {
        dbgln("Web::ResourceLoader was not initialized");
        VERIFY_NOT_REACHED();
    }
    return *resource_loader();
}

ResourceLoader::ResourceLoader(GC::Heap& heap)
    : m_heap(heap)
{
}

Atomic<NavigatorCompatibilityMode, AK::MemoryOrder::memory_order_relaxed> ResourceLoader::s_navigator_compatibility_mode { default_navigator_compatibility_mode };

void ResourceLoader::set_navigator_compatibility_mode(NavigatorCompatibilityMode mode)
{
    s_navigator_compatibility_mode = mode;

    // A script reads two strings to tell engines apart that no navigator attribute covers: the frames of an error's
    // stack, and the source text of a built-in function. Both follow the engine the navigator claims.
    web_html_set_source_text_syntaxes(mode == NavigatorCompatibilityMode::Chrome);
}

void ResourceLoader::set_client(Optional<Utf16String> const& top_level_site, NonnullRefPtr<Requests::RequestClient> request_client)
{
    // NB: A client is only replaced once its RequestServer died, which the client may not have noticed yet.
    if (auto last_client = ensure_client_for(top_level_site))
        last_client->shutdown();
    ensure_client_for(top_level_site) = move(request_client);
    m_gave_up_on_next_client = false;

    auto waits = move(m_waits_for_next_client);
    for (auto& wait : waits)
        with_request_client(wait.network_isolation_key, move(wait.on_client));
    if (m_waits_for_next_client.is_empty() && m_next_client_time_limit_timer)
        m_next_client_time_limit_timer->stop();
}

static Optional<Utf16String> top_level_site_of(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key)
{
    return network_isolation_key.map([](auto const& key) { return key.top_level_site; });
}

RefPtr<Requests::RequestClient> ResourceLoader::request_client_for(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key) const
{
    return request_client_for_top_level_site(top_level_site_of(network_isolation_key));
}

RefPtr<Requests::RequestClient> ResourceLoader::request_client_for_top_level_site(Optional<Utf16String> const& top_level_site) const
{
    auto client = last_client_for(top_level_site);
    return client && client->is_open() ? client : nullptr;
}

static constexpr auto NEXT_CLIENT_TIME_LIMIT = AK::Duration::from_seconds(10);

void ResourceLoader::with_request_client(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, OnRequestClient on_client)
{
    auto client = last_client_for(top_level_site_of(network_isolation_key));
    if (!client || client->is_open()) {
        on_client(move(client));
        return;
    }

    m_waits_for_next_client.append({ network_isolation_key, move(on_client) });
    if (!m_next_client_time_limit_timer)
        m_next_client_time_limit_timer = Core::Timer::create_single_shot(NEXT_CLIENT_TIME_LIMIT, [this] {
            m_gave_up_on_next_client = true;
            stop_waiting_for_next_client();
        });
    // NB: A load sets the callbacks of its request only after this, so it can't fail right here.
    if (!m_next_client_time_limit_timer->is_active())
        m_next_client_time_limit_timer->start(m_gave_up_on_next_client ? AK::Duration::zero() : NEXT_CLIENT_TIME_LIMIT);
}

void ResourceLoader::stop_waiting_for_next_client()
{
    if (m_next_client_time_limit_timer)
        m_next_client_time_limit_timer->stop();
    auto waits = move(m_waits_for_next_client);
    for (auto& wait : waits)
        wait.on_client(nullptr);
}

RefPtr<Requests::RequestClient> ResourceLoader::last_client_for(Optional<Utf16String> const& top_level_site) const
{
    if (top_level_site.has_value()) {
        if (auto it = m_site_request_clients.find(*top_level_site); it != m_site_request_clients.end())
            return it->value;
    }
    return m_request_client;
}

RefPtr<Requests::RequestClient>& ResourceLoader::ensure_client_for(Optional<Utf16String> const& top_level_site)
{
    if (!top_level_site.has_value())
        return m_request_client;
    return m_site_request_clients.ensure(*top_level_site);
}

Vector<Utf16String> ResourceLoader::top_level_sites() const
{
    Vector<Utf16String> top_level_sites;
    for (auto const& entry : m_site_request_clients)
        top_level_sites.append(entry.key);
    return top_level_sites;
}

void ResourceLoader::disconnect_from_request_server_for_testing()
{
    for (auto& [_, client] : m_site_request_clients)
        client->shutdown();
    if (m_request_client)
        m_request_client->shutdown();
}

// Speculation warms up the RequestServer that the document's requests go through.
static Optional<HTTP::NetworkIsolationKey> speculative_network_isolation_key(GC::Ptr<DOM::Document> document)
{
    if (!document)
        return {};
    return Fetch::Fetching::determine_the_network_partition_key(document->relevant_settings_object());
}

static Atomic<u64> s_speculative_requests_for_testing = 0;

bool ResourceLoader::may_make_speculative_request()
{
    if (!current_loader_config()->config.network_prediction_enabled)
        return false;
    ++s_speculative_requests_for_testing;
    return true;
}

u64 ResourceLoader::speculative_requests_for_testing()
{
    return s_speculative_requests_for_testing.load();
}

void ResourceLoader::prefetch_dns(GC::Ptr<DOM::Document> document, URL::URL const& url, URL::URL const& source_url)
{
    if (url.scheme().is_one_of("file"sv, "data"sv) || URL::is_extension_scheme(url.scheme()))
        return;

    if (!document || document->content_blocking_enabled()) {
        if (ContentBlocker::the().is_filtered(url, source_url, ContentBlocker::ResourceType::Other)) {
            dbgln_if(SPAM_DEBUG, "ResourceLoader: Refusing to prefetch DNS for '{}': \033[31;1mURL was filtered\033[0m", url);
            return;
        }
    }

    // Speculation would resolve and connect without the proxy that the PAC file would have picked.
    if (proxy_autoconfig_url().has_value() || !may_make_speculative_request())
        return;

    with_request_client(speculative_network_isolation_key(document), [url](auto request_client) {
        if (request_client)
            request_client->ensure_connection(url, RequestServer::CacheLevel::ResolveOnly);
    });
}

bool web_loader_may_make_speculative_request()
{
    return ResourceLoader::may_make_speculative_request();
}

void web_loader_prefetch_dns(DOM::Document& document, URL::FFI::RustUrl const* rust_url, URL::FFI::RustUrl const* rust_source_url)
{
    if (!ResourceLoader::is_initialized())
        return;
    URL::URL url;
    url.set_from_rust(*rust_url);
    URL::URL source_url;
    source_url.set_from_rust(*rust_source_url);
    ResourceLoader::the().prefetch_dns(document, url, source_url);
}

void web_loader_preconnect(DOM::Document* document, URL::FFI::RustUrl const* rust_url, URL::FFI::RustUrl const* rust_source_url, bool use_credentials)
{
    if (!ResourceLoader::is_initialized())
        return;
    URL::URL url;
    url.set_from_rust(*rust_url);
    URL::URL source_url;
    source_url.set_from_rust(*rust_source_url);
    ResourceLoader::the().preconnect(document, url, source_url, use_credentials ? HTTP::Cookie::IncludeCredentials::Yes : HTTP::Cookie::IncludeCredentials::No);
}

void ResourceLoader::preconnect(GC::Ptr<DOM::Document> document, URL::URL const& url, URL::URL const& source_url, HTTP::Cookie::IncludeCredentials include_credentials)
{
    if (url.scheme().is_one_of("file"sv, "data"sv) || URL::is_extension_scheme(url.scheme()))
        return;

    if (!document || document->content_blocking_enabled()) {
        if (ContentBlocker::the().is_filtered(url, source_url, ContentBlocker::ResourceType::Other)) {
            dbgln_if(SPAM_DEBUG, "ResourceLoader: Refusing to pre-connect to '{}': \033[31;1mURL was filtered\033[0m", url);
            return;
        }
    }

    // Speculation would resolve and connect without the proxy that the PAC file would have picked.
    if (proxy_autoconfig_url().has_value() || !may_make_speculative_request())
        return;

    with_request_client(speculative_network_isolation_key(document), [url, include_credentials](auto request_client) {
        if (request_client)
            request_client->ensure_connection(url, RequestServer::CacheLevel::CreateConnection, include_credentials);
    });
}

String network_error_description(Requests::NetworkError network_error)
{
    return MUST(String::formatted("Request finished with error: {}", Requests::network_error_to_string(network_error)));
}

static ByteString sanitized_url_for_logging(URL::URL const& url)
{
    if (url.scheme() == "data"sv)
        return "[data URL]"sv;
    return url.to_byte_string();
}

bool ResourceLoader::is_preloaded_hsts_host(String const& host)
{
    return HTTP::HSTSPreloadData::the().is_known_preloaded_hsts_host(HTTP::HSTS::canonicalize_domain_name(host));
}

void ResourceLoader::look_up_known_hsts_host(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, String const& host, Function<void(bool is_known)> on_answer)
{
    with_request_client(network_isolation_key, [host, on_answer = move(on_answer)](auto request_client) mutable {
        if (!request_client) {
            Core::deferred_invoke([on_answer = move(on_answer)] { on_answer(true); });
            return;
        }
        request_client->look_up_known_hsts_host(host, move(on_answer));
    });
}

void ResourceLoader::look_up_authentication_entry(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, URL::URL const& url, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer)
{
    auto request_client = request_client_for(network_isolation_key);
    if (!request_client) {
        Core::deferred_invoke([on_answer = move(on_answer)] { on_answer({}); });
        return;
    }
    request_client->look_up_authentication_entry(url, network_isolation_key, realm, move(on_answer));
}

Function<void()> ResourceLoader::prompt_for_credentials(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, URL::URL const& url, ByteString const& realm, u64 page_id, Function<void(Optional<u64> entry_id)> on_complete)
{
    auto request_client = request_client_for(network_isolation_key);
    if (!request_client) {
        Core::deferred_invoke([on_complete = move(on_complete)] { on_complete({}); });
        return [] { };
    }
    return request_client->prompt_for_credentials(url, network_isolation_key, realm, page_id, move(on_complete));
}

void ResourceLoader::store_url_credentials(Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, URL::URL const& url, ByteString const& realm)
{
    if (auto request_client = request_client_for(network_isolation_key))
        request_client->store_url_credentials(url, network_isolation_key, realm);
}

static void log_request_start(Fetch::Engine::NetworkLoadRequest const& request)
{
    auto url_for_logging = sanitized_url_for_logging(*request.url());

    dbgln_if(SPAM_DEBUG, "ResourceLoader: Starting load of: \"{}\"", url_for_logging);
}

static void log_success(URL::URL const& url, Core::ElapsedTimer const& load_timer)
{
    auto url_for_logging = sanitized_url_for_logging(url);
    auto load_time_ms = load_timer.elapsed_time().to_milliseconds();

    dbgln_if(SPAM_DEBUG, "ResourceLoader: Finished load of: \"{}\", Duration: {}ms", url_for_logging, load_time_ms);
}

static void log_success(Fetch::Engine::NetworkLoadRequest const& request)
{
    log_success(*request.url(), request.load_timer());
}

template<typename ErrorType>
static void log_failure(URL::URL const& url, Core::ElapsedTimer const& load_timer, ErrorType const& error)
{
    auto url_for_logging = sanitized_url_for_logging(url);
    auto load_time_ms = load_timer.elapsed_time().to_milliseconds();

    dbgln("ResourceLoader: Failed load of: \"{}\", \033[31;1mError: {}\033[0m, Duration: {}ms", url_for_logging, error, load_time_ms);
}

template<typename ErrorType>
static void log_failure(Fetch::Engine::NetworkLoadRequest const& request, ErrorType const& error)
{
    log_failure(*request.url(), request.load_timer(), error);
}

// What kind of resource a blocked request was for, as the browser names it to the user.
static StringView blocked_resource_kind(Optional<Fetch::Infrastructure::Request::Destination> const& destination)
{
    using Destination = Fetch::Infrastructure::Request::Destination;
    if (!destination.has_value())
        return "Request"sv;
    switch (*destination) {
    case Destination::Script:
    case Destination::AudioWorklet:
    case Destination::PaintWorklet:
    case Destination::ServiceWorker:
    case Destination::SharedWorker:
    case Destination::Worker:
        return "Script"sv;
    case Destination::Image:
        return "Image"sv;
    case Destination::Style:
    case Destination::XSLT:
        return "Stylesheet"sv;
    case Destination::Font:
        return "Font"sv;
    case Destination::Audio:
    case Destination::Track:
    case Destination::Video:
        return "Media"sv;
    case Destination::Document:
    case Destination::Embed:
    case Destination::Frame:
    case Destination::IFrame:
    case Destination::Object:
        return "Frame"sv;
    case Destination::JSON:
    case Destination::Manifest:
    case Destination::Report:
    case Destination::Text:
    case Destination::WebIdentity:
        return "Request"sv;
    }
    VERIFY_NOT_REACHED();
}

static bool should_block_request(Fetch::Engine::NetworkLoadRequest const& request, GC::Ptr<Page> page)
{
    auto const& url = request.url().value();

    auto is_port_blocked = [](int port) {
        static constexpr auto ports = to_array({ 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42,
            43, 53, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 139,
            143, 179, 389, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 556, 563, 587, 601, 636,
            993, 995, 2049, 3659, 4045, 6000, 6379, 6665, 6666, 6667, 6668, 6669 });

        return ports.first_index_of(port).has_value();
    };

    if (is_port_blocked(url.port_or_default())) {
        log_failure(request, ByteString::formatted("Port #{} is blocked", url.port_or_default()));
        return true;
    }

    if (!page || (!url.scheme().is_one_of("http"sv, "https"sv) && page->content_blocking_enabled_for_url(request.top_level_creation_url()))) {
        auto source_url = request.source_url().value_or(url);
        if (ContentBlocker::the().is_filtered(url, source_url, request.destination(), request.initiator_type(), request.request_mode(), request.method())) {
            if (page)
                page->client().page_did_block_resource(url, blocked_resource_kind(request.destination()));
            return true;
        }
    }

    return false;
}

template<typename FileHandler, typename ErrorHandler>
void ResourceLoader::handle_file_load_request(Fetch::Engine::NetworkLoadRequest& request, GC::Ptr<Page> page, FileHandler on_file, ErrorHandler on_error)
{
    if (!page) {
        auto const error_message = ByteString("INTERNAL ERROR: No Page for file scheme request"sv);
        on_error(error_message);
        return;
    }

    auto const& url = request.url().value();

    FileRequest file_request(url.file_path(), [request, on_file, on_error, url](ErrorOr<Core::Handle> file_or_error) mutable {
        if (file_or_error.is_error()) {
            auto const message = ByteString::formatted("{}", file_or_error.error());
            on_error(message);
            return;
        }

        auto handle = file_or_error.release_value();

        auto maybe_is_valid_directory = Core::Directory::is_valid_directory(handle);
        if (!maybe_is_valid_directory.is_error() && maybe_is_valid_directory.value()) {
            auto maybe_response = load_file_directory_page(url.file_path());
            if (maybe_response.is_error()) {
                auto const message = ByteString::formatted("{}", maybe_response.error());
                on_error(message);
                return;
            }

            FileLoadResult load_result {
                .data = maybe_response.value().bytes(),
                .response_headers = HTTP::HeaderList::create({ { "Content-Type"sv, "text/html"sv } }),
            };
            on_file(load_result);
            return;
        }

        auto maybe_file = Core::File::adopt_handle(move(handle), Core::File::OpenMode::Read);
        if (maybe_file.is_error()) {
            on_error(ByteString::formatted("{}", maybe_file.error()));
            return;
        }

        auto file = maybe_file.release_value();

        auto st_or_error = file->stat();
        if (st_or_error.is_error()) {
            on_error(ByteString::formatted("{}", st_or_error.error()));
            return;
        }
        auto maybe_data = file->read_until_eof();
        if (maybe_data.is_error()) {
            on_error(ByteString::formatted("{}", maybe_data.error()));
            return;
        }

        FileLoadResult load_result {
            .data = maybe_data.value().bytes(),
            .response_headers = response_headers_for_file(request.url()->file_path(), maybe_data.value().bytes(), st_or_error.value().st_mtime),
        };
        on_file(load_result);
    });

    page->client().request_file(move(file_request));
}

template<typename ResourceHandler, typename ErrorHandler>
void ResourceLoader::handle_about_load_request(Fetch::Engine::NetworkLoadRequest const& request, ResourceHandler on_resource, ErrorHandler on_error)
{
    auto const& url = request.url().value();

    dbgln_if(SPAM_DEBUG, "Loading about: URL {}", url);

    // FIXME: Implement timing info for about requests.
    Requests::RequestTimingInfo timing_info {};

    auto page = load_about_page(url);
    if (page.is_error()) {
        on_error(page.release_error());
        return;
    }
    on_resource(page.value().data.bytes(), timing_info, *page.value().response_headers);
}

template<typename ResourceHandler, typename ErrorHandler>
void ResourceLoader::handle_resource_load_request(Fetch::Engine::NetworkLoadRequest const& request, ResourceHandler on_resource, ErrorHandler on_error)
{
    auto resource = load_resource(request.url().value());
    if (resource.is_error()) {
        on_error(resource.release_error());
        return;
    }

    // FIXME: Implement timing info for resource requests.
    FileLoadResult load_result {
        .data = resource.value().data.bytes(),
        .response_headers = resource.value().response_headers,
        .timing_info = {},
    };
    on_resource(load_result);
}

RefPtr<Fetch::Engine::NetworkTransportHandle> ResourceLoader::load(Fetch::Engine::NetworkLoadRequest& request, GC::Ptr<Page> page, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnCachedBodyAvailable on_cached_body_available, OnComplete on_complete, Requests::RequestClient::TransferLease transfer_lease)
{
    auto const& url = request.url().value();

    log_request_start(request);
    request.start_timer();

    if (should_block_request(request, page)) {
        on_complete(false, {}, "Request was blocked"sv, {});
        return nullptr;
    }

    if (url.scheme() == "about"sv) {
        auto callbacks = make_ref_counted<LocalLoadCallbacks>(move(on_headers_received), move(on_data_received), move(on_complete));
        handle_about_load_request(
            request,
            [callbacks, request](ReadonlyBytes data, Requests::RequestTimingInfo const& timing_info, HTTP::HeaderList const& response_headers) {
                log_success(request);
                callbacks->on_headers_received(nullptr, response_headers, {}, {}, Requests::CacheState::NotCached);
                callbacks->on_data_received(nullptr, Requests::ResponseData::from_bytes(data));
                callbacks->on_complete(true, timing_info, {}, {});
            },
            [this, callbacks, request](ByteString message) {
                Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(m_heap, GC::captures(callbacks, request, move(message)), [](auto& callbacks, auto& request, auto& message) {
                    log_failure(request, message);
                    Requests::RequestTimingInfo fixme_implement_timing_info {};
                    callbacks->on_complete(false, fixme_implement_timing_info, StringView(message), {});
                }));
            });
        return nullptr;
    }

    if (url.scheme() == "resource"sv) {
        auto callbacks = make_ref_counted<LocalLoadCallbacks>(move(on_headers_received), move(on_data_received), move(on_complete));
        handle_resource_load_request(
            request,
            [callbacks](FileLoadResult const& load_result) {
                callbacks->on_headers_received(nullptr, load_result.response_headers, {}, {}, Requests::CacheState::NotCached);
                callbacks->on_data_received(nullptr, Requests::ResponseData::from_bytes(load_result.data));
                callbacks->on_complete(true, load_result.timing_info, {}, {});
            },
            [callbacks](ByteString const& message) {
                Requests::RequestTimingInfo fixme_implement_timing_info {};
                callbacks->on_complete(false, fixme_implement_timing_info, StringView(message), {});
            });
        return nullptr;
    }

    if (url.scheme() == "file"sv) {
        auto callbacks = make_ref_counted<LocalLoadCallbacks>(move(on_headers_received), move(on_data_received), move(on_complete));
        handle_file_load_request(
            request,
            page,
            [request, callbacks](FileLoadResult const& load_result) {
                log_success(request);
                callbacks->on_headers_received(nullptr, load_result.response_headers, {}, {}, Requests::CacheState::NotCached);
                callbacks->on_data_received(nullptr, Requests::ResponseData::from_bytes(load_result.data));
                callbacks->on_complete(true, load_result.timing_info, {}, {});
            },
            [callbacks, request](ByteString const& message) {
                log_failure(request, message);
                callbacks->on_complete(false, {}, StringView(message), {});
            });

        return nullptr;
    }

    // The Hub process serves the files of WebExtensions, and only those that this process may load.
    if (URL::is_extension_scheme(url.scheme())) {
        if (!page) {
            on_complete(false, {}, "No page for an extension URL request"sv, {});
            return nullptr;
        }
        auto callbacks = make_ref_counted<LocalLoadCallbacks>(move(on_headers_received), move(on_data_received), move(on_complete));
        page->client().request_extension_resource(url, request.method(), request.client_document_id(), request.has_origin_of_url_unlike_client(), request.web_request_document_url(), request.url_that_redirected(), request.web_request_type(), [callbacks, request](Optional<ByteBuffer> data, Vector<HTTP::Header> response_headers) {
            if (!data.has_value()) {
                auto error = "The extension has no such file"sv;
                log_failure(request, error);
                callbacks->on_complete(false, {}, error, {});
                return;
            }
            log_success(request);
            auto headers = HTTP::HeaderList::create(move(response_headers));
            callbacks->on_headers_received(nullptr, *headers, {}, {}, Requests::CacheState::NotCached);
            callbacks->on_data_received(nullptr, Requests::ResponseData::from_bytes(*data));
            callbacks->on_complete(true, {}, {}, {});
        });
        return nullptr;
    }

    if (!url.scheme().is_one_of("http"sv, "https"sv)) {
        auto not_implemented_error = ByteString::formatted("Protocol not implemented: {}", url.scheme());
        log_failure(request, not_implemented_error);
        on_complete(false, {}, not_implemented_error, {});
        return nullptr;
    }

    // We cannot evaluate PAC files yet, and connecting directly would ignore the proxy that was asked for.
    if (proxy_autoconfig_url().has_value()) {
        dbgln("FIXME: Evaluate the PAC file to find the proxy for {}; failing the request", url);
        auto error = "PAC proxy configurations are not supported"sv;
        log_failure(request, error);
        on_complete(false, {}, error, {});
        return nullptr;
    }

    auto protocol_request = start_network_request(request, transfer_lease);
    if (!protocol_request) {
        on_complete(false, {}, "Failed to start network request"sv, {});
        return nullptr;
    }

    auto network_transport = Fetch::Engine::NetworkTransportHandle::create(*protocol_request);

    auto protocol_headers_received = [on_headers_received = move(on_headers_received), network_transport](auto const& response_headers, auto status_code, auto const& reason_phrase, auto cache_state) {
        on_headers_received(network_transport.ptr(), response_headers, move(status_code), reason_phrase, cache_state);
    };

    auto protocol_data_received = [on_data_received = move(on_data_received), network_transport](auto data) {
        on_data_received(network_transport.ptr(), move(data));
    };

    auto protocol_complete = [this, on_complete = move(on_complete), url, load_timer = request.load_timer(), &protocol_request = *protocol_request, network_transport](u64 total_size, Requests::RequestTimingInfo const& timing_info, Optional<Requests::NetworkError> const& network_error) {
        finish_network_request(protocol_request);

        NetworkRequestEnd network_request_end {
            .request_id = network_transport->request_id(),
            .transport_id = network_transport->id(),
            .total_size = total_size,
            .network_error = network_error,
        };
        if (!network_error.has_value()) {
            log_success(url, load_timer);
            on_complete(true, timing_info, {}, network_request_end);
        } else {
            auto error_description = network_error_description(*network_error);
            log_failure(url, load_timer, error_description);
            on_complete(false, timing_info, error_description, network_request_end);
        }
    };

    auto protocol_cached_body_available = [on_cached_body_available = move(on_cached_body_available)](auto data) {
        on_cached_body_available(move(data));
    };

    protocol_request->set_unbuffered_request_callbacks(move(protocol_headers_received), move(protocol_data_received), move(protocol_cached_body_available), move(protocol_complete));
    protocol_request->set_stop_callback([this, &protocol_request = *protocol_request] {
        finish_network_request(protocol_request);
    });
    return network_transport;
}

static constexpr auto HOST_PERMISSION_CLIENT_IDLE_TIMEOUT = AK::Duration::from_seconds(5);

RefPtr<Requests::RequestClient> ResourceLoader::ensure_host_permission_client(URL::URL const& url, Utf16String const& site)
{
    if (auto it = m_host_permission_clients.find(site); it != m_host_permission_clients.end())
        return it->value.client;
    if (!m_host_permission_connector)
        return {};
    auto client = m_host_permission_connector(url);
    if (!client)
        return {};
    client->on_request_server_died = [this, site, dead_client = client->make_weak_ptr<Requests::RequestClient>()] {
        if (auto it = m_host_permission_clients.find(site); it != m_host_permission_clients.end() && it->value.client.ptr() == dead_client.ptr())
            m_host_permission_clients.remove(it);
    };
    m_host_permission_clients.set(site, { .client = client, .active_requests = {}, .idle_timer = {} });
    return client;
}

// NB: The RequestServer of a site that nothing else uses can end once this client is closed.
void ResourceLoader::close_host_permission_client_when_idle(Utf16String const& site)
{
    auto it = m_host_permission_clients.find(site);
    if (it == m_host_permission_clients.end() || !it->value.active_requests.is_empty())
        return;
    it->value.idle_timer = Core::Timer::create_single_shot(HOST_PERMISSION_CLIENT_IDLE_TIMEOUT, [this, site] {
        // NB: This also releases the timer, which must outlive its own callback.
        Core::deferred_invoke([client = m_host_permission_clients.take(site)] { });
    });
    it->value.idle_timer->start();
}

static void start_on_client(Requests::RequestClient& request_client, NonnullRefPtr<Requests::Request> protocol_request, Fetch::Engine::NetworkLoadRequest const& request, Optional<HTTP::NetworkIsolationKey> network_isolation_key, HTTP::Cookie::SameSiteContext same_site_context, Requests::RequestClient::TransferLease transfer_lease)
{
    auto cache_miss_notification = request.destination() == Fetch::Infrastructure::Request::Destination::Font
        ? Requests::RequestClient::CacheMissNotification::Yes
        : Requests::RequestClient::CacheMissNotification::No;
    auto originating_page_id = request.originating_page_id().map([](auto page_id) { return page_id.value(); }).value_or(0);
    auto headers = request.headers().with_normalized_values();
    (void)request_client.start_request(request.method(), request.url().value(), same_site_context, *headers, request.body(), request.cache_mode(), request.include_credentials(), transfer_lease, {}, cache_miss_notification, originating_page_id, move(network_isolation_key), request.web_request_type(), request.web_request_document_url(), request.client_document_id().map([](auto id) { return id.namespace_id; }), request.client_document_id().map([](auto id) { return id.local_id; }), request.redirect_chain_id(), request.allows_http_authentication(), request.authentication_entry_id(), move(protocol_request));
}

void ResourceLoader::start_on_next_client(NonnullRefPtr<Requests::Request> protocol_request, Fetch::Engine::NetworkLoadRequest const& request, Requests::RequestClient::TransferLease transfer_lease)
{
    with_request_client(request.network_isolation_key(), [this, protocol_request = move(protocol_request), request, transfer_lease](auto request_client) {
        auto was_stopped = !m_active_requests.contains(protocol_request);
        if (was_stopped)
            return;
        if (!request_client) {
            protocol_request->fail_to_start();
            return;
        }
        start_on_client(*request_client, protocol_request, request, request.network_isolation_key(), request.same_site_context(), transfer_lease);
    });
}

// The script of a page hears that its own request failed, and can decide whether to make it again. Nobody does so for a
// resource that a document refers to.
static bool may_be_repeated(Fetch::Engine::NetworkLoadRequest const& request)
{
    return request.method() == "GET"sv && request.destination().has_value() && !request.is_navigation_request();
}

RefPtr<Requests::Request> ResourceLoader::start_network_request(Fetch::Engine::NetworkLoadRequest const& request, Requests::RequestClient::TransferLease transfer_lease)
{
    auto network_isolation_key = request.network_isolation_key();
    auto same_site_context = request.same_site_context();
    RefPtr<Requests::RequestClient> request_client;
    Optional<Utf16String> host_permission_site;
    if (request.uses_host_permission()) {
        auto site = URL::Site::serialize_for_partitioning(request.url()->origin());
        if (site.has_value())
            request_client = ensure_host_permission_client(*request.url(), *site);
        if (request_client) {
            host_permission_site = site;
            network_isolation_key->top_level_site = site.release_value();
            network_isolation_key->has_cross_site_ancestor = true;
            same_site_context.status = HTTP::Cookie::SameSiteStatus::SameSite;
        }
    }

    if (!request_client)
        request_client = last_client_for(top_level_site_of(network_isolation_key));
    if (!request_client) {
        log_failure(request, "RequestServer is currently unavailable"sv);
        return nullptr;
    }

    auto protocol_request = Requests::Request::create();
    m_active_requests.set(protocol_request);
    if (host_permission_site.has_value()) {
        auto& client = m_host_permission_clients.find(*host_permission_site)->value;
        client.active_requests.set(protocol_request.ptr());
        client.idle_timer = nullptr;
    } else if (may_be_repeated(request)) {
        protocol_request->on_request_server_died_before_response = [this, &protocol_request = *protocol_request, request, transfer_lease] {
            start_on_next_client(protocol_request, request, transfer_lease);
        };
    }

    if (host_permission_site.has_value() || request_client->is_open())
        start_on_client(*request_client, protocol_request, request, move(network_isolation_key), same_site_context, transfer_lease);
    else
        start_on_next_client(protocol_request, request, transfer_lease);
    return protocol_request;
}

void ResourceLoader::finish_network_request(NonnullRefPtr<Requests::Request> protocol_request)
{
    if (!m_active_requests.remove(protocol_request))
        warnln("ResourceLoader: finish_network_request() called for request {}, which is not active", protocol_request->id());

    for (auto& [site, client] : m_host_permission_clients) {
        if (client.active_requests.remove(protocol_request.ptr())) {
            close_host_permission_client_when_idle(site);
            break;
        }
    }
}

NonnullRefPtr<PageNetworkLoader> PageNetworkLoader::create(Page& page)
{
    return adopt_ref(*new PageNetworkLoader(page));
}

PageNetworkLoader::PageNetworkLoader(Page& page)
    : m_page(page)
{
}

bool PageNetworkLoader::content_blocking_enabled_for_url(Optional<URL::URL> const& url) const
{
    return m_page->content_blocking_enabled_for_url(url);
}

void PageNetworkLoader::did_block_resource(URL::URL const& url, Optional<Fetch::Infrastructure::Request::Destination> const& destination)
{
    m_page->client().page_did_block_resource(url, blocked_resource_kind(destination));
}

bool PageNetworkLoader::can_load() const
{
    return ResourceLoader::is_initialized();
}

RefPtr<Fetch::Engine::NetworkTransportHandle> PageNetworkLoader::load(Fetch::Engine::NetworkLoadRequest& request, OnHeadersReceived on_headers_received, OnDataReceived on_data_received, OnCachedBodyAvailable on_cached_body_available, OnComplete on_complete, Requests::RequestClient::TransferLease transfer_lease)
{
    return ResourceLoader::the().load(request, m_page.ptr(), move(on_headers_received), move(on_data_received), move(on_cached_body_available), move(on_complete), transfer_lease);
}

}
