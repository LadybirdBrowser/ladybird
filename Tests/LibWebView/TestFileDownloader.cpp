/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/Mutex.h>
#include <AK/Optional.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/String.h>
#include <AK/StringBuilder.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/PartitionedRequestServerClient.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/ReportSubmission.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/Utilities.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/socket.h>

#if defined(AK_OS_MACOS)
#    include <sys/xattr.h>
#endif

namespace {

enum class RangeSupport {
    Yes,
    No,
};

enum class RangeRequestBehavior {
    Serve,
    Reject429,
    Reject403,
};

enum class Validator {
    Yes,
    No,
    ChangesBetweenResponses,
};

enum class StallBehavior {
    None,
    StallFirstRangeRequest,
    TrickleFirstRangeRequest,
};

class TestHttpServer {
public:
    TestHttpServer(ByteBuffer body, RangeSupport range_support, RangeRequestBehavior range_request_behavior = RangeRequestBehavior::Serve, Validator validator = Validator::Yes, StallBehavior stall_behavior = StallBehavior::None)
        : m_body(move(body))
        , m_range_support(range_support)
        , m_range_request_behavior(range_request_behavior)
        , m_validator(validator)
        , m_stall_behavior(stall_behavior)
        , m_stall_pending(stall_behavior != StallBehavior::None)
    {
        m_socket = MUST(Core::System::socket(AF_INET, SOCK_STREAM, 0)).release();

        int reuse_address = 1;
        MUST(Core::System::setsockopt(m_socket, SOL_SOCKET, SO_REUSEADDR, &reuse_address, sizeof(reuse_address)));

        sockaddr_in address {};
        address.sin_family = AF_INET;
        address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        address.sin_port = 0;

        MUST(Core::System::bind(m_socket, reinterpret_cast<sockaddr*>(&address), sizeof(address)));
        MUST(Core::System::listen(m_socket, 16));
        // accept() must not block when a connection that poll() reported is gone by then.
        MUST(Core::System::fcntl(m_socket, F_SETFL, O_NONBLOCK));

        socklen_t address_size = sizeof(address);
        VERIFY(::getsockname(m_socket, reinterpret_cast<sockaddr*>(&address), &address_size) == 0);
        m_port = ntohs(address.sin_port);

        m_thread = Threading::Thread::construct("TestHttpServer"sv, [this] -> intptr_t {
            run();
            return 0;
        });
        m_thread->start();
    }

    ~TestHttpServer()
    {
        m_shutting_down.store(true);
        (void)m_thread->join();
        for (auto& thread : m_stalled_connection_threads)
            (void)thread->join();
        (void)Core::System::close(m_socket);
    }

    u16 port() const { return m_port; }

    void hold_responses(bool hold) { m_hold_responses.store(hold); }

    void answer_next_request_with(ByteString response)
    {
        MutexLocker locker { m_mutex };
        m_next_response = move(response);
    }

    void cut_off_next_body() { m_cut_off_next_body.store(true); }

    Vector<ByteString> range_requests()
    {
        MutexLocker locker { m_mutex };
        return m_range_requests;
    }

    bool received_tls_handshake() const { return m_received_tls_handshake.load(); }

    size_t request_count()
    {
        MutexLocker locker { m_mutex };
        return m_request_count;
    }

    Vector<ByteString> request_cookies()
    {
        MutexLocker locker { m_mutex };
        return m_request_cookies;
    }

    Vector<ByteString> request_authorizations()
    {
        MutexLocker locker { m_mutex };
        return m_request_authorizations;
    }

    size_t refused_count()
    {
        MutexLocker locker { m_mutex };
        return m_refused_count;
    }

private:
    // A connection made to wake accept() can be lost to a signal, so poll and recheck for shutdown instead.
    void run()
    {
        while (!m_shutting_down.load()) {
            pollfd poll_fd { .fd = m_socket, .events = POLLIN, .revents = 0 };
            auto ready = Core::System::poll({ &poll_fd, 1 }, 100);
            if (ready.is_error() && ready.error().code() != EINTR)
                return;
            if (ready.is_error() || ready.value() == 0)
                continue;

            auto client = ::accept(m_socket, nullptr, nullptr);
            if (client < 0) {
                if (errno == EAGAIN || errno == ECONNABORTED)
                    continue;
                return;
            }
            // Accepted sockets inherit O_NONBLOCK on some platforms.
            MUST(Core::System::fcntl(client, F_SETFL, 0));

            if (handle_connection(client))
                (void)Core::System::close(client);
        }
    }

    // Returns whether the caller still owns the client socket and should close it.
    bool handle_connection(int client)
    {
        StringBuilder request;
        Array<u8, 4096> buffer;

        while (!request.string_view().contains("\r\n\r\n"sv)) {
            auto read = Core::System::read(client, buffer);
            if (read.is_error() || read.value() == 0)
                return true;
            if (request.is_empty() && buffer[0] == 0x16) {
                m_received_tls_handshake.store(true);
                return true;
            }
            request.append(StringView { buffer.span().trim(read.value()) });
        }

        Optional<ByteString> range_header;
        ByteString cookie_header;
        ByteString authorization_header;
        for (auto line : request.string_view().split_view("\r\n"sv)) {
            if (line.starts_with("Range:"sv, CaseSensitivity::CaseInsensitive))
                range_header = line.substring_view(6).trim_whitespace();
            else if (line.starts_with("Cookie:"sv, CaseSensitivity::CaseInsensitive))
                cookie_header = line.substring_view(7).trim_whitespace();
            else if (line.starts_with("Authorization:"sv, CaseSensitivity::CaseInsensitive))
                authorization_header = line.substring_view(14).trim_whitespace();
        }

        {
            MutexLocker locker { m_mutex };
            ++m_request_count;
            if (range_header.has_value())
                m_range_requests.append(*range_header);
            m_request_cookies.append(move(cookie_header));
            m_request_authorizations.append(move(authorization_header));

            if (auto response = exchange(m_next_response, {}); response.has_value()) {
                (void)write_all(client, response->bytes());
                return true;
            }
        }

        while (m_hold_responses.load() && !m_shutting_down.load())
            (void)Core::System::sleep_ms(10);

        if (range_header.has_value() && m_range_request_behavior != RangeRequestBehavior::Serve) {
            {
                MutexLocker locker { m_mutex };
                ++m_refused_count;
            }

            StringBuilder rejection;
            if (m_range_request_behavior == RangeRequestBehavior::Reject429) {
                rejection.append("HTTP/1.1 429 Too Many Requests\r\n"sv);
                rejection.append("Retry-After: 1\r\n"sv);
            } else {
                rejection.append("HTTP/1.1 403 Forbidden\r\n"sv);
            }
            rejection.append("Content-Length: 0\r\n"sv);
            rejection.append("Connection: close\r\n\r\n"sv);

            (void)write_all(client, rejection.string_view().bytes());
            return true;
        }

        size_t start = 0;
        size_t end = m_body.size() - 1;
        auto is_partial = false;

        if (range_header.has_value() && m_range_support == RangeSupport::Yes) {
            auto value = range_header->view();
            if (value.starts_with("bytes="sv)) {
                auto parts = value.substring_view(6).split_view('-', SplitBehavior::KeepEmpty);
                if (parts.size() >= 1) {
                    if (auto parsed = parts[0].to_number<size_t>(); parsed.has_value())
                        start = *parsed;
                    if (parts.size() >= 2 && !parts[1].is_empty()) {
                        if (auto parsed = parts[1].to_number<size_t>(); parsed.has_value())
                            end = min(*parsed, m_body.size() - 1);
                    }
                    is_partial = start <= end;
                }
            }
        }

        if (!is_partial) {
            start = 0;
            end = m_body.size() - 1;
        }

        auto length = end - start + 1;

        StringBuilder response;
        response.appendff("HTTP/1.1 {}\r\n", is_partial ? "206 Partial Content"sv : "200 OK"sv);
        response.append("Content-Type: application/octet-stream\r\n"sv);
        response.appendff("Content-Length: {}\r\n", length);
        response.appendff("Accept-Ranges: {}\r\n", m_range_support == RangeSupport::Yes ? "bytes"sv : "none"sv);
        if (m_validator == Validator::Yes)
            response.append("ETag: \"test-etag\"\r\n"sv);
        else if (m_validator == Validator::ChangesBetweenResponses)
            response.appendff("ETag: \"{}\"\r\n", is_partial ? "changed-etag"sv : "test-etag"sv);
        if (is_partial)
            response.appendff("Content-Range: bytes {}-{}/{}\r\n", start, end, m_body.size());
        response.append("Connection: close\r\n\r\n"sv);

        // Keep this socket on another thread so the accept loop can serve replacement requests.
        if (is_partial && m_stall_pending.exchange(false)) {
            auto thread = Threading::Thread::construct("StalledConnection"sv, [this, client, response = response.to_byte_string(), start, length] -> intptr_t {
                (void)write_all(client, response.bytes());

                if (m_stall_behavior == StallBehavior::StallFirstRangeRequest) {
                    (void)write_all(client, m_body.bytes().slice(start, length / 2));

                    while (!m_shutting_down.load())
                        (void)Core::System::sleep_ms(50);
                } else {
                    static constexpr size_t trickle_chunk_size = 256 * KiB;

                    for (size_t offset = 0; offset < length && !m_shutting_down.load(); offset += trickle_chunk_size) {
                        if (!write_all(client, m_body.bytes().slice(start + offset, min(trickle_chunk_size, length - offset))))
                            break;
                        (void)Core::System::sleep_ms(50);
                    }
                }

                (void)Core::System::close(client);
                return 0;
            });
            thread->start();
            m_stalled_connection_threads.append(move(thread));
            return false;
        }

        if (!write_all(client, response.string_view().bytes()))
            return true;
        // The body repeats itself, so cut it off where a wrong offset for what follows would show.
        if (m_cut_off_next_body.exchange(false))
            length = 1'000'001;
        (void)write_all(client, m_body.bytes().slice(start, length));
        return true;
    }

    static bool write_all(int fd, ReadonlyBytes bytes)
    {
        while (!bytes.is_empty()) {
            auto written = Core::System::write(fd, bytes);
            if (written.is_error() || written.value() == 0)
                return false;
            bytes = bytes.slice(written.value());
        }
        return true;
    }

    ByteBuffer m_body;
    RangeSupport m_range_support;
    RangeRequestBehavior m_range_request_behavior { RangeRequestBehavior::Serve };
    Validator m_validator { Validator::Yes };
    int m_socket { -1 };
    u16 m_port { 0 };
    RefPtr<Threading::Thread> m_thread;
    Vector<NonnullRefPtr<Threading::Thread>> m_stalled_connection_threads;
    StallBehavior m_stall_behavior { StallBehavior::None };
    Atomic<bool> m_shutting_down { false };
    Atomic<bool> m_hold_responses { false };
    Atomic<bool> m_stall_pending { false };
    Atomic<bool> m_cut_off_next_body { false };

    Mutex m_mutex;
    Vector<ByteString> m_range_requests;
    Vector<ByteString> m_request_cookies;
    Vector<ByteString> m_request_authorizations;
    Optional<ByteString> m_next_response;
    Atomic<bool> m_received_tls_handshake { false };
    size_t m_request_count { 0 };
    size_t m_refused_count { 0 };
};

class DownloadWatcher final : public WebView::FileDownloaderObserver {
public:
    explicit DownloadWatcher(WebView::FileDownloader& downloader = WebView::Application::the().file_downloader())
        : WebView::FileDownloaderObserver(downloader)
    {
    }

    virtual void download_updated(WebView::FileDownloader::Download const& download) override
    {
        if (download.id != m_download_id)
            return;

        m_status = download.status;
        m_error = download.error;
        m_downloaded_size = download.downloaded_size;
        m_can_resume = download.can_resume;

        if (on_update)
            on_update(download);
    }

    void watch(u64 download_id) { m_download_id = download_id; }

    bool is_finished() const
    {
        return m_status != WebView::FileDownloader::DownloadStatus::InProgress
            && m_status != WebView::FileDownloader::DownloadStatus::Paused;
    }

    WebView::FileDownloader::DownloadStatus status() const { return m_status; }
    Optional<String> const& error() const { return m_error; }
    u64 downloaded_size() const { return m_downloaded_size; }
    bool can_resume() const { return m_can_resume; }

    Function<void(WebView::FileDownloader::Download const&)> on_update;

private:
    u64 m_download_id { NumericLimits<u64>::max() };
    WebView::FileDownloader::DownloadStatus m_status { WebView::FileDownloader::DownloadStatus::InProgress };
    Optional<String> m_error;
    u64 m_downloaded_size { 0 };
    bool m_can_resume { false };
};

ByteBuffer make_body(size_t size)
{
    auto body = MUST(ByteBuffer::create_uninitialized(size));
    for (size_t i = 0; i < size; ++i)
        body[i] = static_cast<u8>((i * 31 + (i >> 8) * 17) & 0xff);
    return body;
}

ByteString run_download(TestHttpServer& server, StringView destination_directory, StringView file_name, Function<void(u64, DownloadWatcher&)> during_download = {}, WebView::IsPrivate is_private = WebView::IsPrivate::No)
{
    auto& downloader = WebView::Application::the().file_downloader();

    DownloadWatcher watcher;
    auto destination = LexicalPath::join(destination_directory, file_name);
    auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port()));
    VERIFY(url.has_value());

    auto download_id = downloader.download_file(is_private, *url, destination);
    watcher.watch(download_id);

    if (during_download)
        during_download(download_id, watcher);

    Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });
    if (watcher.status() != WebView::FileDownloader::DownloadStatus::Completed)
        warnln("download did not complete: status {}, error {}", to_underlying(watcher.status()), watcher.error().value_or("(none)"_string));
    VERIFY(watcher.status() == WebView::FileDownloader::DownloadStatus::Completed);

    return destination.string();
}

void retry_download(u64 id)
{
    // The canceled or failed attempt is removed from the event loop.
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    WebView::Application::the().file_downloader().retry_download(id);
    VERIFY(WebView::Application::the().file_downloader().download(id)->status == WebView::FileDownloader::DownloadStatus::InProgress);
}

void expect_file_matches(StringView path, ReadonlyBytes expected)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto contents = MUST(file->read_until_eof());

    VERIFY(contents.size() == expected.size());
    VERIFY(contents.bytes() == expected);
}

#if defined(AK_OS_MACOS)
enum class QuarantineEvent : u8 {
    No,
    Yes,
};

void expect_file_is_quarantined(ByteString const& path, QuarantineEvent event)
{
    Array<char, 256> value {};
    auto size = getxattr(path.characters(), "com.apple.quarantine", value.data(), value.size(), 0, 0);
    VERIFY(size > 0);

    // The fields are the flags, the time, the agent and the identifier of the quarantine event.
    auto fields = StringView { value.data(), static_cast<size_t>(size) }.split_view(';', SplitBehavior::KeepEmpty);
    VERIFY(fields.size() == 4);
    VERIFY(fields[3].is_empty() == (event == QuarantineEvent::No));

    // With a quarantine event the system picks the agent, which is the quarantine identifier of this process if it
    // inherited one from whatever launched it.
    if (event == QuarantineEvent::No)
        VERIFY(fields[2] == "Ladybird"sv);
}
#endif

void expect_request_can_be_released_from_finish_callback(TestHttpServer& server, size_t expected_body_size)
{
    auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port()));
    VERIFY(url.has_value());

    auto request = MUST(WebView::Application::request_server_client())->start_request("GET"sv, *url, HTTP::Cookie::SameSiteContext::same_site());
    VERIFY(request);

    size_t delivered_size = 0;
    bool finished = false;

    request->set_body_delivery_paused(true);
    request->set_unbuffered_request_callbacks(
        [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
        },
        [&](Requests::ResponseData data) {
            delivered_size += data.bytes().size();
        },
        [](Core::ImmutableBytes) {
        },
        [&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) {
            request = nullptr;
            finished = true;
        });

    // Wait for RequestServer completion to release its reference while the response body remains paused. This makes
    // the finish callback release the final external reference to the request when body delivery resumes.
    Core::EventLoop::current().spin_until([&] { return request->ref_count() == 1; });

    request->resume_body_delivery();
    Core::EventLoop::current().spin_until([&] { return finished; });

    VERIFY(!request);
    VERIFY(delivered_size == expected_body_size);
}

void expect_request_can_be_exported_from_headers_callback(TestHttpServer& server, size_t expected_body_size)
{
    auto& request_client = *MUST(WebView::Application::request_server_client());
    auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port()));
    VERIFY(url.has_value());

    auto request = request_client.start_request("GET"sv, *url, HTTP::Cookie::SameSiteContext::same_site(), {}, {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes, Requests::RequestClient::TransferLease::Yes);
    VERIFY(request);

    size_t delivered_size = 0;
    bool finished = false;
    request->set_body_delivery_paused(true);
    request->set_unbuffered_request_callbacks(
        [&](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
            auto exported = MUST(request_client.export_request(*request));
            request = request_client.import_request(move(exported));
            VERIFY(request);
            request->set_unbuffered_request_callbacks(
                [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
                },
                [&](Requests::ResponseData data) {
                    delivered_size += data.bytes().size();
                },
                [](Core::ImmutableBytes) {
                },
                [&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> error) {
                    VERIFY(!error.has_value());
                    finished = true;
                });
        },
        [](Requests::ResponseData) {
            VERIFY_NOT_REACHED();
        },
        [](Core::ImmutableBytes) {
            VERIFY_NOT_REACHED();
        },
        [](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) {
            VERIFY_NOT_REACHED();
        });

    bool timed_out = false;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(10'000), [&] { timed_out = true; });
    timeout->start();
    Core::EventLoop::current().spin_until([&] { return finished || timed_out; });
    VERIFY(!timed_out);
    VERIFY(delivered_size == expected_body_size);
}

void expect_leased_request_is_torn_down_when_transferred_after_finishing(TestHttpServer& server, size_t expected_body_size, bool export_response = false)
{
    auto& request_client = *MUST(WebView::Application::request_server_client());

    auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port()));
    VERIFY(url.has_value());

    auto request = request_client.start_request("GET"sv, *url, HTTP::Cookie::SameSiteContext::same_site(), {}, {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes, Requests::RequestClient::TransferLease::Yes);
    VERIFY(request);

    bool finished = false;
    bool stopped = false;

    request->set_body_delivery_paused(true);
    request->set_unbuffered_request_callbacks(
        [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
        },
        [](Requests::ResponseData) {
        },
        [](Core::ImmutableBytes) {
        },
        [&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) {
            finished = true;
        });
    request->set_stop_callback([&] {
        stopped = true;
    });

    // Let RequestServer finish the request while its body stays paused. That's the state every navigation to a small or
    // cached document is in by the time the UI process adopts its response.
    Core::EventLoop::current().spin_until([&] { return request->is_finished(); });
    VERIFY(!finished);

    // Transferring a finished request must release the original client's reference.
    auto adopted_request = [&] {
        if (export_response) {
            auto exported = MUST(request_client.export_request(*request));
            VERIFY(request->ref_count() == 1);
            return request_client.import_request(move(exported));
        }
        return request_client.adopt_request(request_client.request_server_client_id(), request->id(), Requests::RequestClient::TransferLease::No, request_client.request_server_client_id());
    }();
    VERIFY(adopted_request);

    size_t delivered_size = 0;
    bool adopted_request_finished = false;

    adopted_request->set_unbuffered_request_callbacks(
        [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
        },
        [&](Requests::ResponseData data) {
            delivered_size += data.bytes().size();
        },
        [](Core::ImmutableBytes) {
        },
        [&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) {
            adopted_request_finished = true;
        });

    bool timed_out = false;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(10'000), [&] {
        timed_out = true;
    });
    timeout->start();

    Core::EventLoop::current().spin_until([&] { return ((export_response || stopped) && adopted_request_finished && request->ref_count() == 1) || timed_out; });
    VERIFY(!timed_out);
    VERIFY(!finished);
    VERIFY(delivered_size == expected_body_size);
}

URL::URL file_url(TestHttpServer const& server)
{
    return URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port())).release_value();
}

struct ProcessIDs {
    u64 child_id { 0 };
    pid_t pid { 0 };
};

Vector<ProcessIDs> request_server_processes()
{
    Vector<ProcessIDs> processes;
    WebView::Application::process_manager().for_each_process([&](WebView::Process& process) {
        if (process.type() == WebView::ProcessType::RequestServer)
            processes.append({ .child_id = process.child_id(), .pid = process.pid() });
    });
    return processes;
}

struct AdoptedDownloadOptions {
    WebView::DownloadRequestContext::Saved request_context;
    WebView::FileDownloader::MayIssueOwnRequests may_issue_own_requests { WebView::FileDownloader::MayIssueOwnRequests::Yes };
    Optional<WebView::FileDownloader::RequestCredentials> retry_credentials {};
    // Gets the client that made the request, and has every RequestServer suspended when the download adopts the response.
    WeakPtr<Requests::RequestClient>* suspended_owner_of_response { nullptr };
};

// Makes a request, and has a download adopt the response once its headers are there.
u64 adopt_download(TestHttpServer& server, LexicalPath const& destination, size_t body_size, AdoptedDownloadOptions const& options, WebView::BrowsingSession& session = WebView::Application::default_session())
{
    auto url = file_url(server);
    auto saved = options.request_context;
    saved.original_same_site_status = saved.same_site_context.status;
    WebView::DownloadRequestContext request_context { saved, url, url };
    auto key = request_context.network_isolation_key();
    RefPtr<WebView::PartitionedRequestServerClient> partitioned_client;
    if (key.has_value())
        partitioned_client = MUST(WebView::PartitionedRequestServerClient::connect(session, WebView::NavigationRequestSites { .top_level_site = key->top_level_site, .frame_site = key->frame_site }, {}));
    auto& request_client = partitioned_client ? partitioned_client->client() : *MUST(WebView::Application::request_server_client(session));
    auto request = request_client.start_request("GET"sv, url, request_context.same_site_context(), {}, {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes, Requests::RequestClient::TransferLease::Yes, {}, Requests::RequestClient::CacheMissNotification::No, 0, move(key));
    VERIFY(request);

    bool received_headers = false;
    request->set_body_delivery_paused(true);
    request->set_unbuffered_request_callbacks(
        [&](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) {
            received_headers = true;
        },
        [](Requests::ResponseData) {
        },
        [](Core::ImmutableBytes) {
        },
        [](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) {
        });
    Core::EventLoop::current().spin_until([&] { return received_headers; });
    if (options.suspended_owner_of_response) {
        *options.suspended_owner_of_response = request_client.make_weak_ptr<Requests::RequestClient>();
        for (auto const& process : request_server_processes())
            MUST(Core::System::kill(process.pid, SIGSTOP));
    }

    return WebView::Application::the().file_downloader().adopt_download(session, url, destination, body_size, move(request_context), request_client.request_server_client_id(), request->id(), request_client.request_server_client_id(), request->client(), options.may_issue_own_requests, options.retry_credentials);
}

void set_cookie(WebView::BrowsingSession& session, URL::URL const& url, StringView cookie_string, Optional<HTTP::Cookie::PartitionContext> const& partition_context = {})
{
    auto cookie = HTTP::Cookie::parse_cookie(url, cookie_string);
    VERIFY(cookie.has_value());
    session.cookie_jar->set_cookie(url, *cookie, HTTP::Cookie::Source::Http, partition_context, HTTP::Cookie::SameSiteContext::same_site());
}

constexpr HTTP::Cookie::SameSiteContext same_site_navigation { .status = HTTP::Cookie::SameSiteStatus::SameSite, .is_top_level_navigation = true, .is_safe_method = true };
constexpr HTTP::Cookie::SameSiteContext cross_site_navigation { .status = HTTP::Cookie::SameSiteStatus::CrossSite, .is_top_level_navigation = true, .is_safe_method = true };

ByteString run_adopted_cross_site_download(TestHttpServer& server, StringView destination_directory, StringView destination_name, ByteBuffer const& body, WebView::FileDownloader::MayIssueOwnRequests may_issue_own_requests, Optional<WebView::FileDownloader::RequestCredentials> retry_credentials = {}, Function<void(u64)> during_download = {}, WebView::BrowsingSession& session = WebView::Application::default_session())
{
    for (auto cookie : { "strict=1; SameSite=Strict"sv, "lax=1; SameSite=Lax"sv })
        set_cookie(session, file_url(server), cookie);

    DownloadWatcher watcher;
    auto destination = LexicalPath::join(destination_directory, destination_name);
    auto download_id = adopt_download(server, destination, body.size(), { { .same_site_context = cross_site_navigation }, may_issue_own_requests, retry_credentials }, session);
    watcher.watch(download_id);

    if (during_download)
        during_download(download_id);

    Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });

    return destination.string();
}

// Keeps its downloads for the next application of the test.
class ApplicationWithDatabase : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(ApplicationWithDatabase)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::No;
        browser_options.enable_content_blocker = WebView::EnableContentBlocker::No;
        // NB: In test mode, every application has a profile of its own.
        web_content_options.is_test_mode = WebView::IsTestMode::No;
    }
};

struct DownloadContext {
    StringView name;
    AdoptedDownloadOptions options;
    StringView cookies;
};

Array<DownloadContext, 8> download_contexts()
{
    auto site = "http://127.0.0.1"_utf16;
    auto embedder = "http://embedder.example"_utf16;
    HTTP::Cookie::SameSiteContext cross_site { .status = HTTP::Cookie::SameSiteStatus::CrossSite, .is_safe_method = true };
    HTTP::Cookie::SameSiteContext same_site { .status = HTTP::Cookie::SameSiteStatus::SameSite, .is_safe_method = true };
    auto all = "strict=1; lax=1; none=1"sv;
    return {
        DownloadContext { "cross-site-frame"sv, { { .same_site_context = cross_site, .top_level_site = embedder, .frame_site = site, .is_subframe_document = true, .parent_site = embedder } }, "framed=1"sv },
        DownloadContext { "frame-in-opaque-page"sv, { { .same_site_context = cross_site, .is_subframe_document = true } }, ""sv },
        DownloadContext { "same-site-frame-in-opaque-page"sv, { { .same_site_context = same_site, .is_subframe_document = true } }, ""sv },
        DownloadContext { "same-site-frame"sv, { { .same_site_context = same_site, .top_level_site = site, .frame_site = site, .is_subframe_document = true, .parent_site = site } }, all },
        DownloadContext { "same-site-link"sv, { { .same_site_context = same_site_navigation } }, all },
        DownloadContext { "same-site-link-without-credentials"sv, { .request_context = { .same_site_context = same_site_navigation }, .retry_credentials = WebView::FileDownloader::RequestCredentials::Omit }, ""sv },
        DownloadContext { "cross-site-link"sv, { { .same_site_context = cross_site_navigation } }, "lax=1; none=1"sv },
        DownloadContext { "browser"sv, { { .is_started_by_page = false, .same_site_context = {} } }, all },
    };
}

void set_cookies_for_download_contexts(URL::URL const& url)
{
    auto& session = WebView::Application::default_session();
    for (auto cookie : { "strict=1; SameSite=Strict"sv, "lax=1; SameSite=Lax"sv, "none=1; SameSite=None; Secure"sv })
        set_cookie(session, url, cookie);
    set_cookie(session, url, "framed=1; SameSite=None; Secure"sv, HTTP::Cookie::PartitionContext { .top_level_site = "http://embedder.example"_utf16, .has_cross_site_ancestor = true });
}

// The first request is the one that the download adopts the response of.
void expect_cookies_of_own_requests(TestHttpServer& server, size_t first, StringView expected)
{
    auto request_cookies = server.request_cookies();
    EXPECT(request_cookies.size() > first);
    for (size_t i = first; i < request_cookies.size(); ++i)
        EXPECT_EQ(request_cookies[i], expected);
}

}

TEST_CASE(report_submissions_apply_hsts_to_the_configured_endpoint)
{
    Test::HeadlessTestEnvironment environment { "TestReportHSTS"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    TestHttpServer server { {}, RangeSupport::No };
    auto endpoint = ByteString::formatted("http://reports.test:{}", server.port());
    constexpr auto name = "LADYBIRD_REPORTS_ENDPOINT"sv;
    auto previous = Core::Environment::get(name).map([](auto value) { return ByteString { value }; });
    TRY_OR_FAIL(Core::Environment::set(name, endpoint, Core::Environment::Overwrite::Yes));
    ScopeGuard restore_endpoint = [&] {
        if (previous.has_value())
            MUST(Core::Environment::set(name, *previous, Core::Environment::Overwrite::Yes));
        else
            MUST(Core::Environment::unset(name));
    };
    WebView::Application::default_session().hsts_store->store_policy("reports.test"_string, { AK::Duration::from_seconds(600), false });
    auto submission = WebView::ReportSubmission::create({ .manifest = "{}"sv, .attachments = {} });
    submission->start();
    VERIFY(Test::spin_until([&] { return server.received_tls_handshake() || server.request_count() > 0; }));
    submission->cancel();
    EXPECT(server.received_tls_handshake());
    EXPECT_EQ(server.request_count(), 0u);
}

TEST_CASE(own_requests_of_a_download_use_the_cookies_of_its_context)
{
    Test::HeadlessTestEnvironment environment { "TestDownloadCookies"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto body = make_body(12 * MiB);

    for (auto const& context : download_contexts()) {
        TestHttpServer server { body, RangeSupport::Yes };
        set_cookies_for_download_contexts(file_url(server));

        DownloadWatcher watcher;
        auto destination = LexicalPath::join(environment.directory(), context.name);
        watcher.watch(adopt_download(server, destination, body.size(), context.options));
        Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });

        expect_file_matches(destination.string(), body.bytes());
        EXPECT(!server.range_requests().is_empty());
        expect_cookies_of_own_requests(server, 1, context.cookies);
    }
}

enum class HandoverEnd {
    Answered,
    Canceled,
    RequestServerLost,
};

TEST_CASE(owner_of_an_adopted_response_stays_connected_until_the_handover_ends)
{
    Test::HeadlessTestEnvironment environment { "TestDownloadResponseOwner"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto body = make_body(64 * KiB);
    auto site = "http://127.0.0.1"_utf16;

    for (auto end : { HandoverEnd::Answered, HandoverEnd::Canceled, HandoverEnd::RequestServerLost }) {
        TestHttpServer server { body, RangeSupport::No };
        WeakPtr<Requests::RequestClient> owner;
        AdoptedDownloadOptions options {
            .request_context = { .same_site_context = same_site_navigation, .top_level_site = site, .frame_site = site },
            .suspended_owner_of_response = &owner,
        };
        DownloadWatcher watcher;
        auto destination = LexicalPath::join(environment.directory(), ByteString::formatted("adopted-{}", to_underlying(end)));
        auto id = adopt_download(server, destination, body.size(), options);
        watcher.watch(id);

        // Events that were already queued may hold the owner, too.
        for (size_t i = 0; i < 10; ++i)
            Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
        EXPECT(owner);
        EXPECT(!watcher.is_finished());

        auto suspended_request_servers = request_server_processes();
        switch (end) {
        case HandoverEnd::Answered:
            for (auto const& process : suspended_request_servers)
                MUST(Core::System::kill(process.pid, SIGCONT));
            break;
        case HandoverEnd::Canceled:
            WebView::Application::the().file_downloader().cancel_download(id);
            break;
        case HandoverEnd::RequestServerLost:
            for (auto const& process : suspended_request_servers) {
                auto& processes = WebView::Application::process_manager();
                processes.on_process_exited(processes.remove_process(process.child_id).release_value(), {});
            }
            break;
        }
        EXPECT(Test::spin_until([&] { return watcher.is_finished() && !owner; }));

        for (auto const& process : suspended_request_servers)
            MUST(Core::System::kill(process.pid, end == HandoverEnd::RequestServerLost ? SIGKILL : SIGCONT));
        if (end == HandoverEnd::Answered)
            expect_file_matches(destination.string(), body.bytes());
    }
}

TEST_CASE(own_requests_of_a_download_use_partitioned_cookies_once_redirected_to_another_site)
{
    Test::HeadlessTestEnvironment environment { "TestRedirectedDownloadCookies"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto& downloader = app->file_downloader();
    auto body = make_body(64 * KiB);
    TestHttpServer server { body, RangeSupport::No };
    TestHttpServer other_server { body, RangeSupport::No };

    auto site = "http://127.0.0.1"_utf16;
    auto other_url = ByteString::formatted("http://localhost:{}/file", other_server.port());
    auto parsed_other_url = URL::Parser::basic_parse(other_url).release_value();
    auto& session = WebView::Application::default_session();
    set_cookie(session, parsed_other_url, "unpartitioned=1; SameSite=None; Secure"sv);
    set_cookie(session, parsed_other_url, "partitioned=1; SameSite=None; Secure"sv, HTTP::Cookie::PartitionContext { .top_level_site = site });

    AdoptedDownloadOptions options {
        .request_context = {
            .same_site_context = { .status = HTTP::Cookie::SameSiteStatus::SameSite, .is_safe_method = true },
            .top_level_site = site,
            .frame_site = site,
            .is_subframe_document = true,
            .parent_site = site,
        },
        .retry_credentials = WebView::FileDownloader::RequestCredentials::Include,
    };
    DownloadWatcher watcher;
    auto destination = LexicalPath::join(environment.directory(), "redirected"sv);
    auto id = adopt_download(server, destination, body.size(), options);
    watcher.watch(id);
    downloader.cancel_download(id);
    server.answer_next_request_with(ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", other_url));
    retry_download(id);
    Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });

    expect_file_matches(destination.string(), body.bytes());
    EXPECT_EQ(other_server.request_cookies(), Vector<ByteString> { "partitioned=1" });
}

TEST_CASE(redirected_retry_of_a_top_level_download_is_cross_site)
{
    Test::HeadlessTestEnvironment environment { "TestRedirectedTopLevelDownloadCookies"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto body = make_body(64 * KiB);
    TestHttpServer server { body, RangeSupport::No };
    TestHttpServer other_server { body, RangeSupport::No };

    auto other_url = ByteString::formatted("http://localhost:{}/file", other_server.port());
    set_cookies_for_download_contexts(URL::Parser::basic_parse(other_url).release_value());

    DownloadWatcher watcher;
    auto destination = LexicalPath::join(environment.directory(), "redirected"sv);
    server.answer_next_request_with("HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"sv);
    watcher.watch(adopt_download(server, destination, body.size(), { { .same_site_context = same_site_navigation } }));
    server.answer_next_request_with(ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", other_url));
    Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });

    expect_file_matches(destination.string(), body.bytes());
    EXPECT_EQ(other_server.request_cookies(), Vector<ByteString> { "lax=1; none=1" });
}

TEST_CASE(own_requests_of_a_top_level_download_are_authenticated)
{
    Test::HeadlessTestEnvironment environment { "TestDownloadAuthentication"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto body = make_body(12 * MiB);
    TestHttpServer server { body, RangeSupport::Yes };

    auto site = "http://127.0.0.1"_utf16;
    WebView::Application::default_session().authentication_store.set_credentials(site, file_url(server), "realm", { "user", "password" });

    DownloadWatcher watcher;
    auto destination = LexicalPath::join(environment.directory(), "authenticated"sv);
    watcher.watch(adopt_download(server, destination, body.size(), { { .same_site_context = same_site_navigation } }));
    Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });

    EXPECT(!server.range_requests().is_empty());
    for (auto const& authorization : server.request_authorizations())
        EXPECT_EQ(authorization, "Basic dXNlcjpwYXNzd29yZA=="sv);
}

TEST_CASE(own_requests_of_a_restored_download_use_the_cookies_of_its_context)
{
    auto directory = ByteString::formatted("{}/Ladybird-TestRestoredDownloadCookies-{}", Core::StandardPaths::tempfile_directory(), generate_random_uuid());
    TRY_OR_FAIL(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    ScopeGuard remove_directory = [&] { (void)FileSystem::remove(directory, FileSystem::RecursionMode::Allowed); };
    auto profile_path = LexicalPath::join(directory, "profile"sv).string();
    Array profile_arguments { "--profile-path"sv, profile_path.view() };
    signal(SIGPIPE, SIG_IGN);
    auto body = make_body(12 * MiB);

    // NB: Each application gets an environment of its own, since events that one leaves behind can't run without it.
    for (auto const& context : download_contexts()) {
        TestHttpServer server { body, RangeSupport::Yes };
        auto destination = LexicalPath::join(directory, context.name);
        u64 id = 0;
        {
            Test::HeadlessTestEnvironment environment { "TestRestoredDownloadCookiesBeforeRestart"sv };
            auto app = TRY_OR_FAIL(environment.create_application<ApplicationWithDatabase>(profile_arguments));
            auto& downloader = app->file_downloader();
            // NB: With one connection, the server gets no requests that the browser gives up as it quits.
            WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 1);
            id = adopt_download(server, destination, body.size(), context.options);
            VERIFY(Test::spin_until([&] { return downloader.download(id)->can_resume; }));
            downloader.pause_download(id);
            VERIFY(downloader.download(id)->status == WebView::FileDownloader::DownloadStatus::Paused);
        }

        Test::HeadlessTestEnvironment environment { "TestRestoredDownloadCookiesAfterRestart"sv };
        auto app = TRY_OR_FAIL(environment.create_application<ApplicationWithDatabase>(profile_arguments));
        set_cookies_for_download_contexts(file_url(server));
        auto& downloader = app->file_downloader();
        VERIFY(downloader.download(id).has_value());

        DownloadWatcher watcher;
        watcher.watch(id);
        auto first = server.request_count();
        downloader.resume_download(id);
        Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });

        expect_file_matches(destination.string(), body.bytes());
        expect_cookies_of_own_requests(server, first, context.cookies);
    }
}

TEST_CASE(own_requests_of_a_download_follow_hsts_policies)
{
    Test::HeadlessTestEnvironment environment { "TestDownloadHSTS"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto body = make_body(4 * KiB);
    auto& downloader = app->file_downloader();

    for (auto redirects : { false, true }) {
        auto session = WebView::Application::session_for_new_view(redirects ? WebView::IsPrivate::Yes : WebView::IsPrivate::No);
        auto& store = *session->hsts_store;
        TestHttpServer server { body, RangeSupport::No };
        TestHttpServer redirecting_server { body, RangeSupport::No };
        store.store_policy("download.test"_string, { .max_age = AK::Duration::from_seconds(600), .include_sub_domains = true });
        auto url = URL::Parser::basic_parse(ByteString::formatted("http://sub.download.test:{}/file", server.port())).release_value();
        auto target = url;
        target.set_scheme("https"sv);
        if (redirects) {
            redirecting_server.answer_next_request_with(ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", url));
            url = file_url(redirecting_server);
        }

        auto site = "https://download.test"_utf16;
        auto instance = TRY_OR_FAIL(WebView::Application::request_server_manager().instance_for_site(*session, site));
        auto& control = instance->control_client();
        auto retrieve = move(control.on_retrieve_http_cookie);
        ScopeGuard restore_callback = [&] { control.on_retrieve_http_cookie = move(retrieve); };
        control.on_retrieve_http_cookie = [&](int client_id, URL::URL const& request_url, auto const& context, auto same_site) {
            if (request_url.equals(target)) {
                EXPECT(context.has_value() && context->top_level_site == site);
                EXPECT(instance->navigation_client_may_use_cookies_under(client_id, site));
                control.on_store_response_cookies_and_hsts_policy(client_id, request_url, context, same_site, {}, HTTP::HSTS::ParsedHSTSPolicy { AK::Duration::from_seconds(600), false });
            }
            return retrieve(client_id, request_url, context, same_site);
        };

        DownloadWatcher watcher;
        auto destination = LexicalPath::join(environment.directory(), ByteString::formatted("hsts-{}", redirects));
        auto id = downloader.download_file(*session, url, destination);
        watcher.watch(id);
        VERIFY(Test::spin_until([&] { return watcher.is_finished(); }));
        EXPECT_EQ(redirecting_server.request_count(), redirects ? 1u : 0u);
        EXPECT_EQ(server.request_count(), 0u);
        EXPECT(server.received_tls_handshake());
        EXPECT_EQ(watcher.status(), WebView::FileDownloader::DownloadStatus::Failed);
        auto download = downloader.download(id).release_value();
        EXPECT(download.url.equals(url));
        EXPECT_EQ(download.redirected_url, target.serialize());
        store.store_policy("download.test"_string, {});
        EXPECT(store.is_known_hsts_host("sub.download.test"sv));
        if (session->is_private() == WebView::IsPrivate::Yes)
            EXPECT(!WebView::Application::default_session().hsts_store->is_known_hsts_host("sub.download.test"sv));
        store.store_policy("sub.download.test"_string, {});
    }
}

TEST_CASE(private_download_rechecks_its_own_hsts_policy_on_resume_and_retry)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateDownloadHSTS"sv };
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto& downloader = app->file_downloader();
    WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 1);
    auto session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
    auto& regular = *WebView::Application::default_session().hsts_store;
    regular.store_policy("download.test"_string, { .max_age = AK::Duration::from_seconds(600) });
    TestHttpServer server { make_body(12 * MiB), RangeSupport::Yes };
    auto url = URL::Parser::basic_parse(ByteString::formatted("http://download.test:{}/file", server.port())).release_value();
    auto id = downloader.download_file(*session, url, LexicalPath::join(environment.directory(), "private"sv));
    VERIFY(Test::spin_until([&] { return downloader.download(id)->can_resume; }));
    downloader.pause_download(id);
    EXPECT_EQ(server.request_count(), 1u);

    regular.store_policy("download.test"_string, {});
    session->hsts_store->store_policy("download.test"_string, { .max_age = AK::Duration::from_seconds(600) });
    downloader.resume_download(id);
    EXPECT(!downloader.download(id)->can_resume);
    EXPECT_EQ(downloader.download(id)->downloaded_size, 0u);
    VERIFY(Test::spin_until([&] { return server.received_tls_handshake() || !server.range_requests().is_empty(); }));
    EXPECT(server.received_tls_handshake());
    EXPECT(server.range_requests().is_empty());
    downloader.cancel_download(id);
    retry_download(id);
    EXPECT_EQ(downloader.download(id)->redirected_url, MUST(String::formatted("https://download.test:{}/file", server.port())));
    downloader.cancel_download(id);
    EXPECT(!regular.is_known_hsts_host("download.test"sv));
}

TEST_CASE(private_download_outlives_its_windows)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateDownload"sv };
    auto const& test_directory = environment.directory();
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto body = make_body(12 * MiB);
    TestHttpServer server { body, RangeSupport::Yes };
    server.hold_responses(true);
    auto& downloader = app->file_downloader();
    auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port())).release_value();
    auto path = LexicalPath::join(test_directory, "ongoing-private.bin"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    WeakPtr<WebView::BrowsingSession> original;
    u64 id;
    {
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
        original = view->session().make_weak_ptr();
        auto cookie = HTTP::Cookie::parse_cookie(url, "marker=original"sv).release_value();
        original->cookie_jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
        id = downloader.download_file(view->session(), url, path);
    }
    Core::EventLoop::current().spin_until([] { return !WebView::Application::private_session_if_open(); });
    VERIFY(original);
    VERIFY(downloader.has_detached_downloads());
    auto next = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    VERIFY(next->session().cookie_jar->get_cookie(url, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site()).is_empty());
    VERIFY(downloader.downloads_of_session(WebView::IsPrivate::Yes).is_empty());

    server.hold_responses(false);
    Core::EventLoop::current().spin_until([&] { return !original; });
    expect_file_matches(path.string(), body.bytes());
    VERIFY(!downloader.has_detached_downloads());
    VERIFY(!server.range_requests().is_empty());
    for (auto const& cookies : server.request_cookies())
        VERIFY(cookies == "marker=original"sv);
    VERIFY(!downloader.download(id).has_value());
}

static void set_downloads_directory(ByteString const& path)
{
    VERIFY(setenv("XDG_DOWNLOAD_DIR", path.characters(), 1) == 0);
}

TEST_CASE(default_download_path_creates_a_missing_downloads_directory)
{
    Test::HeadlessTestEnvironment environment { "TestMissingDownloadsDirectory"sv };
    auto downloads_directory = LexicalPath::join(environment.directory(), "Downloads"sv).string();
    set_downloads_directory(downloads_directory);
    auto app = TRY_OR_FAIL(environment.create_application());

    auto path = TRY_OR_FAIL(app->default_path_for_downloaded_file("file.bin"sv));
    EXPECT_EQ(path.string(), LexicalPath::join(downloads_directory, "file.bin"sv).string());
    EXPECT(FileSystem::is_directory(downloads_directory));

    // Only the directory itself is created, not the one it is in.
    auto missing_parent = LexicalPath::join(environment.directory(), "missing"sv).string();
    set_downloads_directory(LexicalPath::join(missing_parent, "Downloads"sv).string());
    EXPECT(app->default_path_for_downloaded_file("file.bin"sv).is_error());
    EXPECT(!FileSystem::exists(missing_parent));

    // A relative path is not taken to be in the current directory.
    auto relative_directory = "TestMissingDownloadsDirectory-relative"sv;
    set_downloads_directory(relative_directory);
    EXPECT(app->default_path_for_downloaded_file("file.bin"sv).is_error());
    EXPECT(!FileSystem::exists(relative_directory));

    // A file in place of the directory is left alone.
    auto file_path = LexicalPath::join(environment.directory(), "file"sv).string();
    (void)TRY_OR_FAIL(Core::File::open(file_path, Core::File::OpenMode::Write));
    set_downloads_directory(file_path);
    EXPECT(app->default_path_for_downloaded_file("file.bin"sv).is_error());
    EXPECT(FileSystem::is_regular_file(file_path));

    // A link whose target is missing is left alone too, and its target is not created.
    auto link_path = LexicalPath::join(environment.directory(), "link"sv).string();
    TRY_OR_FAIL(Core::System::symlink(missing_parent, link_path));
    set_downloads_directory(link_path);
    EXPECT(app->default_path_for_downloaded_file("file.bin"sv).is_error());
    EXPECT(!FileSystem::exists(missing_parent));
}

namespace {

// Asks the user where to save each file, who cancels.
class SaveDialogApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(SaveDialogApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode.clear();
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }

    virtual NonnullRefPtr<Core::Promise<ByteString>> ask_user_for_download_path(ByteString const& file) const override
    {
        suggestion = file;
        return Core::Promise<ByteString>::rejected(Error::from_errno(ECANCELED));
    }

    mutable ByteString suggestion;
};

}

TEST_CASE(canceled_save_dialog_does_not_create_a_missing_downloads_directory)
{
    Test::HeadlessTestEnvironment environment { "TestCanceledSaveDialog"sv };
    auto downloads_directory = LexicalPath::join(environment.directory(), "Downloads"sv).string();
    set_downloads_directory(downloads_directory);
    auto app = TRY_OR_FAIL(environment.create_application<SaveDialogApplication>());

    (void)app->path_for_downloaded_file("file.bin"sv);
    EXPECT_EQ(app->suggestion, "file.bin"sv);
    EXPECT(!FileSystem::exists(downloads_directory));

    TRY_OR_FAIL(Core::System::mkdir(downloads_directory, 0755));
    (void)app->path_for_downloaded_file("file.bin"sv);
    EXPECT_EQ(app->suggestion, LexicalPath::join(downloads_directory, "file.bin"sv).string());
}

TEST_CASE(file_downloader)
{
    Test::HeadlessTestEnvironment environment { "TestFileDownloader"sv, 120 };
    auto const& test_directory = environment.directory();

    VERIFY(setenv("XDG_DOWNLOAD_DIR", test_directory.characters(), 1) == 0);
    signal(SIGPIPE, SIG_IGN);

    auto app = TRY_OR_FAIL(environment.create_application());

    {
        auto response_body = make_body(4 * KiB);
        TestHttpServer server { response_body, RangeSupport::No };

        expect_request_can_be_released_from_finish_callback(server, response_body.size());
        outln("release request from finish callback");
    }

    {
        auto response_body = make_body(4 * KiB);
        TestHttpServer server { response_body, RangeSupport::No };

        auto private_download_session = [] {
            WeakPtr<WebView::BrowsingSession> session;
            WebView::Application::request_server_manager().for_each_instance([&](auto& instance) {
                if (instance.session()->is_private() == WebView::IsPrivate::Yes)
                    session = instance.session()->make_weak_ptr();
                return IterationDecision::Continue;
            });
            return session;
        };
        WeakPtr<WebView::BrowsingSession> session;
        auto during_download = [&](auto, auto&) {
            session = private_download_session();
            VERIFY(session);
            VERIFY(!WebView::Application::private_session_if_open());
        };
        auto private_path = run_download(server, test_directory, "private.bin"sv, move(during_download), WebView::IsPrivate::Yes);
        expect_file_matches(private_path, response_body.bytes());
        Core::EventLoop::current().spin_until([&] { return !session; });
        outln("private download without a private window");

        auto& downloader = WebView::Application::the().file_downloader();
        auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port())).release_value();
        auto id = downloader.download_file(WebView::IsPrivate::Yes, url, LexicalPath::join(test_directory, "cancel-private.bin"sv));
        session = private_download_session();
        VERIFY(session);
        downloader.cancel_download(id);
        Core::EventLoop::current().spin_until([&] { return !session; });
        outln("cancel private download without a private window");

        {
            auto window_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
            retry_download(id);
            session = private_download_session();
            VERIFY(session && session.ptr() != window_session.ptr());
            downloader.cancel_download(id);
            Core::EventLoop::current().spin_until([&] { return !session; });

            id = downloader.download_file(WebView::IsPrivate::Yes, url, LexicalPath::join(test_directory, "retry-private.bin"sv));
            downloader.cancel_download(id);
            retry_download(id);
            downloader.cancel_download(id);
        }
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
        auto next_session = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
        downloader.retry_download(id);
        VERIFY(!downloader.download(id).has_value());
        outln("private retries never switch to a later window's session");

#if defined(AK_OS_MACOS)
        expect_file_is_quarantined(private_path, QuarantineEvent::No);
        outln("quarantine private download without an event");

        expect_file_is_quarantined(run_download(server, test_directory, "quarantined.bin"sv), QuarantineEvent::Yes);
        outln("quarantine as web download");
#endif
    }

    {
        auto response_body = make_body(4 * KiB);
        TestHttpServer server { response_body, RangeSupport::No };

        expect_leased_request_is_torn_down_when_transferred_after_finishing(server, response_body.size());
        outln("leased request torn down when transferred after finishing");
    }

    {
        auto response_body = make_body(4 * KiB);
        TestHttpServer server { response_body, RangeSupport::No };

        expect_leased_request_is_torn_down_when_transferred_after_finishing(server, response_body.size(), true);
        outln("leased request released when exported after finishing");
    }

    {
        auto response_body = make_body(4 * KiB);
        TestHttpServer server { response_body, RangeSupport::No };

        expect_request_can_be_exported_from_headers_callback(server, response_body.size());
        outln("export request from headers callback");
    }

    auto body = make_body(12 * MiB);

    {
        TestHttpServer server { body, RangeSupport::Yes };

        auto path = run_download(server, test_directory, "ranges.bin"sv);
        expect_file_matches(path, body.bytes());

        auto range_requests = server.range_requests();
        outln("multi-connection: {} requests, {} of them ranged", server.request_count(), range_requests.size());
        VERIFY(range_requests.size() >= 2);
    }

    {
        TestHttpServer server { body, RangeSupport::No };
        auto& downloader = WebView::Application::the().file_downloader();
        Optional<u64> id;
        auto path = run_download(server, test_directory, "no-ranges.bin"sv, [&](u64 active_id, DownloadWatcher&) {
            id = active_id;
            downloader.remove_inactive_download(active_id);
            VERIFY(downloader.download(active_id).has_value());
        });

        downloader.remove_inactive_download(id.value());
        VERIFY(!downloader.download(id.value()).has_value());
        expect_file_matches(path, body.bytes());

        outln("single connection: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        VERIFY(server.request_count() == 1);
        VERIFY(server.range_requests().is_empty());
    }

    {
        TestHttpServer server { body, RangeSupport::No };

        // A file that appears at the destination while the download runs is not the download's to replace.
        auto late_file_contents = "created while downloading"sv;
        auto destination = run_download(server, test_directory, "late.bin"sv, [&](u64, DownloadWatcher&) {
            auto file = MUST(Core::File::open(LexicalPath::join(test_directory, "late.bin"sv).string(), Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
            MUST(file->write_until_depleted(late_file_contents.bytes()));
        });
        expect_file_matches(destination, late_file_contents.bytes());
        expect_file_matches(LexicalPath::join(test_directory, "late (1).bin"sv).string(), body.bytes());
        outln("download beside a file created while downloading");
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };
        auto& downloader = app->file_downloader();
        auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port())).release_value();
        RefPtr<WebView::BrowsingSession> original = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
        app->reset_private_browsing_session();
        auto current = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
        auto other_id = downloader.download_file(*current, url, LexicalPath::join(test_directory, "other-private.bin"sv));
        downloader.cancel_download(other_id);

        auto has_partial_file = [&] {
            Core::DirIterator files(test_directory, Core::DirIterator::SkipParentAndBaseDir);
            while (files.has_next()) {
                if (files.next_path().starts_with("paused-private.bin."sv))
                    return true;
            }
            return false;
        };

        DownloadWatcher watcher;
        auto id = downloader.download_file(*original, url, LexicalPath::join(test_directory, "paused-private.bin"sv));
        watcher.watch(id);
        watcher.on_update = [&](auto const& download) {
            if (download.status == WebView::FileDownloader::DownloadStatus::InProgress && download.can_resume && download.downloaded_size >= 1 * MiB) {
                VERIFY(!download.can_resume_after_quit());
                downloader.pause_download(id);
            }
        };
        Core::EventLoop::current().spin_until([&] { return watcher.status() == WebView::FileDownloader::DownloadStatus::Paused || watcher.is_finished(); });
        VERIFY(watcher.status() == WebView::FileDownloader::DownloadStatus::Paused);
        VERIFY(has_partial_file());
        original = nullptr;
        VERIFY(!has_partial_file());
        VERIFY(!downloader.download(id).has_value());
        VERIFY(downloader.download(other_id).has_value());
        outln("ending a private session removes only its own paused downloads and partial files");
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };
        auto url = URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/file", server.port())).release_value();
        auto& cookie_jar = *WebView::Application::default_session().cookie_jar;
        auto set_cookie = [&](StringView cookie) {
            cookie_jar.set_cookie(url, HTTP::Cookie::parse_cookie(url, cookie).release_value(), HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
        };
        set_cookie("marker=1"sv);
        ScopeGuard remove_cookie = [&] { set_cookie("marker=1; Max-Age=0"sv); };
        VERIFY(!cookie_jar.get_cookie(url, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site()).is_empty());

        auto downloads_of_user = WebView::Application::the().file_downloader().downloads().size();
        WebView::FileDownloader downloader;
        DownloadWatcher watcher { downloader };
        auto destination = LexicalPath::join(test_directory, "without-credentials.bin"sv);
        watcher.watch(downloader.download_file(WebView::IsPrivate::No, url, destination, WebView::FileDownloader::MayReplaceDestination::Yes, WebView::FileDownloader::HTTPResponsePolicy::Default, {}, WebView::FileDownloader::RequestCredentials::Omit));
        Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });
        VERIFY(watcher.status() == WebView::FileDownloader::DownloadStatus::Completed);
        expect_file_matches(destination.string(), body.bytes());

        VERIFY(!server.range_requests().is_empty());
        for (auto const& cookies : server.request_cookies())
            VERIFY(cookies.is_empty());
        VERIFY(WebView::Application::the().file_downloader().downloads().size() == downloads_of_user);
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
        outln("a separate downloader without credentials: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };
        auto& downloader = WebView::Application::the().file_downloader();

        auto paused = false;
        auto path = run_download(server, test_directory, "paused.bin"sv, [&](u64 download_id, DownloadWatcher& watcher) {
            watcher.on_update = [&, download_id](auto const& download) {
                if (paused || !download.can_resume || download.downloaded_size < 1 * MiB)
                    return;

                paused = true;
                downloader.pause_download(download_id);

                Core::deferred_invoke([&downloader, download_id] {
                    downloader.resume_download(download_id);
                });
            };
        });

        VERIFY(paused);
        expect_file_matches(path, body.bytes());
        outln("pause and resume: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
    }

    {
        WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::SplitDownloadsWithoutValidators, true);
        auto reset_setting = ScopeGuard([] {
            WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::SplitDownloadsWithoutValidators, false);
        });

        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Serve, Validator::No };

        auto path = run_download(server, test_directory, "no-validator-opt-in.bin"sv);
        expect_file_matches(path, body.bytes());

        auto range_requests = server.range_requests();
        outln("no validator, split allowed: {} requests, {} of them ranged", server.request_count(), range_requests.size());
        VERIFY(range_requests.size() >= 2);
    }

    {
        WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 2);
        auto reset_setting = ScopeGuard([] {
            WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 4);
        });

        TestHttpServer server { body, RangeSupport::Yes };

        auto path = run_download(server, test_directory, "two-connections.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("two connections: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        // Two minimum (initial + attempted split), but redistribution may add more depending on how the serial server interleaves with response validation.
        VERIFY(server.request_count() >= 2);
        VERIFY(server.range_requests().size() == server.request_count() - 1);
    }

    {
        WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 8);
        auto reset_setting = ScopeGuard([] {
            WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 4);
        });

        TestHttpServer server { body, RangeSupport::Yes };

        // The 12 MiB body splits into 6 segments, enough to reallocate the segment list.
        auto path = run_download(server, test_directory, "eight-connections.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("eight connections: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        // Six minimum, but redistribution may add more depending on how the serial server interleaves with response validation.
        VERIFY(server.request_count() >= 6);
        VERIFY(server.range_requests().size() == server.request_count() - 1);
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };
        server.cut_off_next_body();

        auto path = run_download(server, test_directory, "cut-off.bin"sv);
        expect_file_matches(path, body.bytes());
        outln("first response cut off: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
    }

    {
        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Serve, Validator::Yes, StallBehavior::StallFirstRangeRequest };

        auto path = run_download(server, test_directory, "stalled.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("stalled connection: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        VERIFY(server.request_count() >= 5);
        VERIFY(server.range_requests().size() >= 4);
    }

    {
        WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 2);
        auto reset_setting = ScopeGuard([] {
            WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::MaximumConnectionsPerDownload, 4);
        });

        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Serve, Validator::Yes, StallBehavior::TrickleFirstRangeRequest };

        auto path = run_download(server, test_directory, "redistributed.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("redistributed: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        VERIFY(server.request_count() >= 3);
        VERIFY(server.range_requests().size() >= 2);
    }

    {
        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Reject429 };

        auto path = run_download(server, test_directory, "rate-limited.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("rate limited: {} requests, {} of them refused", server.request_count(), server.refused_count());
        VERIFY(server.refused_count() >= 1);

        VERIFY(server.request_count() <= 8);
    }

    {
        auto original = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
        app->reset_private_browsing_session();
        auto current = WebView::Application::session_for_new_view(WebView::IsPrivate::Yes);
        TestHttpServer server { body, RangeSupport::Yes };
        auto path = run_adopted_cross_site_download(server, test_directory, "adopted-private.bin"sv, body, WebView::FileDownloader::MayIssueOwnRequests::Yes, {}, {}, *original);
        expect_file_matches(path, body.bytes());
        VERIFY(!server.range_requests().is_empty());
        for (auto const& cookies : server.request_cookies())
            VERIFY(cookies == "lax=1"sv);
        outln("adopted private ranges use the original window's cookies after a reset");
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };

        auto path = run_adopted_cross_site_download(server, test_directory, "adopted-cross-site.bin"sv, body, WebView::FileDownloader::MayIssueOwnRequests::Yes);
        expect_file_matches(path, body.bytes());

        // Requests the downloader makes itself send what the cross-site navigation sent.
        auto request_cookies = server.request_cookies();
        outln("adopted cross-site: {} requests, {} of them ranged", request_cookies.size(), server.range_requests().size());
        VERIFY(!server.range_requests().is_empty());
        for (auto const& cookies : request_cookies)
            VERIFY(cookies == "lax=1"sv);
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };

        auto path = run_adopted_cross_site_download(server, test_directory, "adopted-without-own-requests.bin"sv, body, WebView::FileDownloader::MayIssueOwnRequests::No);
        expect_file_matches(path, body.bytes());

        outln("adopted without own requests: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        VERIFY(server.request_count() == 1);
        VERIFY(server.range_requests().is_empty());
    }

    {
        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Serve, Validator::No };

        auto path = run_download(server, test_directory, "no-validator.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("no validator: {} requests, {} of them ranged", server.request_count(), server.range_requests().size());
        VERIFY(server.request_count() == 1);
        VERIFY(server.range_requests().is_empty());
    }

    {
        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Reject403 };

        auto path = run_download(server, test_directory, "refused.bin"sv);
        expect_file_matches(path, body.bytes());

        outln("refused ranges: {} requests, {} of them refused", server.request_count(), server.refused_count());
        VERIFY(server.refused_count() >= 1);

        VERIFY(server.refused_count() <= 4);
    }

    {
        TestHttpServer server { body, RangeSupport::Yes, RangeRequestBehavior::Serve, Validator::ChangesBetweenResponses };

        auto path = run_download(server, test_directory, "changed-validator.bin"sv);
        expect_file_matches(path, body.bytes());

        auto range_requests = server.range_requests();
        outln("changed validator: {} requests, {} of them ranged", server.request_count(), range_requests.size());
        VERIFY(range_requests.size() >= 1);
    }

    {
        TestHttpServer server { body, RangeSupport::Yes };
        auto& downloader = WebView::Application::the().file_downloader();
        server.answer_next_request_with("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"sv);

        auto path = run_download(server, test_directory, "retried.bin"sv, [&](u64 id, DownloadWatcher& watcher) {
            Core::EventLoop::current().spin_until([&] { return watcher.is_finished(); });
            VERIFY(watcher.status() == WebView::FileDownloader::DownloadStatus::Failed);
            VERIFY(downloader.download(id)->can_retry);

            retry_download(id);
            VERIFY(!downloader.download(id)->can_retry);
            VERIFY(!downloader.download(id)->error.has_value());
        });
        expect_file_matches(path, body.bytes());
        outln("retry after failing: {} requests", server.request_count());
    }

    {
        using Credentials = WebView::FileDownloader::RequestCredentials;
        struct RetriedDownload {
            StringView file_name;
            Credentials credentials;
            StringView cookies;
            StringView cookies_after_redirect;
        };
        for (auto const& test : {
                 RetriedDownload { "retried-include.bin"sv, Credentials::Include, "lax=1"sv, "lax=1"sv },
                 RetriedDownload { "retried-same-origin.bin"sv, Credentials::SameOrigin, "lax=1"sv, ""sv },
                 RetriedDownload { "retried-omit.bin"sv, Credentials::Omit, ""sv, ""sv },
             }) {
            TestHttpServer server { body, RangeSupport::No };
            TestHttpServer other_server { body, RangeSupport::No };

            auto path = run_adopted_cross_site_download(server, test_directory, test.file_name, body, WebView::FileDownloader::MayIssueOwnRequests::No, test.credentials, [&](u64 id) {
                WebView::Application::the().file_downloader().cancel_download(id);
                server.answer_next_request_with(ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", other_server.port()));
                retry_download(id);
            });
            expect_file_matches(path, body.bytes());

            VERIFY(server.request_cookies().last() == test.cookies);
            VERIFY(other_server.request_cookies().last() == test.cookies_after_redirect);
        }
        outln("retry with the credentials of the first request");
    }

    {
        TestHttpServer server { body, RangeSupport::No };
        auto& downloader = WebView::Application::the().file_downloader();

        run_adopted_cross_site_download(server, test_directory, "not-retriable.bin"sv, body, WebView::FileDownloader::MayIssueOwnRequests::Yes, {}, [&](u64 id) {
            downloader.cancel_download(id);
            VERIFY(!downloader.download(id)->can_retry);
        });
        outln("no retry of a request that is not repeatable");
    }

    outln("PASS");
}
