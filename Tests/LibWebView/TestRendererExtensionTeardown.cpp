/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibIPC/ThreadSafeMessagePoster.h>
#include <LibTest/TestCase.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

using Id = Web::HTML::CrossProcessId;

WebContentClientStub& stub_of(WebView::WebContentPage& page)
{
    return static_cast<WebContentClientStub&>(page.client());
}

Id fresh_id(WebView::WebContentPage& page)
{
    return Test::next_renderer_allocated_id(page.client());
}

struct ChildFrame {
    Id frame_id;
    Id document_id;
};

ChildFrame report_child_frame(WebView::HeadlessWebView& view)
{
    auto& page = view.page();
    auto& traversable = view.traversable();
    Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry;
    initial_history_entry.url = URL::about_blank();
    initial_history_entry.document_state.id = fresh_id(page);
    initial_history_entry.directive_state_id = fresh_id(page);
    ChildFrame frame { fresh_id(page), fresh_id(page) };
    stub_of(page).did_create_child_frame(page.id(), traversable.id(), traversable.active_document().id(), frame.frame_id, {}, {}, move(initial_history_entry), frame.document_id, fresh_id(page));
    VERIFY(page.client().is_open() && traversable.find(frame.frame_id).has_value());
    return frame;
}

}

TEST_CASE(extension_teardown_is_scoped_to_the_hosting_page)
{
    Test::HeadlessTestEnvironment environment { "TestRendererExtensionTeardown"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto extension_directory = ByteString::formatted("{}/extension", environment.directory());
    TRY_OR_FAIL(Core::Directory::create(extension_directory, Core::Directory::CreateDirectories::Yes));
    auto write_file = [&](StringView name, StringView contents) -> ErrorOr<void> {
        auto file = TRY(Core::File::open(ByteString::formatted("{}/{}", extension_directory, name), Core::File::OpenMode::Write));
        return file->write_until_depleted(contents.bytes());
    };
    TRY_OR_FAIL(write_file("manifest.json"sv, R"({ "manifest_version": 2, "name": "Test", "version": "1.0" })"sv));
    TRY_OR_FAIL(write_file("page.html"sv, R"(<script src="page.js"></script>)"sv));
    TRY_OR_FAIL(write_file("page.js"sv, R"js(
        browser.runtime.onConnect.addListener(port => {
            document.title = "connected";
            port.onDisconnect.addListener(() => (document.title = "disconnected"));
        });
        document.title = "ready";
    )js"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(extension_directory));

    auto extension_view = Test::create_view();
    Utf16String title;
    extension_view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    extension_view->load_from_browser_ui(extension->base_url().complete_url("page.html"sv).release_value());
    VERIFY(Test::spin_until([&] { return title == "ready"sv; }));
    auto& extension_page = extension_view->page();

    // Admission keeps a renderer from giving its documents the IDs of another page's documents, so the port is opened
    // here for a document of the extension's page with the ID of a document of another page.
    auto other_view = Test::create_view();
    auto frame = report_child_frame(*other_view);
    auto sender_json = MUST(String::formatted(R"({{"id":"{}"}})", extension->id()));
    auto transport = MUST(IPC::Transport::create_paired());
    auto poster = IPC::ThreadSafeMessagePoster::create(*transport.local);
    poster->detach_from_transport();
    Messages::WebContentClient::DidSendExtensionApiRequest request { extension_page.id(), frame.document_id, {}, "runtime"_string, "connect"_string, "[]"_string };
    request.set_reply_poster(move(poster));
    WebView::ExtensionAPIReply reply { request, Messages::WebContentClient::DidSendExtensionApiRequestResponse::static_encode };
    WebView::ExtensionPorts::connect(*extension, { extension_page, frame.document_id, {} }, sender_json, reply, "\"port\""_string);
    VERIFY(Test::spin_until([&] { return title == "connected"sv; }));

    stub_of(other_view->page()).did_destroy_child_frame(other_view->page().id(), frame.frame_id, {});
    VERIFY(!other_view->traversable().find(frame.frame_id).has_value());

    // The extension's page hears of a disconnection before it runs what comes after it.
    extension_view->run_javascript("document.title = document.title === 'connected' ? 'still connected' : 'torn down'"_string);
    EXPECT(Test::spin_until([&] { return title == "still connected"sv || title == "torn down"sv; }));
    EXPECT_EQ(title, "still connected"sv);

    WebView::ExtensionPorts::document_did_go_away(extension_page, frame.document_id);
    EXPECT(Test::spin_until([&] { return title == "disconnected"sv; }));
}

TEST_CASE(extension_messages_require_the_sending_world_in_the_hosted_document)
{
    Test::HeadlessTestEnvironment environment { "TestRendererExtensionTeardown"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto directory = ByteString::formatted("{}/extension", environment.directory());
    TRY_OR_FAIL(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    auto manifest = TRY_OR_FAIL(Core::File::open(ByteString::formatted("{}/manifest.json", directory), Core::File::OpenMode::Write));
    TRY_OR_FAIL(manifest->write_until_depleted(R"({
        "manifest_version": 3, "name": "Test", "version": "1.0",
        "permissions": ["storage"], "optional_permissions": ["userScripts"]
    })"sv.bytes()));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));
    constexpr auto permissions = R"({"permissions":["userScripts"],"origins":[]})"sv;
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, permissions, true));
    auto view = Test::create_view();
    auto other = Test::create_view();
    auto& page = view->page();
    auto& document = view->traversable().active_document();

    auto request_error = [&](WebView::WebContentPage& host, Optional<String> context, String api = "runtime"_string, String method = "connect"_string, String arguments = "[null,null]"_string) {
        auto transport = MUST(IPC::Transport::create_paired());
        auto peer = MUST(transport.remote_handle.create_transport());
        auto request = make<Messages::WebContentClient::DidSendExtensionApiRequest>(host.id(), document.id(), move(context), move(api), move(method), move(arguments));
        request->set_request_id(1);
        request->set_reply_poster(IPC::ThreadSafeMessagePoster::create(*transport.local));
        VERIFY(!MUST(stub_of(host).handle(move(request))));
        Optional<String> error;
        bool received = false;
        VERIFY(Test::spin_until([&] {
            peer->read_as_many_messages_as_possible_without_blocking([&](IPC::Transport::Message&& message) {
                auto reply = MUST(WebContentClientEndpoint::decode_message(message.bytes.bytes(), message.attachments));
                error = static_cast<Messages::WebContentClient::DidSendExtensionApiRequestResponse&>(*reply).error();
                received = true;
            });
            return received;
        }));
        return error;
    };

    auto user = extension->user_script_context_id();
    auto content = extension->uuid();
    auto serial = extension->user_script_serial();
    VERIFY(serial);
    HashTable<u64> scripts;
    document.did_get_content_scripts(scripts);
    EXPECT(request_error(page, user).has_value());
    EXPECT(request_error(page, content).has_value());
    scripts.set(extension->load_serial());
    document.did_get_content_scripts(scripts);
    EXPECT(!request_error(page, content).has_value());
    EXPECT(request_error(page, user).has_value());
    scripts.clear();
    scripts.set(serial);
    document.did_get_content_scripts(scripts);
    EXPECT(!request_error(page, user).has_value());
    EXPECT(request_error(page, content).has_value());
    EXPECT(request_error(page, {}).has_value());
    EXPECT(request_error(other->page(), user).has_value());
    EXPECT(request_error(page, user, "storage.local"_string, "get"_string, "[]"_string).has_value());
    EXPECT(request_error(page, user, "userScripts"_string, "getScripts"_string, "[]"_string).has_value());
    scripts.set(extension->load_serial());
    document.did_get_content_scripts(scripts);
    EXPECT(!request_error(page, content).has_value());
    EXPECT(!request_error(page, user).has_value());
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, permissions, false));
    EXPECT(request_error(page, user).has_value());
    EXPECT(!request_error(page, content).has_value());
    TRY_OR_FAIL(app->extension_registry().change_granted_permissions(*extension, permissions, true));
    EXPECT(request_error(page, user).has_value());
}

TEST_CASE(page_held_for_an_extension_goes_on_if_its_history_step_ends_early)
{
    Test::HeadlessTestEnvironment environment { "TestRendererExtensionTeardown"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto directory = ByteString::formatted("{}/extension", environment.directory());
    TRY_OR_FAIL(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    auto write_file = [&](StringView name, StringView contents) -> ErrorOr<void> {
        auto file = TRY(Core::File::open(ByteString::formatted("{}/{}", directory, name), Core::File::OpenMode::Write));
        return file->write_until_depleted(contents.bytes());
    };
    TRY_OR_FAIL(write_file("manifest.json"sv, R"({
        "manifest_version": 2, "name": "Test", "version": "1.0",
        "permissions": ["tabs", "webNavigation", "<all_urls>"]
    })"sv));
    TRY_OR_FAIL(write_file("page.html"sv, R"(<script src="page.js"></script>)"sv));
    TRY_OR_FAIL(write_file("page.js"sv, R"js(
        browser.webNavigation.onCommitted.addListener(() => {});
        browser.tabs.query({}).then(() => (document.title = "listening"));
    )js"sv));
    auto extension = TRY_OR_FAIL(app->load_extension(directory));
    auto extension_view = Test::create_view();
    Utf16String title;
    extension_view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    extension_view->load_from_browser_ui(extension->base_url().complete_url("page.html"sv).release_value());
    VERIFY(Test::spin_until([&] { return title == "listening"sv; }));

    Test::PageServer server { [](StringView path) {
        return Test::PageResponse { .body = path == "/next"sv ? "<script>console.log('next page runs');</script>"sv : R"(<script>
            addEventListener("unload", () => {
                console.log("unloading");
                const end = performance.now() + 1000;
                while (performance.now() < end) {}
            });
        </script>)"sv };
    } };
    auto view = Test::create_view();
    bool page_is_unloading = false;
    bool next_page_runs = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (!log || log->arguments.is_empty() || !log->arguments[0].is_string())
            return;
        page_is_unloading |= log->arguments[0].as_string() == "unloading"sv;
        next_page_runs |= log->arguments[0].as_string() == "next page runs"sv;
    };
    bool page_has_loaded = false;
    auto url = server.url("localhost"sv, "/"sv);
    view->on_load_finish = [&](URL::URL const& loaded_url) { page_has_loaded |= loaded_url == url; };
    view->load_from_browser_ui(url);
    VERIFY(Test::spin_until([&] { return page_has_loaded; }));
    view->start_sending_console_output(true, false);

    // The page has the last part of the step, and has yet to answer it.
    view->load_from_browser_ui(server.url("localhost"sv, "/next"sv));
    VERIFY(Test::spin_until([&] { return page_is_unloading; }));
    view->traversable().abandon_history_operations();
    EXPECT(!view->traversable().has_pending_history_steps());
    EXPECT(Test::spin_until([&] { return next_page_runs; }));
    view->on_console_message = nullptr;
}
