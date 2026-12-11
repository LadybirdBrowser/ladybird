/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/QuickSort.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/Settings.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionTabs {

// FIXME: Know which window each tab is in, which only the UI does. Until the Hub does too, every tab is in this one.
static constexpr u64 window_id = 1;

bool is_tab(ViewImplementation const& view)
{
    // FIXME: Let extensions see the tabs of private sessions once the user can allow them to.
    return view.is_exposed_to_webdriver() && view.is_private() == IsPrivate::No;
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

static ExtensionTab tab_of(ViewImplementation const& view, u32 index)
{
    auto focused_view = Application::the().active_web_view();
    auto const& favicon_url = view.favicon_url();
    return {
        .id = view.view_id(),
        .index = index,
        .window_id = window_id,
        .active = view.is_current_tab_of_window(),
        .focused = focused_view.has_value() && &focused_view.value() == &view,
        .pinned = view.is_pinned(),
        .audible = view.is_playing_audio(),
        .loading = view.is_loading(),
        .url = view.url().serialize().to_byte_string(),
        .title = view.title().to_utf8().to_byte_string(),
        .favicon_url = favicon_url.has_value() ? favicon_url->serialize().to_byte_string() : ByteString {},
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

void handle_request(WebContentPage& page, Extension const& extension, CanonicalNavigable const& sender, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json)
{
    auto reject = [&](String error) {
        page.async_deliver_extension_api_response(document_id, request_id, move(error), {});
    };
    auto resolve = [&](Optional<String> json) {
        page.async_deliver_extension_api_response(document_id, request_id, {}, move(json));
    };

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
        auto view = sender_view.has_value() ? sender_view->open_blank_new_tab_for_extension(action.active == true ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No) : Optional<ViewImplementation&> {};
        if (!view.has_value()) {
            reject("The tab could not be opened"_string);
            return;
        }
        view->load_from_browser_ui(action.url.value_or(Application::settings().new_tab_page_url()));
        resolve(extension.tab_json(tab_of(*view)));
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/update
    case ExtensionTabsAction::Kind::Update: {
        auto* view = view_of_tab(action.tab_id);
        if (action.url.has_value())
            view->load_from_browser_ui(*action.url);
        if (action.active == true && view->on_activate_tab)
            view->on_activate_tab();
        resolve(extension.tab_json(tab_of(*view)));
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/remove
    case ExtensionTabsAction::Kind::Remove: {
        // NB: Closing a tab may close the page that asked, or another of the tabs, at once, so the call resolves first.
        Vector<WeakPtr<ViewImplementation>> views;
        for (auto tab_id : action.tab_ids)
            views.append(view_of_tab(tab_id)->make_weak_ptr());
        resolve({});
        for (auto const& view : views) {
            if (view)
                view->request_close();
        }
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/reload
    case ExtensionTabsAction::Kind::Reload:
        view_of_tab(action.tab_id)->reload(action.bypass_cache ? BypassCache::Yes : BypassCache::No);
        resolve({});
        return;
    }
    VERIFY_NOT_REACHED();
}

}
