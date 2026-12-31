/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibCore/File.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/WebContentClient.h>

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

Test::PageResponse respond_with_page(StringView)
{
    return { .body = "<!DOCTYPE html>"sv };
}

struct Fixture {
    Fixture()
        : application(MUST(environment.create_application<TestApplication>()))
        , view(Test::create_view())
    {
    }

    Test::HeadlessTestEnvironment environment { "TestProcessPlacement"sv };
    NonnullOwnPtr<TestApplication> application;
    Test::PageServer pdf_server { [](StringView) -> Test::PageResponse {
        return { .content_type = "application/pdf"sv, .body = "%PDF-1.0\n"sv };
    } };
    URL::URL pdf { pdf_server.url("127.0.0.1"sv, "/"sv) };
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

TEST_CASE(a_viewer_joins_the_process_of_its_site_in_the_group)
{
    Fixture fixture;
    Test::PageServer page { respond_with_page };
    auto site_process = load(*fixture.view, page.url("127.0.0.1"sv, "/"sv));
    EXPECT_EQ(navigate_from_page(*fixture.view, fixture.pdf), site_process);
}

TEST_CASE(a_viewer_does_not_join_an_origin_keyed_process_of_its_site)
{
    Fixture fixture;
    Test::PageServer page { [](StringView) -> Test::PageResponse {
        return { .headers = "Origin-Agent-Cluster: ?1\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    auto origin_process = load(*fixture.view, page.url("127.0.0.1"sv, "/"sv));
    VERIFY(fixture.view->traversable().active_document().isolation_key()->owner.has<URL::Origin>());
    EXPECT_NE(navigate_from_page(*fixture.view, fixture.pdf), origin_process);
}

TEST_CASE(a_viewer_leaves_the_process_of_another_site_that_opens_it_without_an_opener)
{
    Fixture fixture;
    Test::PageServer page { respond_with_page };
    auto opener_process = load(*fixture.view, page.url("localhost"sv, "/"sv));

    EXPECT_NE(process_displaying(open_without_opener(fixture, fixture.pdf), fixture.pdf), opener_process);
}

TEST_CASE(a_viewer_leaves_the_process_of_a_sandboxed_page_of_another_site)
{
    Fixture fixture;
    Test::PageServer page { [](StringView) -> Test::PageResponse {
        return { .headers = "Content-Security-Policy: sandbox allow-scripts\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    auto page_process = load(*fixture.view, page.url("localhost"sv, "/"sv));

    EXPECT_NE(navigate_from_page(*fixture.view, fixture.pdf), page_process);
}

TEST_CASE(a_viewer_shares_no_process_with_a_data_url_page_of_another_site)
{
    Fixture fixture;
    Test::PageServer page { respond_with_page };
    load(*fixture.view, page.url("localhost"sv, "/"sv));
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
    Test::PageServer page { [](StringView) -> Test::PageResponse {
        return { .headers = "Content-Security-Policy: sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    load(*fixture.view, page.url("127.0.0.1"sv, "/"sv));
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

TEST_CASE(a_local_file_frame_joins_the_process_of_its_group)
{
    Fixture fixture;
    auto parent = create_local_file(fixture, "parent.html"sv);
    auto child = create_local_file(fixture, "child.html"sv);
    auto file_process = load(*fixture.view, parent);
    fixture.view->run_javascript(MUST(String::formatted("const frame = document.createElement('iframe'); frame.src = '{}'; document.body.append(frame);", child)));
    auto& traversable = fixture.view->traversable();
    VERIFY(Test::spin_until([&] { return !traversable.children().is_empty() && traversable.children().first()->active_document().creation_url() == child; }));
    EXPECT_EQ(traversable.children().first()->active_document().host()->client().pid(), file_process);
}

TEST_CASE(a_local_file_needs_a_new_process_when_the_tab_has_only_hosted_about_blank)
{
    Fixture fixture;
    auto initial_process = fixture.view->web_content_pid();
    auto file_process = load(*fixture.view, create_local_file(fixture, "page.html"sv));
    EXPECT_NE(file_process, initial_process);

    auto const& file = fixture.view->traversable().active_document();
    auto blank_tab = Test::create_view();
    auto& client = blank_tab->page().client();
    VERIFY(!client.isolation_key().has_value());
    EXPECT(!client.can_reuse_for(file));
    EXPECT(!client.prepare_to_host(file, WebView::WebContentClient::ProcessUse::Reuse));
    EXPECT(!client.isolation_key().has_value());
    EXPECT(!client.may_read_local_files());
}

TEST_CASE(a_local_file_leaves_the_process_of_a_site)
{
    Fixture fixture;
    Test::PageServer page { respond_with_page };
    auto site_process = load(*fixture.view, page.url("localhost"sv, "/"sv));

    EXPECT_NE(load(*fixture.view, create_local_file(fixture, "page.html"sv)), site_process);
}

TEST_CASE(a_blank_page_of_a_local_file_shares_no_process_with_a_site)
{
    Fixture fixture;
    load(*fixture.view, create_local_file(fixture, "page.html"sv));
    navigate_from_page(*fixture.view, URL::about_blank());

    Test::PageServer page { respond_with_page };
    load(*fixture.view, page.url("localhost"sv, "/"sv));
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

TEST_CASE(traversing_back_through_about_blank_after_a_browsing_context_group_switch)
{
    Fixture fixture;
    auto& view = *fixture.view;
    Test::PageServer page { [](StringView path) -> Test::PageResponse {
        if (path == "/coop"sv)
            return { .headers = "Cross-Origin-Opener-Policy: same-origin\r\n"sv, .body = "<!DOCTYPE html>"sv };
        return { .headers = "Origin-Agent-Cluster: ?1\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    auto first = page.url("localhost"sv, "/"sv);
    auto blank = URL::Parser::basic_parse("about:blank#x"sv).release_value();
    load(view, first);
    auto const& traversable = view.traversable();
    EXPECT(traversable.active_document().isolation_key() == WebView::IsolationKey { first.origin() });
    navigate_from_page(view, blank);
    navigate_from_page(view, page.url("localhost"sv, "/coop"sv));

    view.traverse_the_history_by_delta(-1);
    process_displaying(view, blank);
    view.traverse_the_history_by_delta(-1);
    EXPECT(Test::spin_until([&] { return !view.is_loading() && traversable.active_document().creation_url() == first; }));
}

TEST_CASE(a_data_page_of_a_local_file_keeps_file_access_across_a_browsing_context_group_switch)
{
    Fixture fixture;
    auto& view = *fixture.view;
    Test::PageServer page { [](StringView) -> Test::PageResponse {
        return { .headers = "Cross-Origin-Opener-Policy: same-origin\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    load(view, create_local_file(fixture, "page.html"sv));
    auto data_url = URL::Parser::basic_parse("data:text/html,child"sv).release_value();
    auto first_process = navigate_from_page(view, data_url);
    EXPECT(view.page().client().may_read_local_files());

    load(view, page.url("localhost"sv, "/"sv));
    EXPECT(!view.page().client().may_read_local_files());

    view.traverse_the_history_by_delta(-1);
    EXPECT_NE(process_displaying(view, data_url), first_process);
    EXPECT(view.page().client().isolation_key() == WebView::IsolationKey { WebView::IsolationKey::LocalFiles {} });
    EXPECT(view.page().client().may_read_local_files());
}

TEST_CASE(a_data_url_keeps_its_opaque_creators_key_across_history_traversal_and_reload)
{
    Fixture fixture;
    auto& view = *fixture.view;
    auto& traversable = view.traversable();
    load(view, URL::Parser::basic_parse("data:text/html,creator"sv).release_value());
    auto creator_key = traversable.active_document().isolation_key();
    VERIFY(creator_key.has_value());
    EXPECT(creator_key->owner.has<URL::Origin>());

    auto url = URL::Parser::basic_parse("data:text/html,child"sv).release_value();
    navigate_from_page(view, url);
    EXPECT(traversable.active_document().isolation_key() == creator_key);

    Test::PageServer page { respond_with_page };
    load(view, page.url("localhost"sv, "/"sv));
    view.traverse_the_history_by_delta(-1);
    process_displaying(view, url);
    EXPECT(traversable.active_document().isolation_key() == creator_key);

    auto document_id = traversable.active_document().id();
    view.reload();
    VERIFY(Test::spin_until([&] { return !view.is_loading() && traversable.active_document().id() != document_id; }));
    EXPECT_EQ(traversable.active_document().creation_url(), url);
    EXPECT(traversable.active_document().isolation_key() == creator_key);
}

TEST_CASE(a_data_url_page_keeps_the_process_of_the_page_that_opens_it_without_an_opener)
{
    Fixture fixture;
    Test::PageServer page { respond_with_page };
    auto opener_process = load(*fixture.view, page.url("localhost"sv, "/"sv));
    auto data_url = URL::Parser::basic_parse("data:text/html,page"sv).release_value();

    EXPECT_EQ(process_displaying(open_without_opener(fixture, data_url), data_url), opener_process);
}

TEST_CASE(the_error_page_of_a_frame_goes_with_the_site_that_failed)
{
    Fixture fixture;
    Test::PageServer frame { [](StringView) -> Test::PageResponse {
        return { .headers = "X-Frame-Options: DENY\r\n"sv, .body = "<!DOCTYPE html>"sv };
    } };
    auto body = ByteString::formatted("<!DOCTYPE html><iframe src='{}'></iframe>", frame.url("127.0.0.1"sv, "/"sv));
    Test::PageServer page { [&](StringView) -> Test::PageResponse { return { .body = body }; } };

    auto error_page_shares_the_process_of_a_page_of = [&](StringView host) {
        auto page_process = load(*fixture.view, page.url(host, "/"sv));
        auto const& document = fixture.view->traversable().children().first()->active_document();
        EXPECT_EQ(document.creation_url(), URL::about_error());
        return document.host()->client().pid() == page_process;
    };
    EXPECT(!error_page_shares_the_process_of_a_page_of("localhost"sv));
    EXPECT(error_page_shares_the_process_of_a_page_of("127.0.0.1"sv));
}

TEST_CASE(an_error_page_leaves_the_process_of_another_site_that_opens_it_without_an_opener)
{
    Fixture fixture;
    Test::PageServer page { respond_with_page };
    auto opener_process = load(*fixture.view, page.url("localhost"sv, "/"sv));
    // NB: Fetches of this port are blocked.
    auto unreachable = URL::Parser::basic_parse("http://127.0.0.1:1/"sv).release_value();

    EXPECT_NE(process_displaying(open_without_opener(fixture, unreachable), URL::about_error()), opener_process);
}
