/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <AK/TemporaryChange.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/Settings.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionTabs {

// FIXME: Know which window each tab is in, which only the UI does. Until the Hub does too, every tab is in this one.
static constexpr u64 window_id = 1;

// The events of tabs, as the bits of the events that a document listens to.
enum class Event : u8 {
    Created = 1 << 0,
    Updated = 1 << 1,
    Removed = 1 << 2,
    Activated = 1 << 3,
    ZoomChange = 1 << 4,
};

static Optional<Event> event_named(StringView name)
{
    if (name == "onCreated"sv)
        return Event::Created;
    if (name == "onUpdated"sv)
        return Event::Updated;
    if (name == "onRemoved"sv)
        return Event::Removed;
    if (name == "onActivated"sv)
        return Event::Activated;
    if (name == "onZoomChange"sv)
        return Event::ZoomChange;
    return {};
}

// NB: Extensions stay loaded until the browser exits.
static bool s_an_extension_is_loaded = false;

// What a tab that extensions know of showed when they last heard of it, from which the Hub tells what changed.
struct TabState {
    ByteString url;
    ByteString title;
    ByteString favicon_url;
    bool loading { false };
    bool pinned { false };
    bool audible { false };
    bool muted { false };
    double zoom { 1 };
};

static HashMap<u64, TabState>& tab_states()
{
    static NeverDestroyed<HashMap<u64, TabState>> states;
    return *states;
}

// The events that each document of an extension listens to.
static HashMap<Web::HTML::CrossProcessId, u8>& listening_documents()
{
    static NeverDestroyed<HashMap<Web::HTML::CrossProcessId, u8>> documents;
    return *documents;
}

bool is_tab(ViewImplementation const& view)
{
    // FIXME: Let extensions see the tabs of private sessions once the user can allow them to.
    return view.is_exposed_to_webdriver() && view.is_private() == IsPrivate::No;
}

static TabState state_of(ViewImplementation const& view)
{
    auto const& favicon_url = view.favicon_url();
    return {
        .url = view.url().serialize().to_byte_string(),
        .title = view.title().to_utf8().to_byte_string(),
        .favicon_url = favicon_url.has_value() ? favicon_url->serialize().to_byte_string() : ByteString {},
        .loading = view.is_loading(),
        .pinned = view.is_pinned(),
        .audible = view.is_playing_audio(),
        .muted = view.page_mute_state() == Web::HTML::MuteState::Muted,
        .zoom = view.zoom_level(),
    };
}

// The tabs, in the order of their IDs.
// FIXME: Give each tab its position in the tab strip of its window, which only the UI knows.
static Vector<ViewImplementation*> tab_views()
{
    Vector<ViewImplementation*> views;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (is_tab(view))
            views.append(&view);
        return IterationDecision::Continue;
    });
    quick_sort(views, [](auto const* a, auto const* b) { return a->view_id() < b->view_id(); });
    return views;
}

// NB: The tabs that are open as the first extension loads, as when the user installs one while browsing, are known from
//     then on too, so that their changes reach extensions as those of tabs opened later do.
void extension_did_load()
{
    if (s_an_extension_is_loaded)
        return;
    s_an_extension_is_loaded = true;
    for (auto const* view : tab_views())
        tab_states().set(view->view_id(), state_of(*view));
}

static ExtensionTab tab_of(ViewImplementation const& view, u32 index)
{
    auto state = state_of(view);
    auto focused_view = Application::the().active_web_view();
    return {
        .id = view.view_id(),
        .index = index,
        .window_id = window_id,
        .active = view.is_current_tab_of_window(),
        .focused = focused_view.has_value() && &focused_view.value() == &view,
        .pinned = view.is_pinned(),
        .audible = view.is_playing_audio(),
        .muted = view.page_mute_state() == Web::HTML::MuteState::Muted,
        .loading = state.loading,
        .zoom = view.zoom_level(),
        .url = move(state.url),
        .title = move(state.title),
        .favicon_url = move(state.favicon_url),
    };
}

static ExtensionTab tab_of(ViewImplementation const& view)
{
    u32 index = 0;
    ViewImplementation::for_each_view([&](ViewImplementation& other) {
        if (other.view_id() < view.view_id() && is_tab(other))
            ++index;
        return IterationDecision::Continue;
    });
    return tab_of(view, index);
}

// Sends the event to each document of an extension that listens to it, with the arguments that the extension sees, if
// it sees any.
static void fire(Event event, String const& event_name, Function<Optional<String>(Extension const&)> const& arguments_of)
{
    auto const& documents = listening_documents();
    if (documents.is_empty())
        return;
    for (auto const& extension : Application::extension_registry().extensions()) {
        Optional<Optional<String>> arguments;
        WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            auto events = documents.get(document_id);
            if (!events.has_value() || !(*events & to_underlying(event)))
                return;
            if (!arguments.has_value())
                arguments = arguments_of(*extension);
            if (arguments->has_value())
                page.async_deliver_extension_event(document_id, {}, 0, event_name, arguments->value()); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onCreated
void view_did_open(ViewImplementation& view)
{
    if (!s_an_extension_is_loaded)
        return;
    // NB: The view is not done being made yet, so it tells whether it is a tab once the event loop runs.
    Core::deferred_invoke([weak_view = view.make_weak_ptr()] {
        if (!weak_view || !is_tab(*weak_view))
            return;
        auto const& view = *weak_view;
        tab_states().set(view.view_id(), state_of(view));
        if (listening_documents().is_empty())
            return;
        auto tab = tab_of(view);
        fire(Event::Created, "tabs.onCreated"_string, [&](Extension const& extension) -> Optional<String> {
            return MUST(String::formatted("[{}]", extension.tab_json(tab)));
        });
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onUpdated
// The view whose changes extensions hear of once they are all made.
static Optional<u64> s_view_being_changed;

void change_view(ViewImplementation const& view, Function<void()> const& callback)
{
    {
        TemporaryChange being_changed { s_view_being_changed, Optional<u64> { view.view_id() } };
        callback();
    }
    view_did_change(view);
}

void view_did_change(ViewImplementation const& view)
{
    if (!s_an_extension_is_loaded || s_view_being_changed == view.view_id())
        return;
    // NB: A view that is not done being made yet changes nothing that extensions know of.
    auto previous = tab_states().get(view.view_id());
    if (!previous.has_value() || !is_tab(view))
        return;
    auto state = state_of(view);
    ExtensionTabChanges changes {
        .status = state.loading != previous->loading,
        .url = state.url != previous->url,
        .title = state.title != previous->title,
        .favicon_url = state.favicon_url != previous->favicon_url,
        .pinned = state.pinned != previous->pinned,
        .audible = state.audible != previous->audible,
        .muted = state.muted != previous->muted,
    };
    auto old_zoom = previous->zoom;
    auto new_zoom = state.zoom;
    if (changes.is_empty() && old_zoom == new_zoom)
        return;
    tab_states().set(view.view_id(), move(state));
    if (listening_documents().is_empty())
        return;
    if (!changes.is_empty()) {
        auto tab = tab_of(view);
        fire(Event::Updated, "tabs.onUpdated"_string, [&](Extension const& extension) {
            return extension.tab_updated_event_arguments(tab, changes);
        });
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onZoomChange
    if (old_zoom != new_zoom) {
        auto arguments = MUST(String::formatted("[{{\"tabId\":{},\"oldZoomFactor\":{},\"newZoomFactor\":{},\"zoomSettings\":{{\"mode\":\"automatic\",\"scope\":\"per-origin\"}}}}]", view.view_id(), old_zoom, new_zoom));
        fire(Event::ZoomChange, "tabs.onZoomChange"_string, [&](Extension const&) -> Optional<String> {
            return arguments;
        });
    }
}

// The calls of tabs.create() and tabs.update() that wait for their tab to become the current tab of its window, by the
// ID of the tab.
static HashMap<u64, Vector<Function<void(ViewImplementation const&)>>>& awaited_activations()
{
    static NeverDestroyed<HashMap<u64, Vector<Function<void(ViewImplementation const&)>>>> activations;
    return *activations;
}

static void settle_awaited_activations(ViewImplementation const& view)
{
    if (auto callbacks = awaited_activations().take(view.view_id()); callbacks.has_value()) {
        for (auto const& callback : *callbacks)
            callback(view);
    }
}

// NB: The UI makes a tab the current tab of its window after the Hub asks it to, so a call that asks for that answers
//     once it happened, or once the tab goes away. A view that the UI cannot make current, as in a headless browser, is
//     as current as it gets already.
static void when_active(ViewImplementation& view, Function<void(ViewImplementation const&)> callback)
{
    if (view.is_current_tab_of_window() || !view.on_activate_tab) {
        callback(view);
        return;
    }
    awaited_activations().ensure(view.view_id()).append(move(callback));
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onActivated
void view_did_become_active(ViewImplementation const& view)
{
    settle_awaited_activations(view);
    if (s_an_extension_is_loaded)
        ExtensionActions::tab_did_become_shown(view.view_id());
    if (!s_an_extension_is_loaded || !tab_states().contains(view.view_id()))
        return;
    auto arguments = MUST(String::formatted("[{{\"tabId\":{},\"windowId\":{}}}]", view.view_id(), window_id));
    fire(Event::Activated, "tabs.onActivated"_string, [&](Extension const&) -> Optional<String> {
        return arguments;
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onRemoved
void view_will_close(ViewImplementation const& view)
{
    settle_awaited_activations(view);
    if (!s_an_extension_is_loaded || !tab_states().remove(view.view_id()))
        return;
    // NB: The view is on its way out, and the browser may be too, so the event goes out once the event loop runs.
    Core::deferred_invoke([tab_id = view.view_id()] {
        auto arguments = MUST(String::formatted("[{},{{\"windowId\":{},\"isWindowClosing\":false}}]", tab_id, window_id));
        fire(Event::Removed, "tabs.onRemoved"_string, [&](Extension const&) -> Optional<String> {
            return arguments;
        });
    });
}

Vector<u64> tab_ids()
{
    Vector<u64> ids;
    for (auto const* view : tab_views())
        ids.append(view->view_id());
    return ids;
}

ErrorOr<void, String> open_options_page(Extension const& extension, Optional<ViewImplementation&> opener, Function<void()> on_open)
{
    auto url = extension.options_url();
    if (!url.has_value())
        return "The extension has no options page"_string;
    // NB: The call answers once the UI was asked to show the tab, as another tab may be shown before this one is.
    // NB: The tab may be the current tab of a window behind the one that the user asked from, which comes forward too.
    auto show = [&](ViewImplementation& view) {
        if (view.on_activate_tab_and_window)
            view.on_activate_tab_and_window();
        if (on_open)
            on_open();
    };
    // NB: The tab that was opened last for the options page of each extension, which may still load it.
    static NeverDestroyed<HashMap<String, WeakPtr<ViewImplementation>>> opened_tabs;
    // INTEROP: A tab that shows the options page already is shown, rather than another one opened.
    for (auto* view : tab_views()) {
        if (view->url().equals(*url, URL::ExcludeFragment::Yes)) {
            show(*view);
            return {};
        }
    }
    // NB: The tab that was opened for the options page shows about:blank until it loads the page, and also once
    //     something navigates it there. It loads the options page again, so that it never stays blank.
    if (auto opened = opened_tabs->get(extension.id()).value_or(nullptr); opened && opened->url() == URL::about_blank() && tab_views().contains_slow(opened)) {
        opened->load_from_browser_ui(*url);
        show(*opened);
        return {};
    }
    auto view = opener.has_value() ? opener->open_blank_new_tab_for_extension(Web::HTML::ActivateTab::Yes) : Optional<ViewImplementation&> {};
    if (!view.has_value())
        return "The tab could not be opened"_string;
    opened_tabs->set(extension.id(), view->make_weak_ptr());
    view->load_from_browser_ui(*url);
    show(*view);
    return {};
}

String tab_json(Extension const& extension, ViewImplementation const& tab)
{
    return extension.tab_json(tab_of(tab));
}

Optional<String> tab_json_of_page(Extension const& extension, WebContentPage const& page)
{
    if (!page.has_traversable())
        return {};
    auto view = page.traversable().view();
    if (!view.has_value() || !is_tab(*view))
        return {};
    return extension.tab_json(tab_of(*view));
}

Optional<u64> tab_of_request(int client_id, Optional<u64> page_id)
{
    Optional<u64> view_id;
    bool client_is_of_a_process = false;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        client_is_of_a_process = true;
        if (auto* page = page_id.has_value() ? client.page(*page_id) : nullptr) {
            if (auto const* view = page->view_if_exists())
                view_id = view->owner_view_id().value_or(view->view_id());
        }
        return IterationDecision::Break;
    });
    if (!client_is_of_a_process) {
        Application::request_server_manager().for_each_instance([&](RequestServerInstance& instance) {
            if (!instance.has_navigation_client(client_id))
                return IterationDecision::Continue;
            view_id = instance.navigation_client_performance_owner(client_id);
            return IterationDecision::Break;
        });
    }
    if (!view_id.has_value())
        return {};
    auto view = ViewImplementation::find_view_by_id(*view_id);
    if (!view.has_value() || !is_tab(*view))
        return {};
    return view_id;
}

// tabs.onCreated.addListener() and the others tell the Hub which events the document listens to, with the name of the
// event as their argument.
static ErrorOr<void, String> listen(Web::HTML::CrossProcessId document_id, bool listens, StringView arguments_json)
{
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 1 || !arguments.value().as_array().at(0).is_string())
        return "The arguments are not the name of an event"_string;
    auto event = event_named(arguments.value().as_array().at(0).as_string());
    if (!event.has_value())
        return "There is no such event"_string;

    auto& documents = listening_documents();
    if (listens) {
        // NB: The documents that are gone listen to nothing.
        HashTable<Web::HTML::CrossProcessId> live_documents;
        for (auto const& extension : Application::extension_registry().extensions()) {
            WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage&, Web::HTML::CrossProcessId id) { live_documents.set(id); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        }
        documents.remove_all_matching([&](auto const& id, auto const&) { return !live_documents.contains(id); });
        documents.ensure(document_id, [] { return 0; }) |= to_underlying(*event);
    } else if (auto events = documents.get(document_id); events.has_value()) {
        auto remaining = *events & ~to_underlying(*event);
        if (remaining == 0)
            documents.remove(document_id);
        else
            documents.set(document_id, remaining);
    }
    return {};
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/remove
// A call of tabs.remove() that waits for the pages of its tabs to say whether they may close.
class TabRemoval : public RefCounted<TabRemoval> {
public:
    TabRemoval(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 request_id, size_t unanswered)
        : m_page(page)
        , m_document_id(document_id)
        , m_request_id(request_id)
        , m_unanswered(unanswered)
    {
    }

    ~TabRemoval()
    {
        if (m_unanswered == 0)
            return;
        // NB: The view of a tab went away with the question to its page, so it is closed already. The other tabs close
        //     once the event loop runs, as the view is on its way out.
        Core::deferred_invoke([page = m_page, document_id = m_document_id, request_id = m_request_id, declined = m_declined, approved = move(m_approved)] {
            finish(page, document_id, request_id, declined, approved);
        });
    }

    // The tab closes once the call answered, as it is the tab of the page that asked.
    void close_after_answer(WeakPtr<ViewImplementation> view)
    {
        m_approved.append(move(view));
    }

    void did_answer(WeakPtr<ViewImplementation> view, bool may_close)
    {
        if (may_close)
            m_approved.append(move(view));
        else
            m_declined = true;
        if (--m_unanswered == 0)
            finish(m_page, m_document_id, m_request_id, m_declined, m_approved);
    }

    static void finish(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 request_id, bool declined, Vector<WeakPtr<ViewImplementation>> const& approved)
    {
        if (page.is_open()) {
            Optional<String> error;
            if (declined)
                error = "A tab was not closed"_string;
            page.async_deliver_extension_api_response(document_id, {}, request_id, move(error), {});
        }
        for (auto const& view : approved) {
            if (!view)
                continue;
            close(*view);
        }
    }

    static void close(ViewImplementation& view)
    {
        auto weak_view = view.make_weak_ptr();
        view.prepare_for_close_without_prompting()();
        if (weak_view && weak_view->on_close)
            weak_view->on_close();
    }

private:
    NonnullRefPtr<WebContentPage> m_page;
    Web::HTML::CrossProcessId m_document_id;
    u64 m_request_id { 0 };
    size_t m_unanswered { 0 };
    bool m_declined { false };
    Vector<WeakPtr<ViewImplementation>> m_approved;
};

void handle_request(WebContentPage& page, Extension const& extension, CanonicalNavigable const& sender, URL::URL const& sender_url, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json)
{
    auto reject = [&](String error) {
        page.async_deliver_extension_api_response(document_id, {}, request_id, move(error), {});
    };
    auto resolve = [&](Optional<String> json) {
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, move(json));
    };

    if (function_name.is_one_of("addListener"sv, "removeListener"sv)) {
        if (auto result = listen(document_id, function_name == "addListener"sv, arguments_json); result.is_error())
            reject(result.release_error());
        else
            resolve({});
        return;
    }

    // NB: A document in a tab acts from that tab, and a background page from no tab.
    auto sender_view = sender.top_level_traversable().view();
    Optional<u64> sender_tab_id;
    if (sender_view.has_value() && is_tab(*sender_view))
        sender_tab_id = sender_view->view_id();

    Vector<ExtensionTab> tabs;
    auto views = tab_views();
    tabs.ensure_capacity(views.size());
    for (size_t index = 0; index < views.size(); ++index)
        tabs.unchecked_append(tab_of(*views[index], index));

    auto action = extension.handle_tabs_request(function_name, arguments_json, tabs, sender_tab_id);
    // NB: The tab of an action is one of the tabs that the request was given.
    auto view_of_tab = [&](u64 tab_id) {
        auto view = ViewImplementation::find_view_by_id(tab_id);
        VERIFY(view.has_value());
        return &view.value();
    };
    switch (action.kind) {
    case ExtensionTabsAction::Kind::Result:
        resolve(move(action.string));
        return;
    case ExtensionTabsAction::Kind::Error:
        reject(move(action.string));
        return;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/create
    case ExtensionTabsAction::Kind::Create: {
        // NB: A copy of a tab opens in the window of that tab.
        auto opener = action.tab_id != 0 ? Optional<ViewImplementation&> { *view_of_tab(action.tab_id) } : sender_view;
        auto view = opener.has_value() ? opener->open_blank_new_tab_for_extension(action.active == true ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No) : Optional<ViewImplementation&> {};
        if (!view.has_value()) {
            reject("The tab could not be opened"_string);
            return;
        }
        view->load_from_browser_ui(action.url.value_or(Application::settings().new_tab_page_url()));
        if (action.active != true) {
            resolve(extension.tab_json(tab_of(*view)));
            return;
        }
        when_active(*view, [page = NonnullRefPtr { page }, extension = NonnullRefPtr { extension }, document_id, request_id](ViewImplementation const& view) {
            if (page->is_open())
                page->async_deliver_extension_api_response(document_id, {}, request_id, {}, extension->tab_json(tab_of(view)));
        });
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/update
    case ExtensionTabsAction::Kind::Update: {
        auto* view = view_of_tab(action.tab_id);
        if (action.url.has_value())
            view->load_from_browser_ui(*action.url);
        if (action.muted.has_value())
            view->set_page_mute_state(*action.muted ? Web::HTML::MuteState::Muted : Web::HTML::MuteState::Unmuted);
        if (action.active != true) {
            resolve(extension.tab_json(tab_of(*view)));
            return;
        }
        if (!view->is_current_tab_of_window() && view->on_activate_tab)
            view->on_activate_tab();
        when_active(*view, [page = NonnullRefPtr { page }, extension = NonnullRefPtr { extension }, document_id, request_id](ViewImplementation const& view) {
            if (page->is_open())
                page->async_deliver_extension_api_response(document_id, {}, request_id, {}, extension->tab_json(tab_of(view)));
        });
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/remove
    case ExtensionTabsAction::Kind::Remove: {
        // NB: The page of a tab may keep it open with a beforeunload handler, so the Hub first asks each page that has
        //     one. The call answers once each did, and then the tabs that may close do, as one of them may be the page
        //     that asked. A tab that goes away before its page answers counts as closed. The tabs whose pages have no
        //     such handler close without waiting for any page, so that a page that does not answer keeps only its own
        //     tab open. Each document of a tab is asked, in whichever process hosts it.
        Vector<ViewImplementation*> asked;
        Vector<WeakPtr<ViewImplementation>> closing;
        Optional<WeakPtr<ViewImplementation>> sender_tab;
        for (auto tab_id : action.tab_ids) {
            auto* view = view_of_tab(tab_id);
            if (view->needs_beforeunload_check())
                asked.append(view);
            else if (tab_id == sender_tab_id)
                sender_tab = view->make_weak_ptr();
            else
                closing.append(view->make_weak_ptr());
        }
        if (asked.is_empty()) {
            if (sender_tab.has_value())
                closing.append(sender_tab.release_value());
            TabRemoval::finish(page, document_id, request_id, false, closing);
            return;
        }
        auto removal = adopt_ref(*new TabRemoval(page, document_id, request_id, asked.size()));
        if (sender_tab.has_value())
            removal->close_after_answer(sender_tab.release_value());
        for (auto* view : asked) {
            auto& traversable = view->traversable();
            Vector<Web::HTML::CrossProcessId> navigables;
            traversable.for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
                navigables.append(navigable.id());
                return IterationDecision::Continue;
            });
            (void)traversable.check_if_unloading_is_canceled(move(navigables), {}, {}, {}, Web::HTML::UnloadPromptShown::No,
                [removal, view = view->make_weak_ptr()](Web::HTML::CheckIfUnloadingIsCanceledResult result, Web::HTML::UnloadPromptShown) mutable {
                    removal->did_answer(move(view), result == Web::HTML::CheckIfUnloadingIsCanceledResult::Continue);
                });
        }
        for (auto const& view : closing) {
            if (view)
                TabRemoval::close(*view);
        }
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/reload
    case ExtensionTabsAction::Kind::Reload:
        view_of_tab(action.tab_id)->reload(action.bypass_cache ? BypassCache::Yes : BypassCache::No);
        resolve({});
        return;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/goBack
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/goForward
    // NB: A tab with nowhere to go stays where it is.
    case ExtensionTabsAction::Kind::GoBack:
    case ExtensionTabsAction::Kind::GoForward:
        view_of_tab(action.tab_id)->traverse_the_history_by_delta(action.kind == ExtensionTabsAction::Kind::GoBack ? -1 : 1);
        resolve({});
        return;
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/setZoom
    case ExtensionTabsAction::Kind::SetZoom: {
        auto* view = view_of_tab(action.tab_id);
        // NB: As the browser's own zoom controls do, the zoom is that of the host of the tab, which its other tabs and
        //     its later loads share, and 0 is the zoom that the user set for every host.
        if (action.zoom != 0 && (action.zoom < ZOOM_MIN_LEVEL || action.zoom > ZOOM_MAX_LEVEL)) {
            reject(MUST(String::formatted("Zoom value {} out of range (must be between {} and {})", action.zoom, ZOOM_MIN_LEVEL, ZOOM_MAX_LEVEL)));
            return;
        }
        view->set_zoom(action.zoom == 0 ? Application::settings().zoom_for_host({}, IsPrivate::No) : action.zoom);
        Application::settings().set_zoom_for_host(view->current_host_for_settings(), view->zoom_level(), view->is_private());
        resolve({});
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/sendMessage
    case ExtensionTabsAction::Kind::SendMessage: {
        auto* view = view_of_tab(action.tab_id);
        if (!view->has_traversable()) {
            reject(MUST(String::from_utf8(Extension::no_message_receiver_error)));
            return;
        }
        page.send_extension_message_to_content_scripts(extension, document_id, sender_url, request_id, view->traversable(), action.frame_id, action.string);
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
    case ExtensionTabsAction::Kind::Connect: {
        auto* view = view_of_tab(action.tab_id);
        if (!view->has_traversable()) {
            reject(MUST(String::from_utf8(Extension::no_message_receiver_error)));
            return;
        }
        ExtensionPorts::connect_to_tab(extension, { page, document_id, {} }, sender_url, request_id, view->traversable(), action.frame_id, action.string);
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
    case ExtensionTabsAction::Kind::ExecuteScript:
    case ExtensionTabsAction::Kind::InsertCSS:
    case ExtensionTabsAction::Kind::RemoveCSS: {
        auto* view = view_of_tab(action.tab_id);
        if (!view->has_traversable()) {
            reject("The tab has no document"_string);
            return;
        }
        ExtensionContentScripts::inject(page, extension, document_id, request_id, view->traversable(), action);
        return;
    }
    }
    VERIFY_NOT_REACHED();
}

}
