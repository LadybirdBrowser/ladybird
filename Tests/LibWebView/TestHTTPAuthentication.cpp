/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <AK/Utf16String.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/AuthenticationStore.h>
#include <LibWebView/Extension.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

constexpr auto CHALLENGE = "WWW-Authenticate: Basic realm=\"test\"\r\n"sv;
// The credentials "user" and "password".
constexpr auto AUTHORIZATION = "Authorization: Basic dXNlcjpwYXNzd29yZA==\r\n"sv;

void spin_until(StringView what, Function<bool()> condition)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return condition() || !deadline->is_active(); });
    if (!condition()) {
        warnln("FAIL: {} did not happen within 30 seconds", what);
        VERIFY_NOT_REACHED();
    }
}

struct ProtectedServer {
    size_t unauthenticated_request_count { 0 };
    size_t request_count_without_credentials { 0 };
    bool misdirects_the_next_request { false };
    Vector<ByteString> titles;
    Test::PageServer server { [this](StringView path, StringView request_head) {
        if (!path.starts_with("/protected/"sv))
            return Test::PageResponse { .body = "<title>open</title>"sv };
        if (!request_head.contains("Authorization:"sv))
            ++request_count_without_credentials;
        if (misdirects_the_next_request) {
            misdirects_the_next_request = false;
            return Test::PageResponse { .status = "421 Misdirected Request"sv };
        }
        if (!request_head.contains(AUTHORIZATION)) {
            ++unauthenticated_request_count;
            return Test::PageResponse { .status = "401 Unauthorized"sv, .headers = CHALLENGE, .body = "<title>denied</title>"sv };
        }
        if (path == "/protected/nothing"sv)
            return Test::PageResponse { .status = "204 No Content"sv };
        titles.append(ByteString::formatted("<title>{}</title>", path));
        return Test::PageResponse { .body = titles.last() };
    } };

    URL::URL url(StringView path) const { return server.url("127.0.0.1"sv, path); }
};

struct TestView {
    explicit TestView(Core::AnonymousBuffer theme, WebView::IsPrivate is_private = WebView::IsPrivate::No)
        : view(WebView::HeadlessWebView::create(move(theme), { 800, 600 }, is_private))
    {
        view->on_title_change = [this](Utf16String const& new_title) { title = new_title; };
        view->on_request_authentication = [this](auto request_id, URL::URL const& url, auto navigates_top_level_traversable) {
            ++prompt_count;
            prompt_request_id = request_id;
            prompted_url = url;
            prompt_navigates_top_level_traversable = navigates_top_level_traversable == WebView::ViewImplementation::NavigatesTopLevelTraversable::Yes;
        };
        view->on_cancel_authentication_request = [this](auto) { ++cancelled_prompt_count; };
        view->on_page_cover_change = [this](bool is_covered) {
            page_cover_changes.append(is_covered);
            if (!is_covered) {
                url_when_the_page_showed_again = view->url();
                displayed_url_when_the_page_showed_again = view->displayed_url();
            }
        };
    }

    void sign_in(StringView password = "password"sv)
    {
        view->authentication_closed(prompt_request_id, WebView::AuthenticationStore::Credentials { "user"sv, password });
    }

    void decline_to_sign_in()
    {
        view->authentication_closed(prompt_request_id, {});
    }

    // Signs in with the wrong password, and stores the right one before the fetch that follows asks for credentials.
    void sign_in_and_replace_the_credentials(URL::URL const& url)
    {
        sign_in("wrong"sv);
        WebView::Application::default_session().authentication_store.set_credentials("http://127.0.0.1"_utf16, url, "test"sv, { "user"sv, "password"sv });
    }

    // Adds an iframe to the page, whose title becomes the titles of the documents that its iframes loaded.
    void add_iframe(URL::URL const& url)
    {
        view->run_javascript(MUST(String::formatted(R"js(
            (() => {{
                const frame = document.createElement("iframe");
                frame.onload = () => {{
                    const titles = Array.from(document.querySelectorAll("iframe"), frame => frame.contentDocument.title);
                    document.title = titles.filter(title => title).join(" ");
                }};
                frame.src = "{}";
                document.body.append(frame);
            }})();
        )js",
            url)));
    }

    // Adds an object or an embed element that loads the URL to the page, whose title becomes the event that it fires.
    void add_an_element_that_loads(StringView local_name, StringView attribute, URL::URL const& url)
    {
        view->run_javascript(MUST(String::formatted(R"js(
            (() => {{
                const element = document.createElement("{0}");
                element.onload = () => (document.title = "{0} loaded");
                element.onerror = () => (document.title = "{0} failed");
                element.{1} = "{2}";
                document.body.append(element);
            }})();
        )js",
            local_name, attribute, url)));
    }

    void load(URL::URL const& url) { view->load_from_browser_ui(url); }

    void wait_for_title(StringView expected)
    {
        spin_until(expected, [&] { return title == expected; });
    }

    void wait_for_prompt(size_t count)
    {
        spin_until("the prompt for credentials"sv, [&] { return prompt_count == count; });
    }

    void wait_for_the_page_to_show_again()
    {
        spin_until("the end of the page cover"sv, [&] { return !page_cover_changes.is_empty() && !page_cover_changes.last(); });
    }

    // Fetches the URL from the page, whose title becomes the status of the response. A title that the page has
    // already gets " again" added.
    void fetch_and_show_the_status(URL::URL const& url, StringView options = "{}"sv)
    {
        view->run_javascript(MUST(String::formatted(R"js(
            fetch("{}", {}).then(response => {{
                const title = "status " + response.status;
                document.title = document.title === title ? title + " again" : title;
            }});
        )js",
            url, options)));
    }

    void load_an_image_and_show_the_outcome(URL::URL const& url)
    {
        view->run_javascript(MUST(String::formatted(R"js(
            (() => {{
                const show = outcome => (document.title = document.title === outcome ? outcome + " again" : outcome);
                const image = new Image();
                image.onload = () => show("image loaded");
                image.onerror = () => show("image failed");
                image.src = "{}";
            }})();
        )js",
            url)));
    }

    NonnullOwnPtr<WebView::HeadlessWebView> view;
    Utf16String title;
    size_t prompt_count { 0 };
    size_t cancelled_prompt_count { 0 };
    WebView::ViewImplementation::AuthenticationRequestId prompt_request_id { 0 };
    Optional<URL::URL> prompted_url;
    bool prompt_navigates_top_level_traversable { false };
    Vector<bool> page_cover_changes;
    Optional<URL::URL> url_when_the_page_showed_again;
    Optional<URL::URL> displayed_url_when_the_page_showed_again;
};

Core::AnonymousBuffer load_theme()
{
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    return MUST(Gfx::load_system_theme(theme_path.string()));
}

}

TEST_CASE(a_navigation_prompts_for_credentials_and_keeps_them)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationPrompt"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    EXPECT_EQ(test.prompted_url, server.url("/protected/page"sv));
    EXPECT(test.prompt_navigates_top_level_traversable);
    EXPECT_NE(test.title, "denied"sv);

    test.sign_in();
    test.wait_for_title("/protected/page"sv);

    auto unauthenticated_request_count = server.unauthenticated_request_count;
    test.load(server.url("/protected/deeper/page"sv));
    test.wait_for_title("/protected/deeper/page"sv);
    EXPECT_EQ(server.unauthenticated_request_count, unauthenticated_request_count);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_navigation_still_prompts_when_no_auth_listener_matches)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationUnobserved"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto path = TRY_OR_FAIL(FileSystem::real_path("../LibWeb/Extensions/auth-required"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(path));
    spin_until("onAuthRequired listener"sv, [&] { return extension->has_web_request_listeners("onAuthRequired"sv); });

    ProtectedServer server;
    TestView test { load_theme() };
    test.load(server.url("/protected/cancel"sv));
    test.wait_for_prompt(1);
    test.sign_in();
    test.wait_for_title("/protected/cancel"sv);
}

TEST_CASE(a_navigation_that_signs_in_may_be_redirected_to_a_page_of_an_extension)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationExtensionRedirect"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto extension_directory = ByteString::formatted("{}/extension", environment.directory());
    TRY_OR_FAIL(Core::Directory::create(extension_directory, Core::Directory::CreateDirectories::Yes));
    auto write_file = [&](StringView name, StringView contents) -> ErrorOr<void> {
        auto file = TRY(Core::File::open(ByteString::formatted("{}/{}", extension_directory, name), Core::File::OpenMode::Write));
        return file->write_until_depleted(contents.bytes());
    };
    TRY_OR_FAIL(write_file("manifest.json"sv, R"({ "manifest_version": 2, "name": "Test", "version": "1.0", "web_accessible_resources": ["page.html"] })"sv));
    TRY_OR_FAIL(write_file("page.html"sv, "<title>extension page</title>"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(extension_directory));
    auto location = ByteString::formatted("Location: {}\r\n", extension->base_url().complete_url("page.html"sv).release_value());

    Test::PageServer server { [&](StringView, StringView request_head) {
        if (!request_head.contains(AUTHORIZATION))
            return Test::PageResponse { .status = "401 Unauthorized"sv, .headers = CHALLENGE, .body = "<title>denied</title>"sv };
        return Test::PageResponse { .status = "302 Found"sv, .headers = location };
    } };
    TestView test { load_theme() };

    test.load(server.url("127.0.0.1"sv, "/protected/redirect"sv));
    test.wait_for_prompt(1);
    test.sign_in();
    test.wait_for_title("extension page"sv);
}

TEST_CASE(credentials_that_the_server_rejects_are_asked_for_again)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationRejected"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.sign_in("wrong"sv);
    test.wait_for_prompt(2);
    test.sign_in();
    test.wait_for_title("/protected/page"sv);
}

static Test::PageResponse respond_to_a_navigation_through_a_service_worker(StringView path, StringView request_head, StringView worker_script)
{
    if (path == "/worker.js"sv)
        return Test::PageResponse { .content_type = "text/javascript"sv, .body = worker_script };
    if (path == "/register"sv) {
        return Test::PageResponse {
            .body = R"html(<script>
                navigator.serviceWorker.register("/worker.js").then(() => navigator.serviceWorker.ready).then(() => {
                    document.title = "registered";
                });
            </script>)html"sv,
        };
    }
    if (!request_head.contains(AUTHORIZATION))
        return Test::PageResponse { .status = "401 Unauthorized"sv, .headers = CHALLENGE, .body = "<title>denied</title>"sv };
    return Test::PageResponse { .body = "<title>signed in</title>"sv };
}

TEST_CASE(a_navigation_does_not_send_credentials_that_replaced_those_of_its_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationReplaced"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.sign_in_and_replace_the_credentials(server.url("/protected/page"sv));
    test.wait_for_title("/protected/page"sv);
    EXPECT_EQ(server.request_count_without_credentials, 2u);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_navigation_on_a_new_connection_does_not_send_credentials_that_replaced_those_of_its_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationReplacedMisdirected"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    server.misdirects_the_next_request = true;
    test.sign_in_and_replace_the_credentials(server.url("/protected/page"sv));
    test.wait_for_title("/protected/page"sv);
    EXPECT_EQ(server.request_count_without_credentials, 3u);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_navigation_whose_fetch_does_not_send_stored_credentials_prompts_once)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationServiceWorker"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [&](StringView path, StringView request_head) {
        return respond_to_a_navigation_through_a_service_worker(path, request_head, R"js(
            addEventListener("fetch", event => {
                if (event.request.mode === "navigate")
                    event.respondWith(fetch(event.request.url, { headers: { Authorization: "Basic b3RoZXI6b3RoZXI=" } }));
            });
        )js"sv);
    } };
    TestView test { load_theme() };

    test.load(server.url("127.0.0.1"sv, "/register"sv));
    test.wait_for_title("registered"sv);

    test.load(server.url("127.0.0.1"sv, "/protected/page"sv));
    test.wait_for_prompt(1);
    test.sign_in();
    test.wait_for_title("denied"sv);

    // The credentials were never sent, so no later request sends them either.
    test.view->run_javascript(R"js(
        fetch("/protected/data", { keepalive: true }).then(response => {
            document.title = "status " + response.status;
        });
    )js"_string);
    test.wait_for_title("status 401"sv);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_navigation_whose_fetch_does_not_include_credentials_does_not_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationServiceWorkerOmit"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [&](StringView path, StringView request_head) {
        return respond_to_a_navigation_through_a_service_worker(path, request_head, R"js(
            addEventListener("fetch", event => {
                if (event.request.mode === "navigate")
                    event.respondWith(fetch(event.request.url, { credentials: "omit" }));
            });
        )js"sv);
    } };
    TestView test { load_theme() };

    test.load(server.url("127.0.0.1"sv, "/register"sv));
    test.wait_for_title("registered"sv);

    test.load(server.url("127.0.0.1"sv, "/protected/page"sv));
    test.wait_for_title("denied"sv);
    EXPECT_EQ(test.prompt_count, 0u);
}

TEST_CASE(a_navigation_that_signs_in_covers_the_page_until_its_document_is_there)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationCover"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    EXPECT(test.page_cover_changes.is_empty());

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    EXPECT_EQ(test.page_cover_changes, (Vector { true }));
    test.sign_in("wrong"sv);
    test.wait_for_prompt(2);
    EXPECT_EQ(test.page_cover_changes, (Vector { true }));
    test.sign_in();
    test.wait_for_the_page_to_show_again();
    EXPECT_EQ(test.page_cover_changes, (Vector { true, false }));
    EXPECT_EQ(test.url_when_the_page_showed_again, server.url("/protected/page"sv));
    test.wait_for_title("/protected/page"sv);
}

TEST_CASE(a_navigation_without_credentials_covers_the_page_until_the_response_is_there)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationCoverCancel"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.decline_to_sign_in();
    test.wait_for_the_page_to_show_again();
    EXPECT_EQ(test.page_cover_changes, (Vector { true, false }));
    EXPECT_EQ(test.url_when_the_page_showed_again, server.url("/protected/page"sv));
    test.wait_for_title("denied"sv);
}

TEST_CASE(a_navigation_that_asks_to_sign_in_shows_its_url)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationCoverURL"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);

    auto protected_url = server.server.url("localhost"sv, "/protected/page"sv);
    test.view->run_javascript(MUST(String::formatted("location.href = \"{}\";", protected_url)));
    test.wait_for_prompt(1);
    EXPECT_EQ(test.view->url(), server.url("/open"sv));
    EXPECT_EQ(test.view->displayed_url(), protected_url);

    test.sign_in("wrong"sv);
    test.wait_for_prompt(2);
    EXPECT_EQ(test.view->displayed_url(), protected_url);

    test.load(server.url("/open"sv));
    test.wait_for_the_page_to_show_again();
    EXPECT_EQ(test.displayed_url_when_the_page_showed_again, server.url("/open"sv));
}

TEST_CASE(a_navigation_that_ends_without_a_document_shows_the_page_again)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationCoverEnds"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);

    test.load(server.url("/protected/nothing"sv));
    test.wait_for_prompt(1);
    EXPECT_EQ(test.page_cover_changes, (Vector { true }));
    test.sign_in();
    test.wait_for_the_page_to_show_again();
    EXPECT_EQ(test.page_cover_changes, (Vector { true, false }));
    EXPECT_EQ(test.url_when_the_page_showed_again, server.url("/open"sv));
    EXPECT_EQ(test.displayed_url_when_the_page_showed_again, server.url("/open"sv));
    EXPECT_EQ(test.title, "open"sv);
}

TEST_CASE(another_navigation_shows_the_page_again_until_it_asks_to_sign_in_itself)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationCoverNavigateAway"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.load(server.url("/protected/other"sv));
    test.wait_for_prompt(2);
    EXPECT_EQ(test.page_cover_changes, (Vector { true, false, true }));
    test.sign_in();
    test.wait_for_title("/protected/other"sv);
    EXPECT_EQ(test.page_cover_changes, (Vector { true, false, true, false }));
}

TEST_CASE(a_navigation_without_credentials_shows_the_response)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationCancel"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.decline_to_sign_in();
    test.wait_for_title("denied"sv);

    test.view->on_request_authentication = nullptr;
    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.load(server.url("/protected/other"sv));
    test.wait_for_title("denied"sv);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(another_navigation_cancels_the_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationNavigateAway"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    EXPECT_EQ(test.cancelled_prompt_count, 1u);

    auto cancelled_request_id = test.prompt_request_id;
    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(2);
    EXPECT_NE(test.prompt_request_id, cancelled_request_id);
    test.view->authentication_closed(cancelled_request_id, WebView::AuthenticationStore::Credentials { "user"sv, "password"sv });
    test.decline_to_sign_in();
    test.wait_for_title("denied"sv);
    EXPECT(server.titles.is_empty());
}

TEST_CASE(a_navigation_of_an_iframe_prompts_in_its_tab)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationFrame"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.add_iframe(server.url("/protected/frame"sv));
    test.wait_for_prompt(1);
    EXPECT_EQ(test.prompted_url, server.url("/protected/frame"sv));
    EXPECT(!test.prompt_navigates_top_level_traversable);

    test.sign_in();
    test.wait_for_title("/protected/frame"sv);
    EXPECT(test.page_cover_changes.is_empty());
}

TEST_CASE(navigations_that_wait_for_the_same_credentials_prompt_once)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationShared"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.add_iframe(server.url("/protected/first"sv));
    test.wait_for_prompt(1);
    test.add_iframe(server.url("/protected/second"sv));
    spin_until("the challenge of the second iframe"sv, [&] { return server.unauthenticated_request_count == 2; });

    test.sign_in();
    test.wait_for_title("/protected/first /protected/second"sv);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_navigation_prompts_once_the_prompt_before_it_closes)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationTurns"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.add_iframe(server.url("/protected/first"sv));
    test.wait_for_prompt(1);
    test.add_iframe(server.url("/protected/second"sv));
    spin_until("the challenge of the second iframe"sv, [&] { return server.unauthenticated_request_count == 2; });
    EXPECT_EQ(test.prompt_count, 1u);

    test.decline_to_sign_in();
    test.wait_for_prompt(2);
    EXPECT_EQ(test.prompted_url, server.url("/protected/second"sv));
    test.sign_in();
    test.wait_for_title("denied /protected/second"sv);
}

TEST_CASE(a_fetch_of_a_page_prompts_for_credentials)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationFetch"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.fetch_and_show_the_status(server.url("/protected/data"sv));
    test.wait_for_prompt(1);
    EXPECT_EQ(test.prompted_url, server.url("/protected/data"sv));
    EXPECT(!test.prompt_navigates_top_level_traversable);

    test.sign_in("wrong"sv);
    test.wait_for_prompt(2);
    test.decline_to_sign_in();
    test.wait_for_title("status 401"sv);

    test.fetch_and_show_the_status(server.url("/protected/data"sv));
    test.wait_for_prompt(3);
    test.sign_in();
    test.wait_for_title("status 200"sv);

    test.fetch_and_show_the_status(server.url("/protected/other"sv));
    test.wait_for_title("status 200 again"sv);
    EXPECT_EQ(test.prompt_count, 3u);
    EXPECT(test.page_cover_changes.is_empty());
}

TEST_CASE(a_fetch_sends_the_credentials_of_a_realm_outside_their_directory)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationFetchRealm"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.fetch_and_show_the_status(server.url("/protected/deeper/data"sv));
    test.wait_for_prompt(1);
    test.sign_in();
    test.wait_for_title("status 200"sv);

    auto unauthenticated_request_count = server.unauthenticated_request_count;
    test.fetch_and_show_the_status(server.url("/protected/data"sv));
    test.wait_for_title("status 200 again"sv);
    EXPECT_EQ(server.unauthenticated_request_count, unauthenticated_request_count + 1);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_fetch_does_not_send_credentials_that_replaced_those_of_its_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationFetchReplaced"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.fetch_and_show_the_status(server.url("/protected/data"sv));
    test.wait_for_prompt(1);
    test.sign_in_and_replace_the_credentials(server.url("/protected/data"sv));
    test.wait_for_title("status 200"sv);
    EXPECT_EQ(server.request_count_without_credentials, 2u);
    EXPECT_EQ(test.prompt_count, 1u);
}

TEST_CASE(a_fetch_that_stops_closes_its_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationStop"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.fetch_and_show_the_status(server.url("/protected/data"sv));
    test.wait_for_prompt(1);

    test.load(server.url("/open?again"sv));
    spin_until("the prompt to close"sv, [&] { return test.cancelled_prompt_count == 1; });
}

TEST_CASE(a_fetch_that_may_outlive_its_page_does_not_prompt)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationKeepalive"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.fetch_and_show_the_status(server.url("/protected/data"sv), "{ keepalive: true }"sv);
    test.wait_for_title("status 401"sv);
    EXPECT_EQ(test.prompt_count, 0u);
}

TEST_CASE(a_view_closes_with_prompts_that_wait)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationClose"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    {
        TestView test { load_theme() };
        test.load(server.url("/open"sv));
        test.wait_for_title("open"sv);
        test.add_iframe(server.url("/protected/first"sv));
        test.wait_for_prompt(1);
        test.add_iframe(server.url("/protected/second"sv));
        spin_until("the challenge of the second iframe"sv, [&] { return server.unauthenticated_request_count == 2; });
        EXPECT_EQ(test.prompt_count, 1u);
    }
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
}

TEST_CASE(an_image_prompts_unless_it_is_of_another_origin_than_the_page)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationImage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.load_an_image_and_show_the_outcome(server.server.url("localhost"sv, "/protected/image"sv));
    test.wait_for_title("image failed"sv);
    EXPECT_EQ(test.prompt_count, 0u);

    test.load_an_image_and_show_the_outcome(server.url("/protected/image"sv));
    test.wait_for_prompt(1);
    test.decline_to_sign_in();
    test.wait_for_title("image failed again"sv);
}

TEST_CASE(an_object_and_an_embed_prompt_for_credentials)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationObject"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/open"sv));
    test.wait_for_title("open"sv);
    test.add_an_element_that_loads("object"sv, "data"sv, server.url("/protected/object"sv));
    test.wait_for_prompt(1);
    test.decline_to_sign_in();
    test.wait_for_title("object failed"sv);

    test.add_an_element_that_loads("embed"sv, "src"sv, server.url("/protected/embed"sv));
    test.wait_for_prompt(2);
    test.sign_in();
    spin_until("the document of the embed element"sv, [&] { return server.titles.contains_slow("<title>/protected/embed</title>"sv); });

    test.add_an_element_that_loads("object"sv, "data"sv, server.url("/protected/object"sv));
    test.wait_for_title("object loaded"sv);
    EXPECT_EQ(test.prompt_count, 2u);
}

TEST_CASE(a_private_session_has_credentials_of_its_own)
{
    Test::HeadlessTestEnvironment environment { "TestHTTPAuthenticationPrivate"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    ProtectedServer server;
    TestView test { load_theme() };

    test.load(server.url("/protected/page"sv));
    test.wait_for_prompt(1);
    test.sign_in();
    test.wait_for_title("/protected/page"sv);

    TestView private_test { load_theme(), WebView::IsPrivate::Yes };
    private_test.load(server.url("/protected/page"sv));
    private_test.wait_for_prompt(1);
}
