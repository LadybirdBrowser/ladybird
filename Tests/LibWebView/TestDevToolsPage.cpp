/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <LibCore/System.h>
#include <LibDevTools/DevToolsServer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/InternalURLs.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>
#include <signal.h>

namespace {

using WebView::DevToolsDetachReason;
using WebView::TakeOver;

// The view that the UI docks beside a tab, which it makes for the tab.
class DevToolsView final : public WebView::HeadlessWebView {
public:
    static NonnullOwnPtr<DevToolsView> create(WebView::ViewImplementation& owner, WebView::IsPrivate is_private = WebView::IsPrivate::No)
    {
        auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
        auto view = adopt_own(*new DevToolsView(MUST(Gfx::load_system_theme(theme_path.string())), owner, is_private));
        MUST(view->initialize_tab(Web::HTML::VisibilityState::Visible));
        return view;
    }

private:
    DevToolsView(Core::AnonymousBuffer theme, WebView::ViewImplementation& owner, WebView::IsPrivate is_private)
        : HeadlessWebView(move(theme), { 800, 600 }, is_private)
    {
        set_owner_view(owner);
    }
};

// What the UI does with the browser's pages that it answers, and what it hears of them.
class UI {
public:
    UI()
    {
        WebView::ApplicationWebUI::set_callbacks({
            .on_open = [this](u64 id, u64 view_id, String const& host, WebView::IsPrivate) {
                if (host == "devtools"sv)
                    m_web_ui_by_view.set(view_id, id); },
            .on_message = [this](u64 id, String name, JsonValue data) { m_messages.append({ id, move(name), move(data) }); },
            .on_close = [this](u64 id) { m_web_ui_by_view.remove_all_matching([&](auto, u64 other) { return other == id; }); },
            .on_devtools_detached = [this](u64 id, DevToolsDetachReason reason) { m_detached.append({ id, reason }); },
            .on_bring_devtools_to_front = [this](u64 id) { m_brought_to_front.append(id); },
        });
    }

    ~UI() { WebView::ApplicationWebUI::set_callbacks({}); }

    WebView::ApplicationWebUI& open_developer_tools(WebView::ViewImplementation& view)
    {
        view.load_from_browser_ui(URL::about_devtools());
        // NB: The page finishes loading once its modules ran, so it hears of everything from here on.
        VERIFY(Test::spin_until([&] { return m_web_ui_by_view.contains(view.view_id()) && !view.is_loading(); }));
        return *WebView::ApplicationWebUI::find(*m_web_ui_by_view.get(view.view_id()));
    }

    // Runs the script in the page, and gives what it sends with the name.
    Optional<JsonValue> message_after(WebView::ViewImplementation& view, StringView script, StringView name)
    {
        m_messages.clear();
        view.run_javascript(MUST(String::from_utf8(script)));
        return wait_for_message(view, name);
    }

    Optional<JsonValue> wait_for_message(WebView::ViewImplementation& view, StringView name)
    {
        auto id = m_web_ui_by_view.get(view.view_id());
        Optional<JsonValue> data;
        Test::spin_until([&] {
            for (auto const& message : m_messages) {
                if (message.web_ui_id == id && message.name == name)
                    data = message.data;
            }
            return data.has_value();
        });
        return data;
    }

    bool was_detached(u64 view_id, DevToolsDetachReason reason)
    {
        auto id = m_web_ui_by_view.get(view_id);
        return Test::spin_until([&] {
            return any_of(m_detached, [&](auto const& detached) { return detached.web_ui_id == id && detached.reason == reason; });
        });
    }

    bool was_brought_to_front(u64 view_id) const
    {
        auto id = m_web_ui_by_view.get(view_id);
        return id.has_value() && m_brought_to_front.contains_slow(*id);
    }

private:
    struct Message {
        u64 web_ui_id { 0 };
        String name;
        JsonValue data;
    };
    struct Detached {
        u64 web_ui_id { 0 };
        DevToolsDetachReason reason { DevToolsDetachReason::TabClosed };
    };

    HashMap<u64, u64> m_web_ui_by_view;
    Vector<Message> m_messages;
    Vector<Detached> m_detached;
    Vector<u64> m_brought_to_front;
};

// Sends "shown" once the page shows the text.
ByteString script_that_waits_for_text(StringView text)
{
    return ByteString::formatted(R"~~~(
        {{
            const check = () => {{
                if (!document.body.textContent.includes("{}")) return;
                observer.disconnect();
                ladybird.sendMessage("shown");
            }};
            const observer = new MutationObserver(check);
            observer.observe(document.body, {{ subtree: true, childList: true, characterData: true }});
            check();
        }}
    )~~~",
        text);
}

void load(WebView::ViewImplementation& view, URL::URL const& url)
{
    view.load_from_browser_ui(url);
    EXPECT(Test::spin_until([&] { return view.url() == url && view.title() == "ready"sv && !view.is_loading(); }));
}

void press(WebView::ViewImplementation& view, Web::UIEvents::MouseButton button)
{
    auto send = [&](Web::MouseEvent::Type type, Web::UIEvents::MouseButton buttons) {
        view.enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = { 10, 10 },
            .screen_position = { 10, 10 },
            .button = button,
            .buttons = buttons,
            .click_count = 1,
            .browser_data = nullptr,
        });
    };
    send(Web::MouseEvent::Type::MouseDown, button);
    send(Web::MouseEvent::Type::MouseUp, Web::UIEvents::MouseButton::None);
}

}

TEST_CASE(only_developer_tools_of_a_tab_get_a_session)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    UI ui;
    auto& server = app->devtools_server();
    auto tab = Test::create_view();

    auto expect_refusal = [&](WebView::ViewImplementation& view) {
        auto& web_ui = ui.open_developer_tools(view);
        EXPECT(!web_ui.attach_devtools(TakeOver::No));
        EXPECT(!web_ui.attach_devtools(TakeOver::Yes));
        // NB: A packet of a page without a session goes nowhere. The answer to the message after it shows that the packet
        //     had arrived.
        EXPECT(ui.message_after(view, R"~~~(
            ladybird.sendMessage("packet", JSON.stringify({ to: "root", type: "getTab" }));
            ladybird.sendMessage("sent");
        )~~~"sv,
                     "sent"sv)
                .has_value());
        EXPECT(!server.session_inspecting(tab->view_id()).has_value());
    };

    // A tab that shows the page, as another page of the browser can make it do.
    auto other_tab = Test::create_view();
    expect_refusal(*other_tab);

    // Tools of tools, which are no tab.
    auto tools = DevToolsView::create(*tab);
    auto tools_of_tools = DevToolsView::create(*tools);
    expect_refusal(*tools_of_tools);

    // A private view never reaches a tab of the ordinary session.
    auto private_tools = DevToolsView::create(*tab, WebView::IsPrivate::Yes);
    expect_refusal(*private_tools);

    // Another page of the browser in a view that the tab owns.
    WebView::WebUI::add_application_page("version"_string, "Version"_string);
    auto not_tools = DevToolsView::create(*tab);
    not_tools->load_from_browser_ui(URL::about_version());
    EXPECT(Test::spin_until([&] { return not_tools->url() == URL::about_version() && !not_tools->is_loading() && not_tools->page().web_ui(); }));
    EXPECT(!static_cast<WebView::ApplicationWebUI&>(*not_tools->page().web_ui()).attach_devtools(TakeOver::Yes));

    // A page that is gone.
    auto& web_ui = ui.open_developer_tools(*tools);
    EXPECT(web_ui.attach_devtools(TakeOver::No));
    NonnullRefPtr kept_web_ui = web_ui;
    tools->load_from_browser_ui(URL::about_licenses());
    EXPECT(Test::spin_until([&] { return tools->url() == URL::about_licenses() && !tools->is_loading(); }));
    EXPECT(!kept_web_ui->attach_devtools(TakeOver::Yes));

    EXPECT(!WebView::ApplicationWebUI::find(NumericLimits<u64>::max()));
}

TEST_CASE(developer_tools_inspect_their_tab)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    UI ui;
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = "<!DOCTYPE html><title>ready</title><body id=only-in-the-tab></body>"sv };
    } };
    OwnPtr<WebView::HeadlessWebView> tab = Test::create_view();
    load(*tab, server.url("127.0.0.1"sv, "/"sv));
    auto tab_id = tab->view_id();

    auto tools = DevToolsView::create(*tab);
    EXPECT(ui.open_developer_tools(*tools).attach_devtools(TakeOver::No));
    EXPECT(ui.message_after(*tools, script_that_waits_for_text("only-in-the-tab"sv), "shown"sv).has_value());
    auto session = app->devtools_server().session_inspecting(tab_id);
    EXPECT(session.has_value());

    // The tools come to the front as the user picks something in the page.
    tab->start_point_picker([](auto const&) { });
    tab->node_picker_hover({ 10, 10 });
    EXPECT(!ui.was_brought_to_front(tools->view_id()));
    tab->node_picker_pick({ 10, 10 });
    EXPECT(ui.was_brought_to_front(tools->view_id()));
    tab->stop_point_picker();

    // A second client has to ask for the tab.
    auto other_tools = DevToolsView::create(*tab);
    auto& other_web_ui = ui.open_developer_tools(*other_tools);
    EXPECT(other_web_ui.attach_devtools(TakeOver::No));
    EXPECT(ui.message_after(*other_tools, R"~~~(
        {
            const check = () => {
                const button = [...document.querySelectorAll("button")].find(button => button.textContent === "Disconnect it");
                if (!button) return;
                observer.disconnect();
                button.click();
            };
            const observer = new MutationObserver(check);
            observer.observe(document.body, { subtree: true, childList: true });
            check();
        }
    )~~~"sv,
                 "take-over"sv)
            .has_value());
    EXPECT(app->devtools_server().session_inspecting(tab_id) == session);

    EXPECT(other_web_ui.attach_devtools(TakeOver::Yes));
    EXPECT(ui.was_detached(tools->view_id(), DevToolsDetachReason::TakenOver));
    EXPECT(ui.message_after(*other_tools, script_that_waits_for_text("only-in-the-tab"sv), "shown"sv).has_value());

    // The tools let go of a tab that comes to show a page of the browser, and of one that closes.
    tab->load_from_browser_ui(URL::about_settings());
    EXPECT(ui.was_detached(other_tools->view_id(), DevToolsDetachReason::TargetBecamePrivileged));

    EXPECT(other_web_ui.attach_devtools(TakeOver::No));
    tab = nullptr;
    EXPECT(ui.was_detached(other_tools->view_id(), DevToolsDetachReason::TabClosed));
}

TEST_CASE(layers_have_names_of_any_length_from_developer_tools)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = "<!DOCTYPE html><title>ready</title><body>text"sv };
    } };
    auto tab = Test::create_view();
    load(*tab, server.url("127.0.0.1"sv, "/"sv));

    size_t descriptions = 0;
    tab->listen_for_compositor_layers([&](auto const&) { ++descriptions; });
    EXPECT(Test::spin_until([&] { return descriptions != 0; }));
    DevTools::DevToolsDelegate::CompositorLayersOptions options;
    options.layer_names.append({ .layer_id = 1, .name = MUST(String::repeated('a', Compositing::MAXIMUM_COMPOSITOR_LAYER_NAME_SIZE)) });
    options.layer_names.append({ .layer_id = 2, .name = MUST(String::repeated('a', Compositing::MAXIMUM_COMPOSITOR_LAYER_NAME_SIZE + 1)) });
    tab->set_compositor_layers_options(move(options));
    tab->stop_listening_for_compositor_layers();
}

TEST_CASE(closing_developer_tools_lets_a_paused_page_go_on)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    UI ui;
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = "<!DOCTYPE html><title>ready</title><body>"sv };
    } };
    OwnPtr<WebView::HeadlessWebView> tab = Test::create_view();
    load(*tab, server.url("127.0.0.1"sv, "/"sv));

    OwnPtr<DevToolsView> tools = DevToolsView::create(*tab);
    EXPECT(ui.open_developer_tools(*tools).attach_devtools(TakeOver::No));
    EXPECT(Test::spin_until([&] { return static_cast<bool>(tab->on_debugger_paused); }));

    tab->run_javascript("setTimeout(() => { debugger; document.title = 'went on'; })"_string);
    EXPECT(ui.wait_for_message(*tools, "paused"sv).has_value());
    EXPECT(ui.was_brought_to_front(tools->view_id()));
    tools = nullptr;
    EXPECT(Test::spin_until([&] { return tab->title() == "went on"sv; }));
    EXPECT(!app->devtools_server().session_inspecting(tab->view_id()).has_value());
}

TEST_CASE(developer_tools_cannot_run_or_load_what_a_page_gives_them)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    UI ui;
    size_t requests = 0;
    Test::PageServer server { [&](StringView) -> Test::PageResponse {
        ++requests;
        return { .body = ""sv };
    } };
    auto tab = Test::create_view();
    auto tools = DevToolsView::create(*tab);
    ui.open_developer_tools(*tools);

    auto script = ByteString(R"~~~(
        (async () => {
            const results = [];
            const attempt = (name, callback) => {
                try {
                    callback();
                    results.push(`${name}: allowed`);
                } catch (error) {
                    results.push(`${name}: ${error.name}`);
                }
            };
            const violation = async (directive, callback) => {
                const { promise, resolve } = Promise.withResolvers();
                const listener = event => event.effectiveDirective.startsWith(directive) && resolve();
                document.addEventListener("securitypolicyviolation", listener);
                callback();
                await promise;
                document.removeEventListener("securitypolicyviolation", listener);
                results.push(`${directive}: blocked`);
            };
            const script = document.createElement("script");
            attempt("innerHTML", () => (document.createElement("div").innerHTML = "<b></b>"));
            attempt("handler", () => document.createElement("div").setAttribute("onclick", "globalThis.ran = true"));
            attempt("script.src", () => (script.src = "SERVER/script"));
            attempt("eval", () => (0, eval)("globalThis.ran = true"));
            attempt("policy", () => trustedTypes.createPolicy("default", {}));
            script.append("globalThis.ran = true");
            document.body.append(script);
            await violation("script-src", () => import("SERVER/module").catch(() => {}));
            await violation("img-src", () => (new Image().src = "SERVER/image"));
            await violation("connect-src", () => fetch("SERVER/fetch").catch(() => {}));
            results.push(`ran: ${globalThis.ran}`);
            ladybird.sendMessage("results", results.join("\n"));
        })();
    )~~~")
                      .replace("SERVER/"sv, server.url("127.0.0.1"sv, "/"sv).serialize(), ReplaceMode::All);
    auto results = ui.message_after(*tools, script, "results"sv);
    VERIFY(results.has_value());
    EXPECT_EQ(results->as_string(), R"~~~(innerHTML: TypeError
handler: TypeError
script.src: TypeError
eval: EvalError
policy: TypeError
script-src: blocked
img-src: blocked
connect-src: blocked
ran: undefined)~~~"sv);
    EXPECT_EQ(requests, 0u);
}

TEST_CASE(staying_on_a_paused_page_keeps_its_breakpoints)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    // NB: The image keeps the page loading.
    Test::PageServer server { [](StringView path) -> Test::PageResponse {
        if (path == "/image"sv)
            return { .hold = true };
        if (path == "/first"sv)
            return { .body = "<!DOCTYPE html><title>ready</title>"sv };
        return { .body = "<!DOCTYPE html><body><img src=/image><script>onmousedown = () => { debugger }; onbeforeunload = event => event.preventDefault(); document.title = 'loading'</script>"sv };
    } };
    auto first_url = server.url("127.0.0.1"sv, "/first"sv);

    for (auto leave : {
             +[](WebView::ViewImplementation& view, URL::URL const&) { view.reload(); },
             +[](WebView::ViewImplementation& view, URL::URL const& url) { view.load_from_browser_ui(url); },
             +[](WebView::ViewImplementation& view, URL::URL const&) { view.traverse_the_history_by_delta(-1); },
         }) {
        auto tab = Test::create_view();
        load(*tab, first_url);
        size_t pauses = 0;
        size_t prompts = 0;
        tab->on_request_before_unload = [&](auto const&, auto on_complete) {
            ++prompts;
            on_complete(false);
        };
        tab->attach_debugger([&](auto) { ++pauses; }, [] { });

        auto url = server.url("127.0.0.1"sv, "/"sv);
        tab->load_from_browser_ui(url);
        EXPECT(Test::spin_until([&] { return tab->url() == url && tab->title() == "loading"sv; }));
        press(*tab, Web::UIEvents::MouseButton::Primary);
        EXPECT(Test::spin_until([&] { return pauses == 1; }));

        // NB: The page goes on loading if it was a traversal that the user declined.
        bool did_end_traversal = false;
        tab->on_browser_history_traversal_complete = [&] { did_end_traversal = true; };
        leave(*tab, first_url);
        EXPECT(Test::spin_until([&] { return prompts == 1 && (did_end_traversal || !tab->is_loading()); }));
        press(*tab, Web::UIEvents::MouseButton::Primary);
        EXPECT(Test::spin_until([&] { return pauses == 2; }));
        EXPECT(tab->url() == url);
        tab->detach_debugger();
    }
}

TEST_CASE(a_crash_ends_the_pause_of_a_page)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = "<!DOCTYPE html><title>ready</title><script>debugger</script>"sv };
    } };
    auto tab = Test::create_view();
    size_t pauses = 0;
    size_t resumes = 0;
    tab->attach_debugger([&](auto) { ++pauses; }, [&] { ++resumes; });

    auto url = server.url("127.0.0.1"sv, "/"sv);
    tab->load_from_browser_ui(url);
    EXPECT(Test::spin_until([&] { return pauses == 1; }));

    bool crashed = false;
    tab->on_web_content_crashed = [&](auto) { crashed = true; };
    TRY_OR_FAIL(Core::System::kill(tab->web_content_pid(), SIGKILL));
    EXPECT(Test::spin_until([&] { return crashed; }));
    EXPECT_EQ(resumes, 1u);

    tab->load_from_browser_ui(url);
    EXPECT(Test::spin_until([&] { return pauses == 2; }));
    tab->detach_debugger();
}

TEST_CASE(element_chosen_to_inspect_waits_for_a_client_on_its_page_only)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = "<!DOCTYPE html><title>ready</title><body>text"sv };
    } };
    auto tab = Test::create_view();
    load(*tab, server.url("127.0.0.1"sv, "/first"sv));

    auto inspect_element = [&] {
        bool opened_menu = false;
        tab->on_request_context_menu = [&](auto const& request) { opened_menu = request.can_inspect_element; };
        press(*tab, Web::UIEvents::MouseButton::Secondary);
        EXPECT(Test::spin_until([&] { return opened_menu; }));
        tab->inspect_context_menu_element();
    };
    auto node_for_next_client = [&] {
        Optional<Web::UniqueNodeID> node;
        IGNORE_USE_IN_ESCAPING_LAMBDA bool had_its_turn = false;
        tab->listen_for_inspect_element_requests([&](auto node_id) { node = node_id; });
        Core::deferred_invoke([&] { had_its_turn = true; });
        EXPECT(Test::spin_until([&] { return had_its_turn; }));
        tab->stop_listening_for_inspect_element_requests();
        return node;
    };

    // NB: The menu opens after the page said what is at the position.
    inspect_element();
    EXPECT(node_for_next_client().has_value());
    EXPECT(!node_for_next_client().has_value());

    inspect_element();
    auto process = tab->web_content_pid();
    load(*tab, server.url("127.0.0.1"sv, "/second"sv));
    EXPECT_EQ(tab->web_content_pid(), process);
    EXPECT(!node_for_next_client().has_value());
}

TEST_CASE(breakpoints_of_a_website_do_not_follow_the_tab_to_a_page_of_the_browser)
{
    Test::HeadlessTestEnvironment environment { "TestDevToolsPage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { [](StringView) -> Test::PageResponse {
        return { .body = "<!DOCTYPE html><title>ready</title><script>\nlet value = 1;\n</script>"sv };
    } };
    auto tab = Test::create_view();
    load(*tab, server.url("127.0.0.1"sv, "/"sv));

    size_t pauses = 0;
    tab->attach_debugger(
        [&](auto) {
            ++pauses;
            tab->resume_debugger(WebView::DebuggerResumeMode::Continue);
        },
        [] { });
    auto set_breakpoint = [&](Utf16String filename, u32 line) {
        Optional<bool> was_set;
        tab->set_debugger_breakpoint({ .source_id = {}, .filename = move(filename), .line = line, .column = {} }, {}, [&](auto result) { was_set = !result.is_error(); });
        EXPECT(Test::spin_until([&] { return was_set.has_value(); }));
        EXPECT(*was_set);
    };
    auto load_settings = [&] {
        tab->load_from_browser_ui(URL::about_settings());
        EXPECT(Test::spin_until([&] { return tab->url() == URL::about_settings() && !tab->is_loading(); }));
    };
    auto next_url = server.url("localhost"sv, "/"sv);
    auto script_of_settings = "resource://ladybird/about-pages/settings/feedback.js"_utf16;
    set_breakpoint(Utf16String::from_utf8(next_url.serialize()), 2);
    set_breakpoint(script_of_settings, 9);

    load_settings();
    EXPECT_EQ(pauses, 0u);

    // A client that inspects that page sets them there itself.
    set_breakpoint(script_of_settings, 9);
    tab->attach_debugger(
        [&](auto) {
            ++pauses;
            tab->resume_debugger(WebView::DebuggerResumeMode::Continue);
        },
        [] { });
    tab->reload();
    EXPECT(Test::spin_until([&] { return pauses == 1; }));

    load(*tab, next_url);
    EXPECT_EQ(pauses, 2u);
    tab->detach_debugger();
}
