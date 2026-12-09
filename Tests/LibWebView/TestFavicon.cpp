/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Array.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

TEST_CASE(favicon)
{
    Test::HeadlessTestEnvironment environment { "TestFavicon"sv, 120 };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };

    // Wait out the initial about:blank load; navigating before it completes would drop the navigation.
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    {
        bool favicon_changed = false;

        view->on_favicon_change = [&](Optional<Gfx::Bitmap const&> bitmap, auto const&) {
            if (bitmap.has_value()) {
                VERIFY(bitmap->width() == 32);
                VERIFY(bitmap->height() == 32);
                VERIFY(bitmap->get_pixel(0, 0) == Gfx::Color::from_named_css_color_string("lime"sv));
                favicon_changed = true;
            }
        };

        view->load_html(R"(<!doctype html>
            <html>
                <link
                    rel="icon"
                    href='data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" version="1.0"><rect x="0" y="0" width="32" height="32" fill="lime"/></svg>'
                />
            </html>
        )"sv);

        Core::EventLoop::current().spin_until([&]() { return favicon_changed; });
    }

    {
        bool favicon_changed = false;
        Gfx::Color expected_color = Gfx::Color::Blue;

        view->on_favicon_change = [&](Optional<Gfx::Bitmap const&> bitmap, auto const&) {
            if (bitmap.has_value()) {
                VERIFY(bitmap->width() == 32);
                VERIFY(bitmap->height() == 32);
                VERIFY(bitmap->get_pixel(0, 0) == expected_color);
                favicon_changed = true;
            }
        };

        view->load_html(R"(<!doctype html>
            <link rel="icon" href='data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="blue"/></svg>'>
            <link id="preferred" rel="icon">
        )"sv);

        Core::EventLoop::current().spin_until([&]() { return favicon_changed; });

        for (auto invalid_icon : { "data:image/png,invalid"sv, "data:image/svg+xml,invalid"sv }) {
            expected_color = Gfx::Color::from_named_css_color_string("lime"sv).value();
            favicon_changed = false;
            view->run_javascript(R"(
                document.getElementById("preferred").href = 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="lime"/></svg>';
            )"_string);
            Core::EventLoop::current().spin_until([&]() { return favicon_changed; });

            // A failed replacement must discard this icon's cached bitmap and if it was the preferred icon, select the next most appropriate one.
            expected_color = Gfx::Color::Blue;
            favicon_changed = false;
            view->run_javascript(MUST(String::formatted("document.getElementById('preferred').href = '{}';", invalid_icon)));
            Core::EventLoop::current().spin_until([&]() { return favicon_changed; });
        }
    }

    {
        bool favicon_changed = false;

        view->on_favicon_change = [&](Optional<Gfx::Bitmap const&> bitmap, auto const&) {
            if (bitmap.has_value()) {
                VERIFY(bitmap->width() == 32);
                VERIFY(bitmap->height() == 32);
                VERIFY(bitmap->get_pixel(0, 0) == Gfx::Color::DarkGreen);
                favicon_changed = true;
            }
        };

        // Favicon with a red background and a dark green PNG. We should wait until the PNG is loaded before rasterizing the favicon.
        view->load_html(R"(<!doctype html>
            <html>
                <link
                    rel="icon"
                    href='data:image/svg+xml;utf8,<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" version="1.0" style="background-color: red"><image width="32" height="32" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAAD0lEQVR4AQEEAPv/AACAAAEEAIEu/TP9AAAAAElFTkSuQmCC"/></svg>'
                />
            </html>
        )"sv);

        Core::EventLoop::current().spin_until([&]() { return favicon_changed; });
    }
}

TEST_CASE(favicon_keeps_the_committed_documents_related_redirect_sources)
{
    Test::HeadlessTestEnvironment environment { "TestFaviconRedirects"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    Vector<NonnullOwnPtr<Core::TCPSocket>> connections;
    auto server = TRY_OR_FAIL(Core::TCPServer::try_create());
    TRY_OR_FAIL(server->listen(IPv4Address { 127, 0, 0, 1 }, 0));
    auto port = server->local_port().value();
    server->on_ready_to_accept = [&] {
        auto socket = MUST(server->accept());
        auto* connection = socket.ptr();
        connection->on_ready_to_read = [connection, port, request = ByteBuffer {}]() mutable {
            Array<u8, 4096> buffer;
            auto bytes = MUST(connection->read_some(buffer.span()));
            if (bytes.is_empty()) {
                connection->close();
                return;
            }
            request.append(bytes);
            StringView headers { request.bytes() };
            if (!headers.contains("\r\n\r\n"sv))
                return;

            ByteString response;
            if (headers.starts_with("GET /start "sv)) {
                response = ByteString::formatted("HTTP/1.1 302 Found\r\nLocation: http://site.localhost:{}/hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", port);
            } else if (headers.starts_with("GET /hop "sv)) {
                response = "HTTP/1.1 302 Found\r\nLocation: /landing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            } else if (headers.starts_with("GET /favicon.ico "sv)) {
                response = "HTTP/1.1 302 Found\r\nLocation: /icon.svg\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            } else {
                auto is_icon = headers.starts_with("GET /icon.svg "sv);
                auto body = is_icon
                    ? R"(<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="lime"/></svg>)"sv
                    : R"(<!doctype html><link rel="icon" href="/favicon.ico">)"sv;
                response = ByteString::formatted("HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    is_icon ? "image/svg+xml"sv : "text/html"sv, body.length(), body);
            }
            MUST(connection->write_until_depleted(response.bytes()));
            connection->close();
        };
        connections.append(move(socket));
    };

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    Core::EventLoop::current().spin_until([&] { return loaded; });

    auto url = [&](StringView host, StringView path) {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}{}", host, port, path)).release_value();
    };
    auto start = url("localhost"sv, "/start"sv);
    auto unrelated_start = url("127.0.0.1"sv, "/start"sv);
    auto hop = url("site.localhost"sv, "/hop"sv);
    auto landing = url("site.localhost"sv, "/landing"sv);
    auto root_icon = url("site.localhost"sv, "/favicon.ico"sv);

    bool received_icon = false;
    view->on_favicon_change = [&](Optional<Gfx::Bitmap const&> bitmap, Optional<URL::URL const&> icon_url) {
        if (!bitmap.has_value())
            return;
        EXPECT_EQ(icon_url, root_icon);
        EXPECT_EQ(view->url(), landing);
        received_icon = true;
    };

    view->load_from_browser_ui(start);
    Core::EventLoop::current().spin_until([&] { return received_icon; });
    EXPECT_EQ(view->traversable().active_document().favicon_redirect_sources(), (Vector { hop, start }));

    received_icon = false;
    view->load_from_browser_ui(unrelated_start);
    Core::EventLoop::current().spin_until([&] { return received_icon; });
    EXPECT_EQ(view->traversable().active_document().favicon_redirect_sources(), (Vector { hop }));
}
