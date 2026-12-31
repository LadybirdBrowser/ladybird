/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/Base64.h>
#include <AK/LexicalPath.h>
#include <AK/Mutex.h>
#include <AK/StringBuilder.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <zlib.h>

namespace {

// Holds a navigation opened in a new tab, as the Hub does, for the test to load.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    mutable Optional<Utf16String> background_tab_navigation_id;

private:
    virtual void open_navigation_in_new_tab(WebView::WebContentPage::NavigationFromPage navigation, Web::HTML::ActivateTab, WebView::ViewImplementation const*) const override
    {
        background_tab_navigation_id = navigation.descriptor.navigation_id;
        WebView::WebContentPage::hold_navigation(move(navigation));
    }
};

// A view that leaves its new tabs to the application, as a view in the Hub does.
class ViewOpeningTabsInTheApplication final : public WebView::HeadlessWebView {
public:
    static NonnullOwnPtr<ViewOpeningTabsInTheApplication> create(Core::AnonymousBuffer theme)
    {
        auto view = adopt_own(*new ViewOpeningTabsInTheApplication(move(theme)));
        MUST(view->initialize_tab(Web::HTML::VisibilityState::Visible));
        return view;
    }

private:
    explicit ViewOpeningTabsInTheApplication(Core::AnonymousBuffer theme)
        : WebView::HeadlessWebView(move(theme), { 800, 600 })
    {
    }

    virtual WebView::ViewImplementation* create_view_for_new_tab_or_window(WebView::IsPrivate) override { return nullptr; }
};

enum class AfterPause : u8 {
    SendRest,
    Close,
    HoldRest,
};

// Answers page_url() and the first request for changing_url() with a small document, and others with the response.
class TestHttpServer {
public:
    TestHttpServer(ByteString headers, ByteBuffer body, Optional<size_t> pause_after, AfterPause after_pause = AfterPause::SendRest, ByteString status = "200 OK")
        : m_headers(move(headers))
        , m_body(move(body))
        , m_pause_after(pause_after)
        , m_after_pause(after_pause)
        , m_status(move(status))
    {
        m_socket = MUST(Core::System::socket(AF_INET, SOCK_STREAM, 0)).release();

        int reuse_address = 1;
        MUST(Core::System::setsockopt(m_socket, SOL_SOCKET, SO_REUSEADDR, &reuse_address, sizeof(reuse_address)));

        sockaddr_in address {};
        address.sin_family = AF_INET;
        address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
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
        (void)Core::System::close(m_socket);
        if (m_held_client >= 0)
            (void)Core::System::close(m_held_client);
    }

    URL::URL page_url(bool cross_site = false) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}/page", cross_site ? "localhost" : "127.0.0.1", m_port)).release_value();
    }

    // A page whose documents require resources from other origins to allow being embedded in them.
    URL::URL isolated_page_url() const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/isolated-page", m_port)).release_value();
    }

    URL::URL url(bool cross_site = false) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}/file", cross_site ? "localhost" : "127.0.0.1", m_port)).release_value();
    }

    URL::URL changing_url(bool cross_site = false) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}/changing", cross_site ? "localhost" : "127.0.0.1", m_port)).release_value();
    }

    URL::URL redirect_url() const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://127.0.0.1:{}/redirect", m_port)).release_value();
    }

    // The number of requests for url(), not counting the page.
    size_t request_count() const { return m_request_count.load(); }

    void hold_headers(bool hold) { m_hold_headers.store(hold); }
    void rate_limit_next_request() { m_rate_limit_next_request.store(true); }
    bool disconnected_before_headers() const { return m_disconnected_before_headers.load(); }

    // The head of the last request for url().
    ByteString last_request() const
    {
        AK::MutexLocker locker { m_last_request_mutex };
        return m_last_request;
    }

    // Sends the rest of the response held back by AfterPause::HoldRest.
    void send_held_rest()
    {
        auto client = m_held_client.exchange(-1);
        VERIFY(client >= 0);
        (void)write_all(client, m_body.bytes().slice(*m_pause_after));
        (void)Core::System::close(client);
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
            respond(client);
            if (m_held_client != client)
                (void)Core::System::close(client);
        }
    }

    void respond(int client)
    {
        StringBuilder request;
        Array<u8, 4096> buffer;
        while (!request.string_view().contains("\r\n\r\n"sv)) {
            auto read = Core::System::read(client, buffer);
            if (read.is_error() || read.value() == 0)
                return;
            request.append(StringView { buffer.span().trim(read.value()) });
        }

        auto is_first_request_for_changing_url = request.string_view().starts_with("GET /changing "sv) && !m_served_changing_url.exchange(true);
        auto is_isolated_page = request.string_view().starts_with("GET /isolated-page "sv);
        if (request.string_view().starts_with("GET /page "sv) || is_isolated_page || is_first_request_for_changing_url) {
            auto page = "<!DOCTYPE html><title>Downloads</title>"sv;
            auto embedder_policy = is_isolated_page ? "Cross-Origin-Embedder-Policy: require-corp\r\n"sv : ""sv;
            auto response = ByteString::formatted("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}", embedder_policy, page.length(), page);
            (void)write_all(client, response.bytes());
            return;
        }
        if (request.string_view().starts_with("GET /redirect "sv)) {
            auto response = ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", url(true));
            (void)write_all(client, response.bytes());
            return;
        }
        {
            AK::MutexLocker locker { m_last_request_mutex };
            m_last_request = request.to_byte_string();
        }
        m_request_count.fetch_add(1);
        while (m_hold_headers.load() && !m_shutting_down.load()) {
            pollfd poll_fd { .fd = client, .events = POLLIN, .revents = 0 };
            auto ready = Core::System::poll({ &poll_fd, 1 }, 10);
            if (!ready.is_error() && ready.value() > 0) {
                auto read = Core::System::read(client, buffer);
                if (read.is_error() || read.value() == 0) {
                    m_disconnected_before_headers.store(true);
                    return;
                }
            }
        }

        if (m_rate_limit_next_request.exchange(false)) {
            (void)write_all(client, "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"sv.bytes());
            return;
        }

        auto head = ByteString::formatted("HTTP/1.1 {}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n", m_status, m_headers, m_body.size());
        if (!write_all(client, head.bytes()))
            return;

        auto body = m_body.bytes();
        if (m_pause_after.has_value()) {
            if (!write_all(client, body.trim(*m_pause_after)))
                return;
            if (m_after_pause == AfterPause::HoldRest) {
                m_held_client = client;
                return;
            }
            MUST(Core::System::sleep_ms(1000));
            if (m_after_pause == AfterPause::Close)
                return;
            body = body.slice(*m_pause_after);
        }
        (void)write_all(client, body);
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

    ByteString m_headers;
    ByteBuffer m_body;
    Optional<size_t> m_pause_after;
    AfterPause m_after_pause { AfterPause::SendRest };
    ByteString m_status;
    int m_socket { -1 };
    u16 m_port { 0 };
    RefPtr<Threading::Thread> m_thread;
    Atomic<bool> m_shutting_down { false };
    Atomic<bool> m_hold_headers { false };
    Atomic<bool> m_rate_limit_next_request { false };
    Atomic<bool> m_disconnected_before_headers { false };
    Atomic<size_t> m_request_count { 0 };
    Atomic<bool> m_served_changing_url { false };
    Atomic<int> m_held_client { -1 };
    mutable AK::Mutex m_last_request_mutex;
    ByteString m_last_request;
};

class FinishedDownloadRecorder final : public WebView::FileDownloaderObserver {
public:
    virtual void download_added(WebView::FileDownloader::Download const&) override { m_has_started = true; }

    virtual void download_updated(WebView::FileDownloader::Download const& download) override
    {
        if (!WebView::FileDownloader::status_is_active(download.status))
            m_finished = download;
    }

    bool has_started() const { return m_has_started; }
    Optional<WebView::FileDownloader::Download> const& finished() const { return m_finished; }

private:
    bool m_has_started { false };
    Optional<WebView::FileDownloader::Download> m_finished;
};

ByteBuffer make_body(size_t size)
{
    auto body = MUST(ByteBuffer::create_uninitialized(size));
    for (size_t i = 0; i < size; ++i)
        body[i] = static_cast<u8>((i * 31 + (i >> 8) * 17) & 0xff);
    return body;
}

// Stored uncompressed, so that a pause in the encoded body is a pause in the decoded one.
ByteBuffer deflate_encode(ByteBuffer const& body)
{
    auto size = compressBound(body.size());
    auto encoded = MUST(ByteBuffer::create_uninitialized(size));
    VERIFY(compress2(encoded.data(), &size, body.data(), body.size(), Z_NO_COMPRESSION) == Z_OK);
    encoded.resize(size);
    return encoded;
}

void load_page(WebView::HeadlessWebView& view, URL::URL const& url, Function<void()> const& start)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded = false;
    view.on_load_finish = [&](URL::URL const& loaded_url) { loaded |= loaded_url == url; };
    start();

    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return loaded || !deadline->is_active(); });
    view.on_load_finish = nullptr;
    if (!loaded) {
        warnln("FAIL: the page did not load within 30 seconds");
        VERIFY_NOT_REACHED();
    }
}

void load_page(WebView::HeadlessWebView& view, URL::URL const& url)
{
    load_page(view, url, [&] { view.load_from_browser_ui(url); });
}

void load_page_from_script(WebView::HeadlessWebView& view, URL::URL const& url)
{
    load_page(view, url, [&] { view.run_javascript(MUST(String::formatted("location.href = '{}'", url))); });
}

WebView::FileDownloader::Download download_navigation_response(WebView::HeadlessWebView& view, URL::URL const& url)
{
    FinishedDownloadRecorder recorder;

    view.load_from_browser_ui(url);

    // A download that never finishes fails here, after 30 seconds.
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return recorder.finished().has_value() || !deadline->is_active(); });
    if (!recorder.finished().has_value()) {
        warnln("FAIL: no download finished within 30 seconds");
        VERIFY_NOT_REACHED();
    }
    return *recorder.finished();
}

void expect_download_holds_body(StringView what, WebView::FileDownloader::Download const& download, ByteBuffer const& body)
{
    if (download.status != WebView::FileDownloader::DownloadStatus::Completed) {
        warnln("FAIL: {}: the download ended with status {}", what, to_underlying(download.status));
        VERIFY_NOT_REACHED();
    }

    auto file = MUST(Core::File::open(download.destination.string(), Core::File::OpenMode::Read));
    auto contents = MUST(file->read_until_eof());
    if (contents.bytes() != body.bytes()) {
        warnln("FAIL: {}: the file holds {} bytes, not the {} the server sent", what, contents.size(), body.size());
        VERIFY_NOT_REACHED();
    }
}

void expect_navigation_downloads_body(Core::AnonymousBuffer const& theme, StringView what, ByteString headers, ByteBuffer const& body, Optional<size_t> pause_after = {})
{
    TestHttpServer server { move(headers), body, pause_after };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    expect_download_holds_body(what, download_navigation_response(*view, server.url()), body);
}

void expect_navigation_downloads_decoded_body(Core::AnonymousBuffer const& theme, StringView what, ByteBuffer const& body, bool cross_site, Optional<size_t> pause_after = {})
{
    TestHttpServer server { "Content-Encoding: deflate\r\n"sv, deflate_encode(body), pause_after };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    expect_download_holds_body(what, download_navigation_response(*view, server.url(cross_site)), body);
}

void expect_navigation_downloads_cached_body(Core::AnonymousBuffer const& theme, StringView what, ByteString headers, ByteBuffer const& body)
{
    TestHttpServer server { move(headers), body, {} };

    // Both downloads start from a document of the server's site, whose process reads and writes that site's cache.
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    expect_download_holds_body(what, download_navigation_response(*view, server.url()), body);

    // The first download completes only after RequestServer has written its cache entry.
    auto request_count = server.request_count();
    expect_download_holds_body(what, download_navigation_response(*view, server.url()), body);
    if (server.request_count() != request_count) {
        warnln("FAIL: {}: the second download did not come from the disk cache", what);
        VERIFY_NOT_REACHED();
    }
}

void expect_cross_site_navigation_downloads_body(Core::AnonymousBuffer const& theme, StringView what, ByteString headers, ByteBuffer const& body, bool redirect, Optional<size_t> pause_after = {})
{
    TestHttpServer server { move(headers), body, pause_after };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    expect_download_holds_body(what, download_navigation_response(*view, redirect ? server.redirect_url() : server.url(true)), body);

    // The process that would have hosted the document ends the navigation.
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return !view->is_loading() || !deadline->is_active(); });
    if (view->is_loading()) {
        warnln("FAIL: {}: the navigation did not end", what);
        VERIFY_NOT_REACHED();
    }
    EXPECT_EQ(view->url(), server.page_url());
}

void expect_navigation_downloads_buffered_body(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { {}, {}, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    // The UI process holds a blob's body, which it downloads.
    FinishedDownloadRecorder recorder;
    view->run_javascript(R"(location.href = URL.createObjectURL(new Blob(["blob body"], { type: "application/octet-stream" })))"_string);
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return (recorder.finished().has_value() && !view->is_loading()) || !deadline->is_active(); });
    expect_download_holds_body("a blob of an unrenderable type"sv, recorder.finished().value(), MUST(ByteBuffer::copy("blob body"sv.bytes())));
    if (view->is_loading()) {
        warnln("FAIL: the navigation to a downloaded blob did not end");
        VERIFY_NOT_REACHED();
    }
    EXPECT_EQ(view->url(), server.page_url());
}

void expect_reload_downloads_body(Core::AnonymousBuffer const& theme, ByteBuffer const& body)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, body, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.changing_url());

    IGNORE_USE_IN_ESCAPING_LAMBDA bool crashed = false;
    view->on_web_content_crashed = [&](auto) { crashed = true; };

    // A reload populates the document through the history job, which hears that the response was downloaded.
    FinishedDownloadRecorder recorder;
    view->reload();
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return (recorder.finished().has_value() && !view->is_loading()) || crashed || !deadline->is_active(); });
    if (crashed) {
        warnln("FAIL: reloading into a response of an unrenderable type crashed the page's process");
        VERIFY_NOT_REACHED();
    }
    expect_download_holds_body("a reload into a response of an unrenderable type"sv, recorder.finished().value(), body);
    if (view->is_loading()) {
        warnln("FAIL: the reload into a response of an unrenderable type did not end");
        VERIFY_NOT_REACHED();
    }

    // The page's process stays alive and keeps the document the reload did not replace.
    load_page(*view, server.page_url());
    if (crashed) {
        warnln("FAIL: reloading into a response of an unrenderable type crashed the page's process");
        VERIFY_NOT_REACHED();
    }
    view->on_web_content_crashed = nullptr;
}

ByteString name_of_download(StringView what, FinishedDownloadRecorder const& recorder)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return recorder.finished().has_value() || !deadline->is_active(); });
    if (!recorder.finished().has_value()) {
        warnln("FAIL: {} did not download", what);
        VERIFY_NOT_REACHED();
    }
    if (recorder.finished()->status != WebView::FileDownloader::DownloadStatus::Completed) {
        warnln("FAIL: {}: the download ended with status {}", what, to_underlying(recorder.finished()->status));
        VERIFY_NOT_REACHED();
    }
    return recorder.finished()->destination.basename();
}

void expect_inline_filename_is_used(Core::AnonymousBuffer const& theme)
{
    auto headers = [](StringView filename) {
        return ByteString::formatted("Content-Type: application/octet-stream\r\nContent-Disposition: inline; filename=\"{}\"\r\n", filename);
    };
    {
        TestHttpServer server { headers("from-browser-ui.bin"sv), make_body(100), {} };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        FinishedDownloadRecorder recorder;
        view->load_from_browser_ui(server.url());
        EXPECT_EQ(name_of_download("a navigation from the browser's UI"sv, recorder), "from-browser-ui.bin"sv);
    }
    {
        TestHttpServer server { headers("from-reload.bin"sv), make_body(100), {} };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        load_page(*view, server.page_url());
        load_page_from_script(*view, server.changing_url(true));
        FinishedDownloadRecorder recorder;
        view->run_javascript("location.reload()"_string);
        EXPECT_EQ(name_of_download("a reload of a document that a cross-site document navigated to"sv, recorder), "from-reload.bin"sv);
    }
    {
        TestHttpServer server { headers("from-cross-site.bin"sv), make_body(100), {} };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        load_page(*view, server.page_url());
        FinishedDownloadRecorder recorder;
        view->run_javascript(MUST(String::formatted("location.href = '{}'", server.url(true))));
        EXPECT_EQ(name_of_download("a navigation from a cross-site document"sv, recorder), "from-cross-site.bin"sv);
    }
}

void expect_response_that_fails_before_its_type_is_known_downloads_nothing(Core::AnonymousBuffer const& theme)
{
    // The connection closes after 500 bytes, before the bytes that decide the response's type have arrived.
    TestHttpServer server { {}, make_body(1 * MiB), 500, AfterPause::Close };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    IGNORE_USE_IN_ESCAPING_LAMBDA bool crashed = false;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded = false;
    view->on_web_content_crashed = [&](auto) { crashed = true; };
    view->on_load_finish = [&](URL::URL const&) { loaded = true; };

    IGNORE_USE_IN_ESCAPING_LAMBDA size_t started_requests = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t failed_requests = 0;
    view->did_connect_devtools_client();
    view->on_network_request_started = [&](auto, auto const&, auto const&, auto const&, auto, auto, auto, auto, auto) { ++started_requests; };
    view->on_network_request_finished = [&](auto, auto, auto const&, auto const& network_error) {
        if (network_error.has_value())
            ++failed_requests;
    };

    FinishedDownloadRecorder recorder;
    view->load_from_browser_ui(server.url());
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return loaded || crashed || !deadline->is_active(); });
    if (crashed) {
        warnln("FAIL: a response that failed before its type was known crashed the page's process");
        VERIFY_NOT_REACHED();
    }
    if (!loaded) {
        warnln("FAIL: the navigation to a response that failed before its type was known did not end");
        VERIFY_NOT_REACHED();
    }
    if (recorder.has_started()) {
        warnln("FAIL: a response that failed before its type was known was downloaded");
        VERIFY_NOT_REACHED();
    }
    if (started_requests != 1 || failed_requests != 1) {
        warnln("FAIL: DevTools saw {} requests start and {} fail for a response that failed before its type was known", started_requests, failed_requests);
        VERIFY_NOT_REACHED();
    }
    view->did_disconnect_devtools_client();
    view->on_network_request_started = nullptr;
    view->on_network_request_finished = nullptr;
    view->on_web_content_crashed = nullptr;
    view->on_load_finish = nullptr;
}

enum class NavigationEnd : u8 {
    NavigationAway,
    WindowStop,
    DocumentOpen,
};

StringView describe(NavigationEnd end)
{
    switch (end) {
    case NavigationEnd::NavigationAway:
        return "navigated away from"sv;
    case NavigationEnd::WindowStop:
        return "stopped by window.stop()"sv;
    case NavigationEnd::DocumentOpen:
        return "stopped by document.open()"sv;
    }
    VERIFY_NOT_REACHED();
}

void expect_navigation_ended_while_the_type_is_unknown_downloads_nothing(Core::AnonymousBuffer const& theme, NavigationEnd end)
{
    // The bytes that decide the response's type come after the first 5.
    TestHttpServer server { {}, make_body(16 * KiB), 5, AfterPause::HoldRest };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    IGNORE_USE_IN_ESCAPING_LAMBDA bool crashed = false;
    view->on_web_content_crashed = [&](auto) { crashed = true; };

    FinishedDownloadRecorder recorder;
    view->load_from_browser_ui(server.url());
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return server.request_count() > 0 || !deadline->is_active(); });
    EXPECT_EQ(server.request_count(), 1uz);

    // Nothing reports that the first bytes are being read, so leave the time to start reading them.
    IGNORE_USE_IN_ESCAPING_LAMBDA bool waited = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(200), [&] { waited = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return waited; });
    switch (end) {
    case NavigationEnd::NavigationAway:
        load_page(*view, server.changing_url());
        break;
    case NavigationEnd::WindowStop:
        view->run_javascript("window.stop()"_string);
        break;
    case NavigationEnd::DocumentOpen:
        view->run_javascript("document.open()"_string);
        break;
    }

    // The navigation ends without waiting for the bytes that decide the response's type.
    deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return !view->traversable().has_uncommitted_navigation() || !deadline->is_active(); });
    if (view->traversable().has_uncommitted_navigation()) {
        warnln("FAIL: a navigation {} while its type was unknown waited for its response's bytes", describe(end));
        VERIFY_NOT_REACHED();
    }

    // Leave the time for the rest of the body to arrive.
    server.send_held_rest();
    waited = false;
    timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(500), [&] { waited = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return waited; });
    if (crashed) {
        warnln("FAIL: a response {} while its type was unknown crashed the page's process", describe(end));
        VERIFY_NOT_REACHED();
    }
    if (recorder.has_started()) {
        warnln("FAIL: a response {} while its type was unknown was downloaded", describe(end));
        VERIFY_NOT_REACHED();
    }
    EXPECT_EQ(view->url(), end == NavigationEnd::NavigationAway ? server.changing_url() : server.page_url());
    view->on_web_content_crashed = nullptr;
}

void click_download_link(WebView::HeadlessWebView& view, StringView url, StringView download_name)
{
    view.run_javascript(MUST(String::formatted(R"({{
        const link = document.createElement("a");
        link.href = "{}";
        link.download = "{}";
        document.body.append(link);
        link.click();
    }})",
        url, download_name)));
}

WebView::FileDownloader::Download finished_download(StringView what, FinishedDownloadRecorder const& recorder)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return recorder.finished().has_value() || !deadline->is_active(); });
    if (!recorder.finished().has_value()) {
        warnln("FAIL: {} did not finish downloading within 30 seconds", what);
        VERIFY_NOT_REACHED();
    }
    return *recorder.finished();
}

void expect_nothing_downloads(StringView what, FinishedDownloadRecorder const& recorder)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA bool waited = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { waited = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return waited; });
    if (recorder.has_started()) {
        warnln("FAIL: {} downloaded", what);
        VERIFY_NOT_REACHED();
    }
}

ByteString name_of_hyperlink_download(Core::AnonymousBuffer const& theme, StringView what, ByteString headers, bool cross_site, bool redirect = false)
{
    auto body = make_body(100);
    TestHttpServer server { move(headers), body, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    FinishedDownloadRecorder recorder;
    auto url = redirect ? server.redirect_url() : server.url(cross_site);
    click_download_link(*view, url.serialize(), "named-by-link.bin"sv);
    auto download = finished_download(what, recorder);
    expect_download_holds_body(what, download, body);

    // A name the downloads directory already holds gets a number, as in "file (2)".
    LexicalPath path { download.destination.basename() };
    auto title = path.title();
    if (auto suffix = title.find(" ("sv); suffix.has_value())
        title = title.substring_view(0, *suffix);
    if (path.extension().is_empty())
        return title;
    return ByteString::formatted("{}.{}", title, path.extension());
}

void expect_hyperlink_downloads_are_named(Core::AnonymousBuffer const& theme)
{
    auto octet_stream = "Content-Type: application/octet-stream\r\n"sv;
    EXPECT_EQ(name_of_hyperlink_download(theme, "a same-origin link"sv, octet_stream, false), "named-by-link.bin"sv);
    EXPECT_EQ(name_of_hyperlink_download(theme, "a cross-origin link to an attachment without a filename"sv, "Content-Disposition: attachment\r\n"sv, true), "named-by-link.bin"sv);
    EXPECT_EQ(name_of_hyperlink_download(theme, "a cross-origin link to an attachment with a filename"sv, "Content-Disposition: attachment; filename=\"from-server.bin\"\r\n"sv, true), "from-server.bin"sv);
    EXPECT_EQ(name_of_hyperlink_download(theme, "a cross-origin link to a response that is not an attachment"sv, octet_stream, true), "file"sv);
    EXPECT_EQ(name_of_hyperlink_download(theme, "a link redirected to another origin"sv, octet_stream, false, true), "file"sv);
}

void expect_colons_in_download_names_are_replaced(Core::AnonymousBuffer const& theme)
{
    auto body = make_body(100);
    {
        TestHttpServer server { "Content-Disposition: attachment; filename=\"header:name.bin\"\r\n"sv, body, {} };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        auto download = download_navigation_response(*view, server.url());
        expect_download_holds_body("a colon in the attachment filename"sv, download, body);
        EXPECT_EQ(download.destination.basename(), "header_name.bin"sv);
    }
    {
        TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, body, {} };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        load_page(*view, server.page_url());
        FinishedDownloadRecorder recorder;
        click_download_link(*view, server.url().serialize(), "link:name.bin"sv);
        auto download = finished_download("a colon in the download attribute"sv, recorder);
        expect_download_holds_body("a colon in the download attribute"sv, download, body);
        EXPECT_EQ(download.destination.basename(), "link_name.bin"sv);
    }
}

void expect_hyperlink_download_of_an_error_fails(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, make_body(100), {}, AfterPause::SendRest, "404 Not Found" };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    FinishedDownloadRecorder recorder;
    click_download_link(*view, server.url().serialize(), "missing.bin"sv);
    EXPECT_EQ(finished_download("a link to a 404 response"sv, recorder).status, WebView::FileDownloader::DownloadStatus::Failed);
}

void expect_navigation_to_an_error_shows_a_page(Core::AnonymousBuffer const& theme, StringView headers)
{
    TestHttpServer server { headers, make_body(100), {}, AfterPause::SendRest, "404 Not Found" };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });

    FinishedDownloadRecorder recorder;
    load_page(*view, server.url());
    EXPECT(!recorder.has_started());
}

void expect_hyperlink_download_of_a_null_body_status_downloads_nothing(Core::AnonymousBuffer const& theme)
{
    {
        TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, {}, {}, AfterPause::SendRest, "204 No Content" };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        load_page(*view, server.page_url());

        FinishedDownloadRecorder recorder;
        click_download_link(*view, server.url().serialize(), "no-content.bin"sv);
        expect_nothing_downloads("a link to a 204 response"sv, recorder);
        EXPECT_EQ(server.request_count(), 1uz);
    }

    // An empty body is not a null one.
    {
        TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, {}, {} };
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        load_page(*view, server.page_url());

        FinishedDownloadRecorder recorder;
        click_download_link(*view, server.url().serialize(), "empty.bin"sv);
        expect_download_holds_body("a link to an empty 200 response"sv, finished_download("a link to an empty 200 response"sv, recorder), {});
    }
}

void expect_hyperlink_downloads_local_bodies(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { {}, {}, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    {
        FinishedDownloadRecorder recorder;
        click_download_link(*view, "data:application/octet-stream,data%20body"sv, "data.bin"sv);
        expect_download_holds_body("a data: link"sv, finished_download("a data: link"sv, recorder), MUST(ByteBuffer::copy("data body"sv.bytes())));
    }
    {
        FinishedDownloadRecorder recorder;
        view->run_javascript(R"({
            const link = document.createElement("a");
            link.href = URL.createObjectURL(new Blob(["blob body"]));
            link.download = "blob.bin";
            document.body.append(link);
            link.click();
        })"_string);
        auto download = finished_download("a blob: link"sv, recorder);
        expect_download_holds_body("a blob: link"sv, download, MUST(ByteBuffer::copy("blob body"sv.bytes())));
        EXPECT(download.destination.basename().starts_with("blob"sv));
    }
}

void expect_sandboxed_frame_does_not_download_hyperlink(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, make_body(100), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    FinishedDownloadRecorder recorder;
    view->run_javascript(MUST(String::formatted(R"({{
        const frame = document.createElement("iframe");
        frame.sandbox = "allow-scripts";
        frame.srcdoc = `<a href="{}" download="sandboxed.bin"></a><script>document.querySelector("a").click()</script>`;
        document.body.append(frame);
    }})",
        server.url())));
    expect_nothing_downloads("a link in a frame sandboxed without allow-downloads"sv, recorder);
    EXPECT_EQ(server.request_count(), 0uz);
}

void expect_sandboxed_frame_does_not_download_navigation_response(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Disposition: attachment; filename=\"sandboxed.bin\"\r\n"sv, make_body(100), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    FinishedDownloadRecorder recorder;
    view->run_javascript(MUST(String::formatted(R"({{
        const frame = document.createElement("iframe");
        frame.sandbox = "";
        frame.src = "{}";
        document.body.append(frame);
    }})",
        server.url())));
    expect_nothing_downloads("an attachment in a frame sandboxed without allow-downloads"sv, recorder);
    EXPECT_EQ(server.request_count(), 1uz);
}

// The settings of the document as its process would serialize them, but with an id and origin of its own choosing.
Web::HTML::SerializedEnvironmentSettingsObject claimed_settings(Web::HTML::EnvironmentId id, URL::Origin const& claimed_origin)
{
    auto claimed_url = URL::Parser::basic_parse(claimed_origin.serialize()).release_value();
    return {
        .id = id,
        .environment = { .creation_url = claimed_url, .top_level_creation_url = claimed_url, .top_level_origin = claimed_origin },
        .api_base_url = claimed_url,
        .origin = claimed_origin,
        .has_cross_site_ancestor = false,
        .is_part_of_the_browser = false,
        .policy_container = {},
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
        .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts,
        .agent_cluster_id = {},
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .time_origin = 0,
        .global = Web::HTML::SerializedWindow {
            .associated_document = { .url = claimed_url, .fallback_base_url = claimed_url, .site_for_cookies = claimed_origin, .relevant_settings_object_is_secure_context = false, .relevant_settings_object_policy_container = {} },
            .navigable_is_top_level = true,
        },
    };
}

void expect_ui_process_decides_what_a_hyperlink_download_is(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, make_body(100), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    auto& page = view->page();
    auto& stub = static_cast<WebContentClientStub&>(page.client());
    auto cross_origin = server.url(true);
    auto document_id = view->traversable().active_document().relevant_global_object().relevant_settings_object().id();

    // A process that claims its document has the link's origin does not name the download.
    {
        FinishedDownloadRecorder recorder;
        stub.did_request_hyperlink_download(page.id(), claimed_settings(document_id, cross_origin.origin()), cross_origin, "claimed.bin"sv, Web::ReferrerPolicy::ReferrerPolicy::EmptyString);
        EXPECT(!finished_download("a link whose process claims the link's origin"sv, recorder).destination.basename().starts_with("claimed"sv));
    }

    // A download for a document the process does not host is refused.
    {
        FinishedDownloadRecorder recorder;
        auto request_count = server.request_count();
        stub.did_request_hyperlink_download(page.id(), claimed_settings(Web::HTML::EnvironmentId::generate(), server.page_url().origin()), server.url(), "unhosted.bin"sv, Web::ReferrerPolicy::ReferrerPolicy::EmptyString);
        expect_nothing_downloads("a link of a document the process does not host"sv, recorder);
        EXPECT_EQ(server.request_count(), request_count);
    }
}

void expect_ui_process_enforces_the_source_documents_embedder_policy(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, make_body(100), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.isolated_page_url());
    auto& page = view->page();
    auto& stub = static_cast<WebContentClientStub&>(page.client());
    auto document_id = view->traversable().active_document().relevant_global_object().relevant_settings_object().id();
    auto page_origin = server.isolated_page_url().origin();

    // A process that sends its document's settings without the embedder policy still has it enforced.
    {
        FinishedDownloadRecorder recorder;
        stub.did_request_hyperlink_download(page.id(), claimed_settings(document_id, page_origin), server.url(true), "unembeddable.bin"sv, Web::ReferrerPolicy::ReferrerPolicy::EmptyString);
        EXPECT_EQ(finished_download("a link to a cross-origin response that does not allow embedding"sv, recorder).status, WebView::FileDownloader::DownloadStatus::Failed);
    }

    // The policy allows a same-origin response.
    {
        FinishedDownloadRecorder recorder;
        stub.did_request_hyperlink_download(page.id(), claimed_settings(document_id, page_origin), server.url(), "same-origin.bin"sv, Web::ReferrerPolicy::ReferrerPolicy::EmptyString);
        expect_download_holds_body("a link to a same-origin response"sv, finished_download("a link to a same-origin response"sv, recorder), make_body(100));
    }
}

WebView::ContextMenuRequest open_context_menu(WebView::HeadlessWebView& view, Web::DevicePixelPoint position)
{
    Optional<WebView::ContextMenuRequest> request;
    view.on_request_context_menu = [&](WebView::ContextMenuRequest const& menu) { request = menu; };
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseDown,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Secondary,
        .buttons = Web::UIEvents::MouseButton::Secondary,
        .browser_data = nullptr,
    });
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Secondary,
        .browser_data = nullptr,
    });

    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return request.has_value() || !deadline->is_active(); });
    view.on_request_context_menu = nullptr;
    if (!request.has_value()) {
        warnln("FAIL: the page did not ask for a context menu within 30 seconds");
        VERIFY_NOT_REACHED();
    }
    return request.release_value();
}

void wait_for_title(WebView::HeadlessWebView& view, StringView title)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return view.title() == title || !deadline->is_active(); });
    if (view.title() != title) {
        warnln("FAIL: the page did not set its title to {} within 30 seconds", title);
        VERIFY_NOT_REACHED();
    }
}

void expect_context_menu_actions_take_the_navigations_of_their_menu(Core::AnonymousBuffer const& theme)
{
    auto first_body = make_body(100);
    auto second_body = make_body(200);
    TestHttpServer first_server { "Content-Type: application/octet-stream\r\n"sv, first_body, {} };
    TestHttpServer second_server { "Content-Type: application/octet-stream\r\n"sv, second_body, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, first_server.page_url());
    view->run_javascript(MUST(String::formatted(R"({{
        for (const [href, top] of [["{}", 0], ["{}", 200]]) {{
            const link = document.createElement("a");
            link.href = href;
            link.style = `position: absolute; left: 0; top: ${{top}}px; width: 100px; height: 100px; display: block`;
            document.body.append(link);
        }}
        document.title = "links ready";
    }})",
        first_server.url(), second_server.url())));
    // The mouse event can reach the renderer through the compositor before the script does.
    wait_for_title(*view, "links ready"sv);

    auto first_menu = open_context_menu(*view, { 50, 50 });
    EXPECT(first_menu.link_url == first_server.url());
    auto second_menu = open_context_menu(*view, { 50, 250 });
    EXPECT(second_menu.link_url == second_server.url());

    // An action from a menu that a later menu has replaced does nothing.
    {
        FinishedDownloadRecorder recorder;
        view->do_context_menu_navigation_action(first_menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
        expect_nothing_downloads("an action from a replaced context menu"sv, recorder);
    }

    {
        FinishedDownloadRecorder recorder;
        view->do_context_menu_navigation_action(second_menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
        expect_download_holds_body("a link downloaded from its context menu"sv, finished_download("a link downloaded from its context menu"sv, recorder), second_body);
    }
}

constexpr auto png_base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="sv;

void kill_page_process(WebView::HeadlessWebView& view)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA bool crashed = false;
    view.on_web_content_crashed = [&](auto) { crashed = true; };
    MUST(Core::System::kill(view.page().client().pid(), SIGKILL));
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return crashed || !deadline->is_active(); });
    view.on_web_content_crashed = nullptr;
    if (!crashed) {
        warnln("FAIL: the page's process did not exit within 30 seconds");
        VERIFY_NOT_REACHED();
    }
}

// Shows an image in the top-left corner of the view. The script sets the source of `image`.
void show_image(WebView::HeadlessWebView& view, StringView set_source)
{
    // NB: Each image announces its own title, as the view may still have the title of the image before it.
    static u64 s_next_image_id = 0;
    auto loaded_title = ByteString::formatted("image {} loaded", s_next_image_id++);
    view.run_javascript(MUST(String::formatted(R"({{
        const image = document.createElement("img");
        image.style = "position: absolute; left: 0; top: 0; width: 100px; height: 100px";
        image.onload = () => {{ document.title = "{}"; }};
        document.body.replaceChildren(image);
        {}
    }})",
        loaded_title, set_source)));

    wait_for_title(view, loaded_title.view());
}

void expect_context_menu_saves_local_images(Core::AnonymousBuffer const& theme)
{
    auto png = MUST(decode_base64(png_base64));
    TestHttpServer server { {}, {}, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());

    auto save_image = [&](WebView::ContextMenuRequest const& menu, StringView what) {
        EXPECT(menu.kind == WebView::ContextMenuKind::Image);
        FinishedDownloadRecorder recorder;
        view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Resource, WebView::ContextMenuNavigationAction::Download);
        auto download = finished_download(what, recorder);
        expect_download_holds_body(what, download, png);
        EXPECT_EQ(download.destination.extension(), "png"sv);
    };

    auto show_data_image = MUST(String::formatted("image.src = \"data:image/png;base64,{}\";", png_base64));
    show_image(*view, show_data_image);
    save_image(open_context_menu(*view, { 50, 50 }), "a data: image saved from its context menu"sv);

    auto show_blob_image = MUST(String::formatted("fetch(\"data:image/png;base64,{}\").then(response => response.blob()).then(blob => {{ image.src = URL.createObjectURL(blob); }});", png_base64));
    show_image(*view, show_blob_image);
    auto menu = open_context_menu(*view, { 50, 50 });
    view->run_javascript("URL.revokeObjectURL(document.querySelector('img').src); document.title = 'revoked';"_string);
    Core::EventLoop::current().spin_until([&] { return view->title() == "revoked"sv; });
    save_image(menu, "a blob: image revoked while its context menu was open"sv);
    save_image(open_context_menu(*view, { 50, 50 }), "a blob: image revoked before its context menu was opened"sv);

    // Both images are still saved after the process that showed them has exited.
    show_image(*view, show_data_image);
    menu = open_context_menu(*view, { 50, 50 });
    kill_page_process(*view);
    save_image(menu, "a data: image saved from its context menu after its process exited"sv);

    load_page(*view, server.page_url());
    show_image(*view, show_blob_image);
    menu = open_context_menu(*view, { 50, 50 });
    kill_page_process(*view);
    save_image(menu, "a blob: image saved from its context menu after its process exited"sv);
}

void expect_context_menu_saves_images_as_their_elements_fetch_them(Core::AnonymousBuffer const& theme)
{
    // The two servers' origins differ only in their port, which cookies do not tell apart.
    auto png = MUST(decode_base64(png_base64));
    TestHttpServer page_server { {}, {}, {} };
    TestHttpServer image_server { "Content-Type: image/png\r\nAccess-Control-Allow-Origin: *\r\n"sv, png, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, page_server.page_url());
    view->run_javascript("document.cookie = 'visited=yes'"_string);

    auto request_to_save_image = [&](StringView set_attributes, StringView what) {
        show_image(*view, MUST(String::formatted("{} image.src = \"{}\";", set_attributes, image_server.url())));
        auto menu = open_context_menu(*view, { 50, 50 });
        auto request_count = image_server.request_count();
        FinishedDownloadRecorder recorder;
        view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Resource, WebView::ContextMenuNavigationAction::Download);
        expect_download_holds_body(what, finished_download(what, recorder), png);
        EXPECT_EQ(image_server.request_count(), request_count + 1);
        return image_server.last_request();
    };

    auto request = request_to_save_image({}, "a cross-origin image without crossorigin or referrerpolicy attributes"sv);
    if (!request.contains("Cookie:"sv, CaseSensitivity::CaseInsensitive) || !request.contains("Referer:"sv, CaseSensitivity::CaseInsensitive)) {
        warnln("FAIL: saving a cross-origin image without crossorigin or referrerpolicy attributes sent no cookies or no referrer");
        VERIFY_NOT_REACHED();
    }
    if (request_to_save_image("image.crossOrigin = \"anonymous\";"sv, "a cross-origin image with crossorigin=anonymous"sv).contains("Cookie:"sv, CaseSensitivity::CaseInsensitive)) {
        warnln("FAIL: saving a cross-origin image with crossorigin=anonymous sent cookies");
        VERIFY_NOT_REACHED();
    }
    if (request_to_save_image("image.referrerPolicy = \"no-referrer\";"sv, "a cross-origin image with referrerpolicy=no-referrer"sv).contains("Referer:"sv, CaseSensitivity::CaseInsensitive)) {
        warnln("FAIL: saving a cross-origin image with referrerpolicy=no-referrer sent a referrer");
        VERIFY_NOT_REACHED();
    }
}

void expect_context_menu_save_reports_its_violation(Core::AnonymousBuffer const& theme)
{
    auto png = MUST(decode_base64(png_base64));
    TestHttpServer page_server { {}, {}, {} };
    TestHttpServer image_server { "Content-Type: image/png\r\n"sv, png, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, page_server.page_url());
    show_image(*view, MUST(String::formatted("image.src = \"{}\";", image_server.url())));

    // NB: A policy the document gains after the image loaded blocks only the save.
    view->run_javascript(R"({
        document.addEventListener("securitypolicyviolation", event => { document.title = `violated ${event.effectiveDirective}`; });
        const meta = document.createElement("meta");
        meta.httpEquiv = "Content-Security-Policy";
        meta.content = "img-src 'none'";
        document.head.append(meta);
    })"_string);
    auto menu = open_context_menu(*view, { 50, 50 });
    view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Resource, WebView::ContextMenuNavigationAction::Download);

    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return view->title() == "violated img-src"sv || !deadline->is_active(); });
    if (view->title() != "violated img-src"sv) {
        warnln("FAIL: the document was not told of the save's violation of img-src within 30 seconds");
        VERIFY_NOT_REACHED();
    }
}

// Shows a link in the top-left corner of the view. The script sets other attributes of `link`.
void show_link(WebView::HeadlessWebView& view, URL::URL const& url, StringView set_attributes = {})
{
    view.run_javascript(MUST(String::formatted(R"({{
        const link = document.createElement("a");
        link.href = "{}";
        link.style = "position: absolute; left: 0; top: 0; width: 100px; height: 100px; display: block";
        {}
        document.body.append(link);
        document.title = "link ready";
    }})",
        url, set_attributes)));
    wait_for_title(view, "link ready"sv);
}

void expect_context_menu_saves_a_cross_origin_link_with_credentials(Core::AnonymousBuffer const& theme)
{
    // The two servers' origins differ only in their port, which cookies do not tell apart.
    auto body = make_body(100);
    TestHttpServer page_server { {}, {}, {} };
    TestHttpServer file_server { "Content-Type: application/octet-stream\r\n"sv, body, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, page_server.page_url());
    view->run_javascript("document.cookie = 'visited=yes'"_string);
    show_link(*view, file_server.url());

    auto menu = open_context_menu(*view, { 50, 50 });
    FinishedDownloadRecorder recorder;
    view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
    expect_download_holds_body("a cross-origin link saved from its context menu"sv, finished_download("a cross-origin link saved from its context menu"sv, recorder), body);
    if (!file_server.last_request().contains("Cookie:"sv, CaseSensitivity::CaseInsensitive)) {
        warnln("FAIL: saving a cross-origin link from its context menu sent no cookies");
        VERIFY_NOT_REACHED();
    }
}

void expect_context_menu_saves_a_rate_limited_link_after_retrying(Core::AnonymousBuffer const& theme)
{
    // The two servers' origins differ only in their port, which cookies do not tell apart.
    auto body = make_body(100);
    TestHttpServer page_server { {}, {}, {} };
    TestHttpServer file_server { "Content-Type: application/octet-stream\r\n"sv, body, {} };
    file_server.rate_limit_next_request();
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, page_server.page_url());
    view->run_javascript("document.cookie = 'visited=yes'"_string);
    show_link(*view, file_server.url());

    auto menu = open_context_menu(*view, { 50, 50 });
    FinishedDownloadRecorder recorder;
    view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
    expect_download_holds_body("a rate-limited link saved from its context menu"sv, finished_download("a rate-limited link saved from its context menu"sv, recorder), body);
    EXPECT_EQ(file_server.request_count(), 2uz);
    EXPECT(file_server.last_request().contains("Cookie:"sv, CaseSensitivity::CaseInsensitive));
}

void expect_context_menu_saves_a_cross_site_link_without_its_strict_cookies(Core::AnonymousBuffer const& theme)
{
    auto body = make_body(100);
    TestHttpServer page_server { {}, {}, {} };
    TestHttpServer file_server { "Content-Type: application/octet-stream\r\n"sv, body, {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, file_server.page_url(true));
    view->run_javascript(R"(
        document.cookie = "unset=1";
        document.cookie = "lax=1; SameSite=Lax";
        document.cookie = "strict=1; SameSite=Strict";
        document.title = "cookies set";
    )"_string);
    Core::EventLoop::current().spin_until([&] { return view->title() == "cookies set"sv; });
    load_page(*view, page_server.page_url());
    show_link(*view, file_server.url(true));

    auto menu = open_context_menu(*view, { 50, 50 });
    FinishedDownloadRecorder recorder;
    view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
    expect_download_holds_body("a cross-site link saved from its context menu"sv, finished_download("a cross-site link saved from its context menu"sv, recorder), body);
    auto request = file_server.last_request();
    if (!request.contains("unset=1"sv) || !request.contains("lax=1"sv) || request.contains("strict=1"sv)) {
        warnln("FAIL: saving a cross-site link from its context menu sent the wrong cookies: {}", request);
        VERIFY_NOT_REACHED();
    }
}

void expect_context_menu_saves_a_null_body_as_an_empty_file(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, {}, {}, AfterPause::SendRest, "204 No Content" };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    show_link(*view, server.url());

    for (auto action : { WebView::ContextMenuNavigationAction::Download, WebView::ContextMenuNavigationAction::SaveAs }) {
        auto menu = open_context_menu(*view, { 50, 50 });
        FinishedDownloadRecorder recorder;
        view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, action);
        expect_download_holds_body("a link to a 204 response saved from its context menu"sv, finished_download("a link to a 204 response saved from its context menu"sv, recorder), {});
    }
}

void expect_context_menu_saves_a_link_under_its_download_name(Core::AnonymousBuffer const& theme)
{
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, make_body(100), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.page_url());
    show_link(*view, server.url(), "link.download = \"statement.bin\";"sv);

    auto name_after = [&](WebView::ContextMenuNavigationAction action) {
        auto menu = open_context_menu(*view, { 50, 50 });
        FinishedDownloadRecorder recorder;
        view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, action);
        return name_of_download("a same-origin link with a download attribute saved from its context menu"sv, recorder);
    };
    EXPECT_EQ(name_after(WebView::ContextMenuNavigationAction::Download), "statement.bin"sv);
    EXPECT_EQ(name_after(WebView::ContextMenuNavigationAction::SaveAs), "statement (1).bin"sv);
}

// A link opened from a context menu loads though the process of its page exited with the menu open.
void expect_link_opens_after_its_source_process_exited(Core::AnonymousBuffer const& theme)
{
    TestHttpServer page_server { {}, {}, {} };
    TestHttpServer link_server { "Content-Type: text/html\r\n"sv, MUST(ByteBuffer::copy("<p>Linked</p>"sv.bytes())), {} };
    auto view = ViewOpeningTabsInTheApplication::create(theme);
    load_page(*view, page_server.page_url());
    show_link(*view, link_server.page_url());

    auto menu = open_context_menu(*view, { 50, 50 });
    kill_page_process(*view);
    view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::OpenInNewTab);
    auto navigation = WebView::WebContentPage::take_held_navigation(TestApplication::the().background_tab_navigation_id.release_value());

    auto background_view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*background_view, link_server.page_url(), [&] { background_view->load(navigation.release_value()); });
}

void expect_navigation_renders_sniffed_html(Core::AnonymousBuffer const& theme)
{
    // The bytes that identify the document as HTML arrive in two parts, a second apart.
    auto html = "<!DOCTYPE html><title>Sniffed</title>"sv;
    TestHttpServer server { {}, MUST(ByteBuffer::copy(html.bytes())), 5 };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    load_page(*view, server.url());
    if (view->title() != "Sniffed"sv) {
        warnln("FAIL: a response sniffed as HTML has the title \"{}\"", view->title());
        VERIFY_NOT_REACHED();
    }
}

// Stores a cookie of each SameSite mode for 127.0.0.1 and for localhost.
void store_cookies_of_each_same_site_mode(WebView::HeadlessWebView& view, Test::PageServer const& server)
{
    auto cookies = { "strict=1; SameSite=Strict"sv, "lax=1; SameSite=Lax"sv, "none=1; SameSite=None; Secure"sv };
    auto same_site = HTTP::Cookie::SameSiteContext::same_site();
    for (auto host : { "127.0.0.1"sv, "localhost"sv }) {
        auto url = server.url(host, "/"sv);
        for (auto text : cookies) {
            auto cookie = *HTTP::Cookie::parse_cookie(url, text);
            view.session().cookie_jar->set_cookie(url, cookie, HTTP::Cookie::Source::Http, {}, same_site);
        }
    }
}

ByteString cookies_of_request(StringView request_head)
{
    for (auto line : request_head.split_view("\r\n"sv)) {
        if (line.starts_with("Cookie:"sv, CaseSensitivity::CaseInsensitive))
            return line.substring_view(7).trim_whitespace();
    }
    return {};
}

}

TEST_CASE(private_hyperlink_download_outlives_its_window_before_headers)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateHyperlinkDownload"sv };
    VERIFY(setenv("XDG_DOWNLOAD_DIR", environment.directory().characters(), 1) == 0);
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    auto body = make_body(4096);
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, body, {} };
    FinishedDownloadRecorder recorder;
    WeakPtr<WebView::BrowsingSession> original;
    {
        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
        original = view->session().make_weak_ptr();
        load_page(*view, server.page_url());
        server.hold_headers(true);
        click_download_link(*view, server.url().serialize(), "private-link.bin"sv);
        Core::EventLoop::current().spin_until([&] { return app->file_downloader().has_detached_downloads(); });
    }
    Core::EventLoop::current().spin_until([] { return !WebView::Application::private_session_if_open(); });
    VERIFY(original);
    auto next = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    VERIFY(&next->session() != original.ptr());
    server.hold_headers(false);
    Core::EventLoop::current().spin_until([&] { return !original; });

    EXPECT(!recorder.has_started());
    EXPECT(!app->file_downloader().has_detached_downloads());
    EXPECT(app->file_downloader().downloads_of_session(WebView::IsPrivate::Yes).is_empty());
    auto file = TRY_OR_FAIL(Core::File::open(LexicalPath::join(environment.directory(), "private-link.bin"sv).string(), Core::File::OpenMode::Read));
    auto contents = TRY_OR_FAIL(file->read_until_eof());
    EXPECT(contents.bytes() == body.bytes());
}

TEST_CASE(resetting_private_browsing_stops_a_pending_hyperlink_request)
{
    Test::HeadlessTestEnvironment environment { "TestResetPrivateHyperlink"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    TestHttpServer server { "Content-Type: application/octet-stream\r\n"sv, make_body(4096), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    load_page(*view, server.page_url());
    server.hold_headers(true);
    click_download_link(*view, server.url().serialize(), "reset.bin"sv);
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return server.request_count() > 0; });
    VERIFY(app->file_downloader().has_detached_downloads());
    app->reset_private_browsing_session();
    EXPECT(!app->file_downloader().has_detached_downloads());
    Core::EventLoop::current().spin_until([&] { return server.disconnected_before_headers(); });
}

TEST_CASE(old_private_views_cannot_start_downloads_after_reset)
{
    Test::HeadlessTestEnvironment environment { "TestPrivateDownloadsAfterReset"sv };
    VERIFY(setenv("XDG_DOWNLOAD_DIR", environment.directory().characters(), 1) == 0);
    signal(SIGPIPE, SIG_IGN);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));
    TestHttpServer server { "Content-Disposition: attachment\r\n"sv, make_body(4096), {} };
    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    load_page(*view, server.page_url());
    show_link(*view, server.url());
    auto menu = open_context_menu(*view, { 50, 50 });
    FinishedDownloadRecorder recorder;
    server.hold_headers(true);
    view->load_from_browser_ui(server.url());
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return server.request_count() > 0; });

    app->reset_private_browsing_session();
    auto next = WebView::HeadlessWebView::create(theme, { 800, 600 }, WebView::IsPrivate::Yes);
    EXPECT(next->session().may_start_download());
    server.hold_headers(false);
    view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
    click_download_link(*view, server.url().serialize(), "late.bin"sv);
    expect_nothing_downloads("an old private view after a reset"sv, recorder);
    EXPECT_EQ(server.request_count(), 1uz);
}

TEST_CASE(own_requests_of_a_navigation_download_use_the_cookies_of_a_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationDownloadCookies"sv };
    VERIFY(setenv("XDG_DOWNLOAD_DIR", environment.directory().characters(), 1) == 0);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string()));

    struct Case {
        StringView name;
        StringView page_headers;
        StringView page;
        bool redirects_to_another_site;
        StringView expected_cookies;
        bool saves_link { false };
    };
    for (auto const& test : {
             Case { "top-level"sv, {}, "<!DOCTYPE html><script>location.href = '/file'</script>"sv, false, "strict=1; lax=1; none=1"sv },
             Case { "redirected top-level"sv, {}, "<!DOCTYPE html><script>location.href = '/file'</script>"sv, true, "lax=1; none=1"sv },
             Case { "redirected frame"sv, {}, "<!DOCTYPE html><iframe src='/file'></iframe>"sv, true, ""sv },
             Case { "frame in a sandboxed page"sv, "Content-Security-Policy: sandbox allow-scripts allow-downloads\r\n"sv, "<!DOCTYPE html><iframe src='/file'></iframe>"sv, false, ""sv },
             Case { "saved link"sv, {}, "<!DOCTYPE html><a style='position: fixed; inset: 0'>link</a><script>document.querySelector('a').href = `http://localhost:${location.port}/file`</script>"sv, false, "lax=1; none=1"sv, true },
             Case { "saved link of a credentialless page"sv, "Cross-Origin-Embedder-Policy: credentialless\r\n"sv, "<!DOCTYPE html><a style='position: fixed; inset: 0'>link</a><script>document.querySelector('a').href = `http://localhost:${location.port}/file`</script>"sv, false, ""sv, true },
         }) {
        ByteString redirect;
        size_t request_count = 0;
        Optional<ByteString> cookies;
        Test::PageServer server { [&](StringView path, StringView request_head) -> Test::PageResponse {
            if (path == "/page"sv)
                return { .headers = test.page_headers, .body = test.page };
            if (path != "/file"sv && path != "/other"sv)
                return { .status = "404 Not Found"sv };
            if (++request_count == 1)
                return { .status = "503 Service Unavailable"sv, .headers = "Content-Disposition: attachment\r\nRetry-After: 0\r\n"sv };
            if (test.redirects_to_another_site && path == "/file"sv)
                return { .status = "302 Found"sv, .headers = redirect };
            cookies = cookies_of_request(request_head);
            return { .content_type = "application/octet-stream"sv, .body = "contents"sv };
        } };
        redirect = ByteString::formatted("Location: {}\r\n", server.url("localhost"sv, "/other"sv));

        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        store_cookies_of_each_same_site_mode(*view, server);

        FinishedDownloadRecorder recorder;
        if (test.saves_link) {
            load_page(*view, server.url("127.0.0.1"sv, "/page"sv));
            auto menu = open_context_menu(*view, { 50, 50 });
            view->do_context_menu_navigation_action(menu.id, WebView::ContextMenuNavigationTarget::Link, WebView::ContextMenuNavigationAction::Download);
        } else {
            view->load_from_browser_ui(server.url("127.0.0.1"sv, "/page"sv));
        }
        EXPECT(Test::spin_until([&] { return recorder.finished().has_value(); }));
        auto sent_cookies = cookies.value_or("no request");
        if (sent_cookies != test.expected_cookies)
            FAIL(ByteString::formatted("{}: \"{}\" instead of \"{}\"", test.name, sent_cookies, test.expected_cookies));
    }
}

TEST_CASE(hyperlink_downloads_use_the_cookies_of_a_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestHyperlinkDownloadCookies"sv };
    VERIFY(setenv("XDG_DOWNLOAD_DIR", environment.directory().characters(), 1) == 0);
    auto app = TRY_OR_FAIL(environment.create_application());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    // The link is in the page or in its frame, and its file is on another port.
    auto page_host = "127.0.0.1"sv;
    auto other_site = "localhost"sv;
    struct Case {
        StringView name;
        Optional<StringView> frame_host;
        StringView file_host;
        bool redirects;
        StringView expected_cookies;
    };
    for (auto const& test : {
             Case { "cross-origin link"sv, {}, page_host, false, "strict=1; lax=1; none=1"sv },
             Case { "cross-site link"sv, {}, other_site, false, "lax=1; none=1"sv },
             Case { "link redirected to another origin"sv, {}, page_host, true, "strict=1; lax=1; none=1"sv },
             Case { "link redirected to another site"sv, {}, other_site, true, "lax=1; none=1"sv },
             Case { "cross-origin link in a frame"sv, page_host, page_host, false, "strict=1; lax=1; none=1"sv },
             Case { "cross-site link in a frame"sv, page_host, other_site, false, ""sv },
             Case { "link in a cross-site frame"sv, other_site, other_site, false, ""sv },
         }) {
        Optional<ByteString> cookies;
        Test::PageServer file_server { [&](StringView path, StringView request_head) -> Test::PageResponse {
            if (path != "/file"sv)
                return { .status = "404 Not Found"sv };
            cookies = cookies_of_request(request_head);
            return { .content_type = "application/octet-stream"sv, .body = "contents"sv };
        } };
        auto file = file_server.url(test.file_host, "/file"sv);
        auto redirect = ByteString::formatted("Location: {}\r\n", file);
        ByteString link;
        ByteString frame;
        Test::PageServer server { [&](StringView path) -> Test::PageResponse {
            if (path == "/link"sv)
                return { .body = link };
            if (path == "/frame"sv)
                return { .body = frame };
            if (path == "/redirect"sv)
                return { .status = "302 Found"sv, .headers = redirect };
            return { .status = "404 Not Found"sv };
        } };
        auto link_url = test.redirects ? server.url(page_host, "/redirect"sv) : file;
        link = ByteString::formatted(
            "<!DOCTYPE html><a download href='{}'></a><script>document.links[0].click()</script>", link_url);
        if (test.frame_host.has_value()) {
            auto frame_url = server.url(*test.frame_host, "/link"sv);
            frame = ByteString::formatted("<!DOCTYPE html><iframe src='{}'></iframe>", frame_url);
        }

        auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
        store_cookies_of_each_same_site_mode(*view, server);

        FinishedDownloadRecorder recorder;
        view->load_from_browser_ui(server.url(page_host, test.frame_host.has_value() ? "/frame"sv : "/link"sv));
        EXPECT(Test::spin_until([&] { return recorder.finished().has_value(); }));
        auto sent_cookies = cookies.value_or("no request");
        if (sent_cookies != test.expected_cookies)
            FAIL(ByteString::formatted("{}: \"{}\" instead of \"{}\"", test.name, sent_cookies, test.expected_cookies));
    }
}

TEST_CASE(navigation_downloads)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationDownloads"sv, 120 };
    auto const& test_directory = environment.directory();

    VERIFY(setenv("XDG_CACHE_HOME", test_directory.characters(), 1) == 0);
    VERIFY(setenv("XDG_DOWNLOAD_DIR", test_directory.characters(), 1) == 0);
    signal(SIGPIPE, SIG_IGN);

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto body = make_body(1 * MiB);
    expect_navigation_downloads_body(theme, "an attachment"sv, "Content-Disposition: attachment; filename=\"attachment.bin\"\r\n"sv, body);
    expect_navigation_downloads_body(theme, "a response of an unrenderable type"sv, "Content-Type: application/octet-stream\r\n"sv, body);
    expect_navigation_downloads_body(theme, "a response of an unrenderable type whose bytes arrive in parts"sv, "Content-Type: application/octet-stream\r\n"sv, body, 500);
    expect_navigation_downloads_cached_body(theme, "a response of an unrenderable type from the disk cache"sv, "Cache-Control: max-age=3600\r\nContent-Type: application/octet-stream\r\n"sv, body);
    expect_navigation_downloads_body(theme, "a response of an XML type that is not rendered"sv, "Content-Type: application/vnd.apple.installer+xml\r\n"sv, body);
    expect_navigation_downloads_body(theme, "a response of an XML image type that is not rendered"sv, "Content-Type: image/example+xml\r\n"sv, body);
    expect_navigation_downloads_body(theme, "a response sniffed as unrenderable"sv, {}, body);
    expect_navigation_downloads_body(theme, "a response sniffed from bytes that arrive in parts"sv, {}, body, 500);
    expect_navigation_downloads_cached_body(theme, "a response sniffed from the disk cache"sv, "Cache-Control: max-age=3600\r\n"sv, body);
    expect_navigation_downloads_body(theme, "a short response sniffed as unrenderable"sv, {}, make_body(100));
    expect_navigation_downloads_body(theme, "a short response sniffed from bytes that arrive in parts"sv, {}, make_body(100), 50);
    expect_navigation_downloads_decoded_body(theme, "an encoded response sniffed as unrenderable"sv, body, false);
    expect_navigation_downloads_decoded_body(theme, "an encoded response sniffed from bytes that arrive in parts"sv, body, false, 500);
    expect_navigation_downloads_decoded_body(theme, "a short encoded response sniffed as unrenderable"sv, make_body(100), false);
    expect_navigation_downloads_decoded_body(theme, "a cross-site encoded response sniffed as unrenderable"sv, body, true);
    expect_navigation_downloads_decoded_body(theme, "a cross-site encoded response sniffed from bytes that arrive in parts"sv, body, true, 500);
    expect_navigation_downloads_cached_body(theme, "an attachment from the disk cache"sv, "Cache-Control: max-age=3600\r\nContent-Disposition: attachment; filename=\"attachment.bin\"\r\n"sv, body);

    // The host of a response with an opaque origin adopts it through its client without a site.
    expect_cross_site_navigation_downloads_body(theme, "a cross-site sandboxed response"sv, "Content-Security-Policy: sandbox allow-downloads\r\nContent-Type: application/octet-stream\r\n"sv, body, false);
    expect_cross_site_navigation_downloads_body(theme, "a cross-site attachment sandboxed without allow-downloads"sv, "Content-Security-Policy: sandbox\r\nContent-Disposition: attachment; filename=\"sandboxed.bin\"\r\n"sv, body, true);

    for (bool redirect : { false, true }) {
        expect_cross_site_navigation_downloads_body(theme, "a cross-site attachment"sv, "Content-Disposition: attachment; filename=\"cross-site.bin\"\r\n"sv, body, redirect);
        expect_cross_site_navigation_downloads_body(theme, "a cross-site response of an unrenderable type"sv, "Content-Type: application/octet-stream\r\n"sv, body, redirect);
        expect_cross_site_navigation_downloads_body(theme, "a cross-site response sniffed as unrenderable"sv, {}, body, redirect);
    }
    expect_cross_site_navigation_downloads_body(theme, "a cross-site response whose bytes arrive in parts"sv, "Content-Type: application/octet-stream\r\n"sv, body, false, 500);
    expect_cross_site_navigation_downloads_body(theme, "a cross-site response sniffed from bytes that arrive in parts"sv, {}, body, false, 500);
    expect_navigation_downloads_buffered_body(theme);
    expect_reload_downloads_body(theme, body);
    expect_inline_filename_is_used(theme);
    expect_navigation_renders_sniffed_html(theme);
    expect_response_that_fails_before_its_type_is_known_downloads_nothing(theme);
    expect_navigation_ended_while_the_type_is_unknown_downloads_nothing(theme, NavigationEnd::NavigationAway);
    expect_navigation_ended_while_the_type_is_unknown_downloads_nothing(theme, NavigationEnd::WindowStop);
    expect_navigation_ended_while_the_type_is_unknown_downloads_nothing(theme, NavigationEnd::DocumentOpen);

    expect_hyperlink_downloads_are_named(theme);
    expect_colons_in_download_names_are_replaced(theme);
    expect_hyperlink_download_of_an_error_fails(theme);
    expect_navigation_to_an_error_shows_a_page(theme, "Content-Type: application/octet-stream\r\n"sv);
    expect_hyperlink_download_of_a_null_body_status_downloads_nothing(theme);
    expect_hyperlink_downloads_local_bodies(theme);
    expect_sandboxed_frame_does_not_download_hyperlink(theme);
    expect_sandboxed_frame_does_not_download_navigation_response(theme);
    expect_ui_process_decides_what_a_hyperlink_download_is(theme);
    expect_ui_process_enforces_the_source_documents_embedder_policy(theme);
    expect_context_menu_actions_take_the_navigations_of_their_menu(theme);
    expect_context_menu_saves_local_images(theme);
    expect_context_menu_saves_images_as_their_elements_fetch_them(theme);
    expect_context_menu_saves_a_cross_origin_link_with_credentials(theme);
    expect_context_menu_saves_a_rate_limited_link_after_retrying(theme);
    expect_context_menu_saves_a_cross_site_link_without_its_strict_cookies(theme);
    expect_context_menu_saves_a_null_body_as_an_empty_file(theme);
    expect_context_menu_saves_a_link_under_its_download_name(theme);
    expect_context_menu_save_reports_its_violation(theme);
    expect_link_opens_after_its_source_process_exited(theme);

    outln("PASS: navigation responses and hyperlinks download byte for byte");
}
