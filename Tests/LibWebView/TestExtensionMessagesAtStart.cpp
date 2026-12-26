/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>

namespace {

// An extension whose background page adds its listeners, and then waits for a style sheet that the server holds back, so
// that its start doesn't end. A page of the extension shows the answers to what it sends as its title.
struct BlockedStart {
    BlockedStart()
    {
        auto directory = ByteString::formatted("{}/extension", environment.directory());
        MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
        auto write_file = [&](StringView name, StringView contents) {
            auto file = MUST(Core::File::open(ByteString::formatted("{}/{}", directory, name), Core::File::OpenMode::Write));
            MUST(file->write_until_depleted(contents.bytes()));
        };
        write_file("manifest.json"sv, R"({ "manifest_version": 2, "name": "Test", "version": "1.0", "permissions": ["webRequest", "webRequestBlocking", "<all_urls>"], "background": { "page": "background.html" }, "content_scripts": [{ "matches": ["http://127.0.0.1/*"], "js": ["content.js"] }] })"sv);
        write_file("background.html"sv, ByteString::formatted(R"(<!DOCTYPE html><script src="listen.js" data-listening="{}"></script><link rel="stylesheet" href="{}"><script src="end.js"></script>)", server.url("127.0.0.1"sv, "/listening"sv), server.url("127.0.0.1"sv, "/style.css"sv)));
        write_file("listen.js"sv, R"js(
            browser.runtime.onMessage.addListener(async message => `answer to ${message.slice(0, 10)}`);
            browser.runtime.onConnect.addListener(port => port.postMessage(`answer to ${port.name}`));
            browser.webRequest.onBeforeRequest.addListener(() => ({ cancel: true }), { urls: ["*://*/blocked"] }, ["blocking"]);
            fetch(document.currentScript.dataset.listening);
        )js"sv);
        write_file("end.js"sv, ""sv);
        write_file("page.html"sv, R"(<!DOCTYPE html><script src="page.js"></script>)"sv);
        write_file("page.js"sv, R"js(
            window.send = message => browser.runtime.sendMessage(message).then(
                answer => (document.title = answer),
                error => (document.title = error.message)
            );
            window.connect = name => browser.runtime.connect({ name }).onMessage.addListener(
                answer => (document.title = answer)
            );
            document.title = "ready";
        )js"sv);
        write_file("many.html"sv, R"(<!DOCTYPE html><script src="many.js"></script>)"sv);
        write_file("many.js"sv, R"js(
            for (let i = 0; i < 1024; ++i)
                browser.runtime.sendMessage("x");
            browser.runtime.getPlatformInfo().then(() => parent.postMessage("sent"));
        )js"sv);
        write_file("content.js"sv, R"js(
            browser.runtime.connect().onDisconnect.addListener(port => (document.title = port.error.message));
        )js"sv);
        extension = MUST(app->load_extension(directory));
        open_page();
    }

    void open_page()
    {
        title = {};
        view = Test::create_view();
        view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
        view->load_from_browser_ui(extension->base_url().complete_url("page.html"sv).release_value());
        VERIFY(Test::spin_until([&] { return title == "ready"sv && is_listening && style_sheet_requested; }));
    }

    // Lets the start end, and then starts the extension again as when the browser starts, so that the requests that its
    // blocking listener matches wait for this start.
    void finish_and_start_again()
    {
        auto is_loaded = false;
        extension->background_page()->when_loaded_for_testing([&](auto error) { is_loaded = !error.has_value(); });
        server.send_held_responses();
        VERIFY(Test::spin_until([&] { return is_loaded; }));
        view = nullptr;
        is_listening = false;
        style_sheet_requested = false;
        auto id = extension->id();
        MUST(app->restart_extension_as_at_browser_start_for_testing(id));
        extension = WebView::Application::extension_registry().find_by_id(id);
        VERIFY(holds_requests());
        MUST(app->start_extension_background_page_for_testing(id));
        open_page();
    }

    bool holds_requests() const
    {
        return extension->web_request_holds_at_start("onBeforeRequest"sv, server.url("127.0.0.1"sv, "/blocked"sv), "xmlhttprequest"sv, WebView::IsPrivate::No);
    }

    void while_process_is_stopped(Function<void()> steps)
    {
        auto pid = view->page().client().pid();
        VERIFY(pid > 0);
        MUST(Core::System::kill(pid, SIGSTOP));
        steps();
        MUST(Core::System::kill(pid, SIGCONT));
    }

    static void check_responsiveness()
    {
        WebView::ResponsivenessWatch::check();
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    }

    void miss_responsiveness_checks()
    {
        while_process_is_stopped([] {
            check_responsiveness();
            check_responsiveness();
        });
    }

    void run(StringView script)
    {
        view->run_javascript(MUST(String::from_utf8(script)));
    }

    Test::HeadlessTestEnvironment environment { "TestExtensionMessagesAtStart"sv };
    static NonnullOwnPtr<Test::HeadlessApplication> create_application(Test::HeadlessTestEnvironment& environment)
    {
        return MUST(environment.create_application());
    }

    // How many messages and ports wait for the background page.
    size_t waiting_count() const
    {
        size_t count = 0;
        WebView::WebContentPage::for_each_extension_message_waiting_for_background_page(extension->uuid(), [&](auto...) { ++count; });
        WebView::ExtensionPorts::for_each_port_waiting_for_background_page(extension->uuid(), [&](auto...) { ++count; });
        return count;
    }

    NonnullOwnPtr<Test::HeadlessApplication> app { create_application(environment) };
    // NB: The preload scanner may request the style sheet before the page adds its listeners.
    bool is_listening { false };
    bool style_sheet_requested { false };
    Test::PageServer server { [this](StringView path) {
        if (path == "/listening"sv)
            is_listening = true;
        if (path != "/style.css"sv)
            return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
        style_sheet_requested = true;
        return Test::PageResponse { .content_type = "text/css"sv, .hold = true };
    } };
    RefPtr<WebView::Extension> extension;
    Utf16String title;
    OwnPtr<WebView::HeadlessWebView> view;
};

}

TEST_CASE(messages_wait_no_longer_once_a_start_did_not_respond)
{
    BlockedStart start;
    start.run("send('message 1'); browser.runtime.getPlatformInfo().then(() => (document.title = 'sent'))"sv);
    EXPECT(Test::spin_until([&] { return start.title == "sent"sv; }));

    start.miss_responsiveness_checks();
    EXPECT(Test::spin_until([&] { return start.title == "answer to message 1"sv; }));

    start.run("send('message 2')"sv);
    EXPECT(Test::spin_until([&] { return start.title == "answer to message 2"sv; }));
    start.run("connect('port')"sv);
    EXPECT(Test::spin_until([&] { return start.title == "answer to port"sv; }));
}

TEST_CASE(waiting_messages_do_not_end_the_wait_of_requests)
{
    BlockedStart start;
    start.finish_and_start_again();
    start.run("send('message 1'); browser.runtime.getPlatformInfo().then(() => (document.title = 'sent'))"sv);
    EXPECT(Test::spin_until([&] { return start.title == "sent"sv; }));

    start.miss_responsiveness_checks();
    EXPECT(Test::spin_until([&] { return start.title == "answer to message 1"sv; }));
    EXPECT(start.holds_requests());

    auto view = Test::create_view();
    view->load_from_browser_ui(start.server.url("127.0.0.1"sv, "/blocked"sv));
    EXPECT(Test::spin_until([&] { return WebView::ExtensionWebRequests::is_holding_request_for(*start.extension); }));
    start.miss_responsiveness_checks();
    EXPECT(!start.holds_requests());
}

TEST_CASE(checks_that_a_start_missed_before_a_request_came_do_not_count_for_the_request)
{
    for (auto messages_go_on_first : { false, true }) {
        BlockedStart start;
        start.finish_and_start_again();
        start.run("send('message 1'); browser.runtime.getPlatformInfo().then(() => (document.title = 'sent'))"sv);
        EXPECT(Test::spin_until([&] { return start.title == "sent"sv; }));

        auto view = Test::create_view();
        start.while_process_is_stopped([&] {
            start.check_responsiveness();
            if (messages_go_on_first)
                start.check_responsiveness();
            EXPECT_EQ(start.waiting_count(), messages_go_on_first ? 0u : 1u);

            view->load_from_browser_ui(start.server.url("127.0.0.1"sv, "/blocked"sv));
            EXPECT(Test::spin_until([&] { return WebView::ExtensionWebRequests::is_holding_request_for(*start.extension); }));
            start.check_responsiveness();
            EXPECT_EQ(start.waiting_count(), 0u);
            EXPECT(start.holds_requests());

            start.check_responsiveness();
            EXPECT(!start.holds_requests());
        });
    }
}

TEST_CASE(canceled_request_does_not_end_the_wait_of_later_ones)
{
    BlockedStart start;
    start.finish_and_start_again();
    OwnPtr<WebView::HeadlessWebView> view = Test::create_view();
    view->load_from_browser_ui(start.server.url("127.0.0.1"sv, "/blocked"sv));
    EXPECT(Test::spin_until([&] { return WebView::ExtensionWebRequests::is_holding_request_for(*start.extension); }));
    view = nullptr;
    EXPECT(Test::spin_until([&] { return !WebView::ExtensionWebRequests::is_holding_request_for(*start.extension); }));

    start.miss_responsiveness_checks();
    EXPECT(start.holds_requests());
}

TEST_CASE(messages_of_the_background_page_itself_do_not_wait)
{
    BlockedStart start;
    start.run(R"(
        browser.runtime.onMessage.addListener(async message => `page got ${message}`);
        browser.runtime.onConnect.addListener(port => port.postMessage(`page got ${port.name}`));
        const { runtime } = browser.extension.getBackgroundPage().browser;
        runtime.sendMessage("message").then(answer => {
            document.title = answer;
            runtime.connect({ name: "port" }).onMessage.addListener(answer => (document.title = answer));
        });
    )"sv);
    EXPECT(Test::spin_until([&] { return start.title == "page got port"sv; }));
    EXPECT_EQ(start.waiting_count(), 0u);
}

TEST_CASE(message_of_a_frame_in_the_background_page_waits)
{
    BlockedStart start;
    start.run(R"(
        const background = browser.extension.getBackgroundPage().document;
        const frame = background.createElement("iframe");
        frame.src = "page.html";
        frame.onload = () => frame.contentWindow.browser.runtime.sendMessage("from frame").then(
            answer => (document.title = answer)
        );
        background.documentElement.append(frame);
    )"sv);
    EXPECT(Test::spin_until([&] { return start.waiting_count() == 1; }));

    start.server.send_held_responses();
    EXPECT(Test::spin_until([&] { return start.title == "answer to from frame"sv; }));
}

TEST_CASE(message_of_a_closed_page_is_delivered)
{
    BlockedStart start;
    start.run("browser.runtime.onMessage.addListener(message => void (document.title = `got ${message}`))"sv);
    OwnPtr<WebView::HeadlessWebView> sender = Test::create_view();
    Utf16String sender_title;
    sender->on_title_change = [&](Utf16String const& new_title) { sender_title = new_title; };
    sender->load_from_browser_ui(start.extension->base_url().complete_url("page.html"sv).release_value());
    EXPECT(Test::spin_until([&] { return sender_title == "ready"sv; }));
    sender->run_javascript("send('message')"_string);
    EXPECT(Test::spin_until([&] { return start.waiting_count() == 1; }));
    sender = nullptr;
    EXPECT_EQ(start.waiting_count(), 1u);

    start.server.send_held_responses();
    EXPECT(Test::spin_until([&] { return start.title == "got message"sv; }));
}

TEST_CASE(waiting_messages_of_a_removed_frame_make_no_way_for_later_ones)
{
    BlockedStart start;
    start.run(R"(
        document.title = "";
        const frame = document.createElement("iframe");
        frame.src = "many.html";
        window.onmessage = () => {
            frame.contentWindow.onunload = () => setTimeout(() => send("last"));
            frame.remove();
        };
        document.body.append(frame);
    )"sv);
    EXPECT(Test::spin_until([&] { return start.title == "Too many messages are waiting for an answer"sv; }));
    EXPECT_EQ(start.waiting_count(), 1024u);

    start.server.send_held_responses();
    EXPECT(Test::spin_until([&] { return start.waiting_count() == 0; }));
    start.run("send('later')"sv);
    EXPECT(Test::spin_until([&] { return start.title == "answer to later"sv; }));
}

TEST_CASE(waiting_messages_have_a_size_limit)
{
    BlockedStart start;
    start.run("for (let i = 0; i < 10; ++i) send('x'.repeat(8 * 1024 * 1024))"sv);
    EXPECT(Test::spin_until([&] { return start.title == "The messages that wait for the background page to start are too large"sv; }));

    start.server.send_held_responses();
    EXPECT(Test::spin_until([&] { return start.title == "answer to xxxxxxxxxx"sv; }));
}

TEST_CASE(waiting_ports_that_close_make_room_for_messages)
{
    BlockedStart start;
    start.run(R"(
        const frame = document.createElement("iframe");
        frame.src = "page.html";
        frame.onload = () => {
            for (let i = 0; i < 40; ++i)
                frame.contentWindow.connect("x".repeat(60 * 1024));
        };
        document.body.append(frame);
    )"sv);
    EXPECT(Test::spin_until([&] { return start.waiting_count() == 40; }));
    start.run("frame.remove()"sv);
    EXPECT(Test::spin_until([&] { return start.waiting_count() == 0; }));

    // Encoded, these take up almost all of the 64 MiB, so they fit only if the closed ports no longer count.
    start.run("for (let i = 0; i < 5; ++i) send('x'.repeat(9.5 * 1024 * 1024))"sv);
    EXPECT(Test::spin_until([&] { return start.waiting_count() == 5; }));
    start.server.send_held_responses();
    EXPECT(Test::spin_until([&] { return start.title == "answer to xxxxxxxxxx"sv; }));
}

TEST_CASE(port_of_a_document_whose_navigation_is_canceled_waits_no_longer)
{
    BlockedStart start;
    auto view = Test::create_view();
    auto& page = view->page();
    auto& traversable = view->traversable();

    auto document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1'000'000 }).document;
    document->set_host(page);
    HashTable<u64> extensions_with_content_scripts;
    extensions_with_content_scripts.set(start.extension->load_serial());
    document->did_get_content_scripts(move(extensions_with_content_scripts));
    auto document_state = WebView::CanonicalDocumentState::create({});
    auto navigation_id = Utf16String::from_utf8("navigation"sv);
    traversable.set_ongoing_navigation({
        .url = URL::about_blank(),
        .navigation_id = navigation_id,
        .state = WebView::CanonicalNavigation::EvaluatingJavaScriptURL { { .document_id = document->id(), .target_snapshot_params = {} } },
        .history_entry = WebView::CanonicalSessionHistoryEntry::create(document_state),
    });
    traversable.populate_document(document_state, document);

    auto send = [&](String function_name, String arguments_json) {
        auto request = make<Messages::WebContentClient::DidSendExtensionApiRequest>(page.id(), document->id(), start.extension->uuid(), "runtime"_string, move(function_name), move(arguments_json));
        VERIFY(!MUST(static_cast<WebContentClientStub&>(page.client()).handle(move(request))));
    };
    send("connect"_string, "[null,null]"_string);
    EXPECT_EQ(start.waiting_count(), 1u);

    traversable.did_cancel_navigation(navigation_id);
    EXPECT(!document_state->populated_document);
    EXPECT_EQ(start.waiting_count(), 0u);
}

TEST_CASE(waiting_port_closes_once_its_scripts_are_revoked)
{
    BlockedStart start;
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(start.server.url("127.0.0.1"sv, "/page.html"sv));
    VERIFY(Test::spin_until([&] { return start.waiting_count() == 1; }));

    // NB: A user script can't reach its page any more once it's revoked. So, a content script takes its place here.
    WebView::ExtensionPorts::user_scripts_revoked(start.extension->uuid());
    EXPECT_EQ(start.waiting_count(), 0u);
    EXPECT(Test::spin_until([&] { return title == "The API of these scripts stopped working"sv; }));
}
