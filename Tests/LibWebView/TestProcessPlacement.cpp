/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <LibCore/File.h>
#include <LibCore/TCPServer.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalTraversable.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    using Test::HeadlessApplication::HeadlessApplication;

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions& request_server_options, WebView::WebContentOptions& web_content_options) override
    {
        Test::HeadlessApplication::create_platform_options(browser_options, request_server_options, web_content_options);
        browser_options.allow_popups = WebView::AllowPopups::Yes;
    }
};

class Server {
public:
    Server(StringView headers, StringView body)
        : m_response(ByteString::formatted("HTTP/1.1 200 OK\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}", headers, body.length(), body))
        , m_server(MUST(Core::TCPServer::try_create()))
    {
        MUST(m_server->listen(IPv4Address { 127, 0, 0, 1 }, 0));
        m_server->on_ready_to_accept = [this] {
            auto connection = MUST(m_server->accept());
            MUST(connection->write_until_depleted(m_response.bytes()));
            m_connections.append(move(connection));
        };
    }

    URL::URL url(StringView host) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}/", host, *m_server->local_port())).release_value();
    }

private:
    ByteString m_response;
    NonnullRefPtr<Core::TCPServer> m_server;
    Vector<NonnullOwnPtr<Core::TCPSocket>> m_connections;
};

struct Fixture {
    Fixture()
        : application(MUST(environment.create_application<TestApplication>()))
        , view(Test::create_view())
    {
    }

    Test::HeadlessTestEnvironment environment { "TestProcessPlacement"sv };
    NonnullOwnPtr<TestApplication> application;
    Server pdf_server { "Content-Type: application/pdf\r\n"sv, "%PDF-1.0\n"sv };
    URL::URL pdf { pdf_server.url("127.0.0.1"sv) };
    NonnullOwnPtr<WebView::HeadlessWebView> view;
};

pid_t process_displaying(WebView::ViewImplementation& view, URL::URL const& url)
{
    VERIFY(Test::spin_until([&] { return !view.is_loading() && view.traversable().active_document().creation_url() == url; }));
    return view.web_content_pid();
}

pid_t load(WebView::ViewImplementation& view, URL::URL const& url)
{
    view.load_from_browser_ui(url);
    return process_displaying(view, url);
}

pid_t navigate_from_page(WebView::ViewImplementation& view, URL::URL const& url)
{
    view.run_javascript(MUST(String::formatted("location.href = '{}';", url)));
    return process_displaying(view, url);
}

URL::URL create_local_file(Fixture& fixture, StringView name)
{
    auto path = ByteString::formatted("{}/{}", fixture.environment.directory(), name);
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted("<!DOCTYPE html>"sv));
    return URL::create_with_file_scheme(path).release_value();
}

WebView::ViewImplementation& open_without_opener(Fixture& fixture, URL::URL const& url)
{
    Optional<String> popup;
    auto open_popup = move(fixture.view->on_new_web_view);
    fixture.view->on_new_web_view = [&](auto activate_tab, auto hints, auto& traversable) {
        popup = open_popup(activate_tab, hints, traversable);
        return *popup;
    };
    fixture.view->run_javascript(MUST(String::formatted("window.open('{}', '_blank', 'noopener');", url)));
    VERIFY(Test::spin_until([&] { return popup.has_value(); }));
    fixture.view->on_new_web_view = move(open_popup);
    return *WebView::ViewImplementation::find_view_by_handle(*popup);
}

}

TEST_CASE(a_viewer_leaves_the_process_of_another_site_that_opens_it_without_an_opener)
{
    Fixture fixture;
    Server page { "Content-Type: text/html\r\n"sv, "<!DOCTYPE html>"sv };
    auto opener_process = load(*fixture.view, page.url("localhost"sv));

    EXPECT_NE(process_displaying(open_without_opener(fixture, fixture.pdf), fixture.pdf), opener_process);
}

TEST_CASE(a_viewer_leaves_the_process_of_a_sandboxed_page_of_another_site)
{
    Fixture fixture;
    Server page { "Content-Type: text/html\r\nContent-Security-Policy: sandbox allow-scripts\r\n"sv, "<!DOCTYPE html>"sv };
    auto page_process = load(*fixture.view, page.url("localhost"sv));

    EXPECT_NE(navigate_from_page(*fixture.view, fixture.pdf), page_process);
}

TEST_CASE(a_viewer_shares_no_process_with_a_data_url_page_of_another_site)
{
    Fixture fixture;
    Server page { "Content-Type: text/html\r\n"sv, "<!DOCTYPE html>"sv };
    load(*fixture.view, page.url("localhost"sv));
    auto data_url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();
    auto page_process = navigate_from_page(*fixture.view, data_url);

    auto viewer_process = navigate_from_page(*fixture.view, fixture.pdf);
    EXPECT_NE(viewer_process, page_process);

    fixture.view->traverse_the_history_by_delta(-1);
    EXPECT_NE(process_displaying(*fixture.view, data_url), viewer_process);
}

TEST_CASE(a_viewer_shares_no_process_with_a_popup_that_escaped_a_sandbox_of_its_site)
{
    Fixture fixture;
    Server page { "Content-Type: text/html\r\nContent-Security-Policy: sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox\r\n"sv, "<!DOCTYPE html>"sv };
    load(*fixture.view, page.url("127.0.0.1"sv));
    auto data_url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();
    auto& popup = open_without_opener(fixture, data_url);
    auto popup_process = process_displaying(popup, data_url);

    EXPECT_NE(navigate_from_page(popup, fixture.pdf), popup_process);
}

TEST_CASE(a_local_file_keeps_the_process_of_another_local_file)
{
    Fixture fixture;
    auto first_process = load(*fixture.view, create_local_file(fixture, "first.html"sv));

    EXPECT_EQ(load(*fixture.view, create_local_file(fixture, "second.html"sv)), first_process);
}

TEST_CASE(a_local_file_leaves_the_process_of_a_site)
{
    Fixture fixture;
    Server page { "Content-Type: text/html\r\n"sv, "<!DOCTYPE html>"sv };
    auto site_process = load(*fixture.view, page.url("localhost"sv));

    EXPECT_NE(load(*fixture.view, create_local_file(fixture, "page.html"sv)), site_process);
}

TEST_CASE(a_blank_page_of_a_local_file_shares_no_process_with_a_site)
{
    Fixture fixture;
    load(*fixture.view, create_local_file(fixture, "page.html"sv));
    navigate_from_page(*fixture.view, URL::about_blank());

    Server page { "Content-Type: text/html\r\n"sv, "<!DOCTYPE html>"sv };
    load(*fixture.view, page.url("localhost"sv));
    auto site_process = navigate_from_page(*fixture.view, URL::Parser::basic_parse("data:text/html,page"sv).release_value());

    fixture.view->traverse_the_history_by_delta(-2);
    EXPECT_NE(process_displaying(*fixture.view, URL::about_blank()), site_process);
    EXPECT(fixture.view->traversable().active_document().origin().is_file_origin());
}

TEST_CASE(a_viewer_keeps_the_process_of_a_viewer_of_the_same_origin)
{
    Fixture fixture;
    auto first_process = load(*fixture.view, fixture.pdf);

    EXPECT_EQ(load(*fixture.view, fixture.pdf.complete_url("other.pdf"sv).release_value()), first_process);
}

TEST_CASE(a_data_url_page_of_unknown_origin_leaves_the_process_of_a_viewer)
{
    Fixture fixture;
    auto viewer_process = load(*fixture.view, fixture.pdf);

    EXPECT_NE(load(*fixture.view, URL::Parser::basic_parse("data:text/html,page"sv).release_value()), viewer_process);
}

TEST_CASE(a_data_url_page_keeps_the_process_of_the_page_that_opens_it_without_an_opener)
{
    Fixture fixture;
    Server page { "Content-Type: text/html\r\n"sv, "<!DOCTYPE html>"sv };
    auto opener_process = load(*fixture.view, page.url("localhost"sv));
    auto data_url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();

    EXPECT_EQ(process_displaying(open_without_opener(fixture, data_url), data_url), opener_process);
}
