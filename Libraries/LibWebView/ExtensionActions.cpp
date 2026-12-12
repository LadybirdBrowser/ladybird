/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionActions {

// Whether the tab is the one that its window shows, whose buttons the toolbar draws.
static bool is_shown(u64 tab_id)
{
    auto view = ViewImplementation::find_view_by_id(tab_id);
    return view.has_value() && view->is_current_tab_of_window();
}

// What the toolbar button of the extension shows for a tab that no window shows its own values for, and for each tab
// that a window shows.
static Vector<Optional<ExtensionActionState>> shown_states(Extension const& extension)
{
    Vector<Optional<ExtensionActionState>> states;
    states.append(extension.action_state({}));
    for (auto tab_id : ExtensionTabs::tab_ids()) {
        if (is_shown(tab_id))
            states.append(extension.action_state(tab_id));
    }
    return states;
}

static bool shows_the_same(Vector<Optional<ExtensionActionState>> const& a, Vector<Optional<ExtensionActionState>> const& b)
{
    if (a.size() != b.size())
        return false;
    for (size_t i = 0; i < a.size(); ++i) {
        if (a[i].has_value() != b[i].has_value())
            return false;
        if (!a[i].has_value())
            continue;
        auto const& x = *a[i];
        auto const& y = *b[i];
        // NB: An icon's serial names its pixels.
        if (x.title != y.title || x.badge_text != y.badge_text || x.badge_background_color != y.badge_background_color
            || x.badge_text_color != y.badge_text_color || x.enabled != y.enabled || x.popup_url_path != y.popup_url_path
            || x.icon_serial != y.icon_serial)
            return false;
    }
    return true;
}

void handle_request(WebContentPage& page, Extension& extension, Web::HTML::CrossProcessId document_id, u64 request_id, StringView namespace_name, StringView function_name, StringView arguments_json)
{
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action/getUserSettings
    // NB: The registry keeps whether the user put the button in the toolbar. A page action has no such setting.
    if (function_name == "getUserSettings"sv && namespace_name != "pageAction"sv && extension.action_namespace() == namespace_name) {
        JsonObject settings;
        settings.set("isOnToolbar"sv, Application::extension_registry().is_pinned_to_toolbar(extension.id()));
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, settings.serialized());
        return;
    }
    auto tab_ids = ExtensionTabs::tab_ids();
    auto states_before = shown_states(extension);
    auto answer = extension.handle_action_request(namespace_name, function_name, arguments_json, tab_ids);
    if (answer.is_error)
        page.async_deliver_extension_api_response(document_id, {}, request_id, move(answer.value), {});
    else
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value));
    // NB: The UI hears of a change only if a window shows it, so that an extension that sets the values of tabs in the
    //     background, or the same values again, does not make the toolbars draw their buttons again.
    if (answer.changed && !shows_the_same(states_before, shown_states(extension)))
        Application::the().extensions_did_change();
}

// The user invoked the extension in the tab, with a click on its toolbar button.
static void extension_was_invoked(Extension&, ViewImplementation&)
{
    // FIXME: Grant the extension the host of the tab for activeTab, and let a call of permissions.request() that the
    //        click handles ask the user.
}

static RefPtr<Extension> loaded_extension(StringView extension_id)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->id() == extension_id && extension->is_loaded())
            return extension;
    }
    return {};
}

ErrorOr<void, String> click(ViewImplementation& tab, StringView extension_id)
{
    auto extension = loaded_extension(extension_id);
    if (!extension)
        return "No extension has this ID"_string;
    if (!ExtensionTabs::is_tab(tab))
        return "Only a tab has the toolbar buttons of extensions"_string;
    auto state = extension->action_state(tab.view_id());
    if (!state.has_value())
        return "The extension has no toolbar button"_string;
    // NB: A disabled button does nothing, as a page action that is not shown for the tab does.
    if (!state->enabled)
        return {};
    extension_was_invoked(*extension, tab);
    if (state->popup_url_path.has_value())
        return Application::the().open_extension_popup(tab, extension_id);

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action/onClicked
    // NB: The click is a left click with no modifier keys, as the UI tells of no other. A document that has yet to commit
    //     may listen already, as its scripts run before it commits.
    auto event_name = MUST(String::formatted("{}.onClicked", *extension->action_namespace()));
    auto arguments = MUST(String::formatted("[{},{{\"modifiers\":[],\"button\":0}}]", ExtensionTabs::tab_json(*extension, tab)));
    WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event_name, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    return {};
}

String click_for_testing(ViewImplementation& tab, StringView extension_id)
{
    auto result = click(tab, extension_id);
    return result.is_error() ? result.release_error() : String {};
}

String state_for_testing(ViewImplementation const& tab, StringView extension_id)
{
    auto extension = loaded_extension(extension_id);
    auto state = extension ? extension->action_state(tab.view_id()) : Optional<ExtensionActionState> {};
    if (!state.has_value())
        return "null"_string;
    auto color = [](Optional<Array<u8, 4>> const& rgba) -> JsonValue {
        if (!rgba.has_value())
            return {};
        JsonArray array;
        for (auto component : *rgba)
            array.must_append(component);
        return array;
    };
    JsonObject json;
    json.set("title"sv, state->title);
    json.set("badgeText"sv, state->badge_text);
    json.set("badgeBackgroundColor"sv, color(state->badge_background_color));
    json.set("badgeTextColor"sv, color(state->badge_text_color));
    json.set("enabled"sv, state->enabled);
    auto popup_url = extension->popup_url(tab.view_id());
    json.set("popup"sv, popup_url.is_error() ? JsonValue {} : JsonValue { popup_url.value().serialize() });
    if (state->icon_serial != 0) {
        // NB: The color of the icon's first pixel tells which icon it is.
        JsonArray first_pixel;
        for (size_t i = 0; i < 4 && i < state->icon_rgba.size(); ++i)
            first_pixel.must_append(state->icon_rgba[i]);
        json.set("icon"sv, MUST(String::formatted("{}x{}", state->icon_width, state->icon_height)));
        json.set("iconFirstPixel"sv, move(first_pixel));
    }
    return json.serialized();
}

// NB: The UI may still have the values that extensions set for these tabs, which they cleared while no window showed them.
static HashTable<u64>& tabs_cleared_while_hidden()
{
    static NeverDestroyed<HashTable<u64>> tabs;
    return *tabs;
}

static bool clear_tab(u64 tab_id)
{
    bool changed = false;
    for (auto const& extension : Application::extension_registry().extensions())
        changed |= extension->clear_action_tab(tab_id);
    return changed;
}

void tab_did_change_document(u64 tab_id)
{
    if (!clear_tab(tab_id))
        return;
    if (is_shown(tab_id))
        Application::the().extensions_did_change();
    else
        tabs_cleared_while_hidden().set(tab_id);
}

void tab_did_become_shown(u64 tab_id)
{
    // NB: The UI has the values of only the tabs that windows show, so it needs those of a tab that one shows now.
    if (tabs_cleared_while_hidden().remove(tab_id)) {
        Application::the().extensions_did_change();
        return;
    }
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->is_loaded() && extension->action_tabs().contains_slow(tab_id)) {
            Application::the().extensions_did_change();
            return;
        }
    }
}

void view_will_close(ViewImplementation const& view)
{
    if (!ExtensionTabs::is_tab(view))
        return;
    // NB: The view is on its way out, and the browser may be too, so the values go once the event loop runs.
    Core::deferred_invoke([tab_id = view.view_id()] {
        clear_tab(tab_id);
        tabs_cleared_while_hidden().remove(tab_id);
    });
}

}
