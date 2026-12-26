/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <AK/StringBuilder.h>
#include <LibCore/EventLoop.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionPopup.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI/ExtensionsUI.h>

namespace WebView::ExtensionActions {

// Whether the tab is the one that its window shows, whose buttons the toolbar draws.
static bool is_shown(u64 tab_id)
{
    auto view = ViewImplementation::find_view_by_id(tab_id);
    return view.has_value() && view->is_current_tab_of_window();
}

// What the toolbar button of the extension shows for a tab that no window shows its own values for, and for each tab
// that a window shows.
static Vector<Optional<ExtensionActionState>> shown_states(Extension const& extension, ExtensionButton button)
{
    Vector<Optional<ExtensionActionState>> states;
    states.append(extension.action_state({}, button));
    for (auto tab_id : ExtensionTabs::tab_ids_of(extension)) {
        if (is_shown(tab_id))
            states.append(extension.action_state(tab_id, button));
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

ErrorOr<Optional<String>, String> handle_sidebar_request(Extension& extension, Optional<u64> current_window, bool user_activation, StringView namespace_name, StringView function_name, StringView arguments_json)
{
    auto side_panel = namespace_name == "sidePanel"sv;
    if (!extension.is_loaded() || !(side_panel ? extension.has_side_panel_permission() : extension.has_sidebar_action()))
        return MUST(String::formatted("The extension has no {} API", namespace_name));
    auto& app = Application::the();
    if (function_name.is_one_of("open"sv, "close"sv, "toggle"sv, "isOpen"sv)) {
        if (side_panel) {
            if (function_name == "open"sv && !user_activation)
                return "`sidePanel.open()` may only be called in response to a user gesture."_string;
            auto arguments = JsonValue::from_string(arguments_json);
            if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 1 || !arguments.value().as_array().at(0).is_object())
                return "Invalid arguments"_string;
            auto const& options = arguments.value().as_array().at(0).as_object();
            auto window_id = options.get_i64("windowId"sv);
            auto tab_id = options.get_u64("tabId"sv);
            if (options.has("windowId"sv) && !window_id.has_value())
                return "Invalid arguments"_string;
            if (options.has("tabId"sv) && !tab_id.has_value()) {
                if (auto id = options.get_i64("tabId"sv); id.has_value())
                    return MUST(String::formatted("No tab with id: {}.", *id));
                return "Invalid arguments"_string;
            }
            Optional<u64> window;
            if (window_id.has_value()) {
                if (*window_id == -2)
                    window = current_window;
                else if (*window_id >= 0)
                    window = *window_id;
                auto active_tab = window.has_value() ? ExtensionTabs::active_tab_of(*window) : Optional<ViewImplementation&> {};
                if (!active_tab.has_value() || !ExtensionTabs::is_tab_of(extension, *active_tab))
                    return MUST(String::formatted("No window with id: {}.", *window_id));
            }
            if (tab_id.has_value()) {
                auto tab = ViewImplementation::find_view_by_id(*tab_id);
                auto owner = tab.has_value() && ExtensionTabs::is_tab_of(extension, *tab) ? ExtensionTabs::window_id_of(*tab) : Optional<u64> {};
                if (!owner.has_value())
                    return MUST(String::formatted("No tab with id: {}.", *tab_id));
                if (window.has_value() && window != owner)
                    return "The specified tab does not belong to the specified window."_string;
                window = owner;
            }
            if (!window.has_value())
                return "At least one of `tabId` and `windowId` must be provided"_string;
            if (function_name == "open"sv)
                TRY(app.open_extension_sidebar(*window, extension, tab_id));
            else
                TRY(app.close_extension_side_panel(*window, extension, tab_id));
            return Optional<String> {};
        }
        auto window = current_window;
        if (function_name == "isOpen"sv) {
            auto arguments = JsonValue::from_string(arguments_json);
            if (arguments.is_error() || !arguments.value().is_array())
                return "Invalid arguments"_string;
            auto const& array = arguments.value().as_array();
            if (!array.is_empty()) {
                if (!array.at(0).is_object())
                    return "Invalid arguments"_string;
                auto const& details = array.at(0).as_object();
                if (auto id = details.get_i64("windowId"sv); id.has_value() && *id != -2) {
                    auto active_tab = *id >= 0 ? ExtensionTabs::active_tab_of(*id) : Optional<ViewImplementation&> {};
                    if (!active_tab.has_value() || !ExtensionTabs::is_tab_of(extension, *active_tab))
                        return MUST(String::formatted("Invalid window ID: {}", *id));
                    window = *id;
                }
            }
            return Optional<String> { window.has_value() && app.extension_sidebar_is_open(*window, extension.id()) ? "true"_string : "false"_string };
        }
        if (!user_activation)
            return MUST(String::formatted("sidebarAction.{} may only be called from a user input handler", function_name));
        if (!window.has_value())
            return "No current window"_string;
        if (function_name != "open"sv) {
            auto closed = app.close_extension_sidebar(*window, extension.id());
            if (closed || function_name == "close"sv)
                return Optional<String> {};
        }
        TRY(app.open_extension_sidebar(*window, extension));
        return Optional<String> {};
    }
    auto tab_ids = ExtensionTabs::tab_ids_of(extension);
    auto answer = extension.handle_action_request(namespace_name, function_name, arguments_json, tab_ids, current_window);
    if (answer.is_error)
        return move(answer.value);
    if (answer.changed) {
        app.refresh_extension_sidebars(extension.id());
        app.extensions_did_change();
    }
    return Optional<String> { move(answer.value) };
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action/openPopup
// NB: The popup opens as for a click of the user on the toolbar button, but the call is no click: it does not grant
//     activeTab, and it does not fire onClicked for a button with no popup.
static ErrorOr<void, String> open_popup(Extension& extension, Optional<u64> current_window, bool user_activation, StringView namespace_name, StringView arguments_json)
{
    auto button = namespace_name == "pageAction"sv ? ExtensionButton::PageAction : ExtensionButton::Action;
    if (extension.action_namespace(button) != namespace_name)
        return MUST(String::formatted("The extension has no {} API", namespace_name));
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/pageAction/openPopup
    if (namespace_name == "pageAction"sv && !user_activation)
        return "pageAction.openPopup may only be called from a user input handler"_string;
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 1)
        return "Invalid arguments"_string;
    auto const& options = arguments.value().as_array().at(0);
    if (!options.is_null() && !options.is_object())
        return "Invalid arguments"_string;
    static constexpr auto window_is_inactive = "Cannot show popup for an inactive window, only for the currently focused window."sv;
    // NB: Tests run next to each other, each with windows of its own, of which at most one has the focus, so the window
    //     of a test's page counts as the focused one.
    auto focused_window = Application::web_content_options().is_test_mode == IsTestMode::Yes ? current_window : ExtensionTabs::focused_window();
    auto window = focused_window;
    auto names_a_window = false;
    if (options.is_object() && options.as_object().has("windowId"sv)) {
        auto id = options.as_object().get_i64("windowId"sv);
        if (!id.has_value())
            return "Invalid arguments"_string;
        // NB: -2 is windows.WINDOW_ID_CURRENT.
        if (*id == -2)
            window = current_window;
        else if (*id < 0)
            return MUST(String::formatted("Invalid window ID: {}", *id));
        else
            window = static_cast<u64>(*id);
        names_a_window = *id != -2;
    }
    if (!window.has_value())
        return String::from_utf8_without_validation(window_is_inactive.bytes());
    auto tab = ExtensionTabs::active_tab_of(*window);
    if (!tab.has_value() || !ExtensionTabs::is_tab_of(extension, *tab)) {
        // NB: A window that the extension does not see, as a private one, is no window to it, whether it has the focus
        //     or not.
        if (names_a_window)
            return MUST(String::formatted("Invalid window ID: {}", *window));
        return String::from_utf8_without_validation(window_is_inactive.bytes());
    }
    if (window != focused_window)
        return String::from_utf8_without_validation(window_is_inactive.bytes());

    auto state = extension.action_state(tab->view_id(), button);
    if (!state.has_value() || !state->enabled)
        return "Popup is disabled"_string;
    if (state->opens_sidebar || !state->popup_url_path.has_value())
        return "No popup URL is set"_string;
    auto& app = Application::the();
    if (auto* popup = app.extension_popup_of_tab(tab->view_id())) {
        // NB: A popup that is open stays as it is.
        if (popup->extension_id() == extension.id() && popup->button() == button)
            return {};
        return "openPopup() cannot be called while another panel is open"_string;
    }
    return app.open_extension_popup(*tab, extension.id(), button);
}

void handle_request(Extension& extension, Optional<u64> current_window, bool user_activation, ExtensionAPIReply reply, StringView namespace_name, StringView function_name, StringView arguments_json)
{
    if (function_name == "openPopup"sv) {
        if (auto result = open_popup(extension, current_window, user_activation, namespace_name, arguments_json); result.is_error())
            reply(result.release_error(), {});
        else
            reply({}, {});
        return;
    }
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action/getUserSettings
    // NB: The registry keeps whether the user put the button in the toolbar. A page action has no such setting.
    if (function_name == "getUserSettings"sv && namespace_name != "pageAction"sv && extension.action_namespace() == namespace_name) {
        JsonObject settings;
        settings.set("isOnToolbar"sv, Application::extension_registry().is_pinned_to_toolbar(extension.id()));
        reply({}, settings.serialized());
        return;
    }
    auto tab_ids = ExtensionTabs::tab_ids_of(extension);
    auto button = namespace_name == "pageAction"sv ? ExtensionButton::PageAction : ExtensionButton::Action;
    auto states_before = shown_states(extension, button);
    auto answer = extension.handle_action_request(namespace_name, function_name, arguments_json, tab_ids, current_window);
    if (answer.is_error)
        reply(move(answer.value), {});
    else
        reply({}, move(answer.value));
    // NB: The UI hears of a change only if a window shows it, so that an extension that sets the values of tabs in the
    //     background, or the same values again, does not make the toolbars draw their buttons again.
    if (answer.changed && !shows_the_same(states_before, shown_states(extension, button)))
        Application::the().extensions_did_change();
}

// The last click on the toolbar button of each extension that fired onClicked, until a document of the extension says it
// listens, or all say they do not, which the terminal notes for the developer.
// NB: A document that goes away never answers, so only the last click of each extension waits for answers.
struct ClickAwaitingListeners {
    u64 token { 0 };
    String event_name;
    HashMap<Web::HTML::CrossProcessId, WebContentPage const*> awaited_documents;
};

static HashMap<String, ClickAwaitingListeners>& clicks_awaiting_listeners()
{
    static NeverDestroyed<HashMap<String, ClickAwaitingListeners>> clicks;
    return *clicks;
}

static void note_unheard_click(StringView extension_id, StringView event_name)
{
    warnln("The toolbar button of the extension {} has no popup, and no page of the extension listens for {}", extension_id, event_name);
}

bool did_reply_to_click(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 token, bool has_listeners)
{
    auto& clicks = clicks_awaiting_listeners();
    auto it = clicks.begin();
    while (it != clicks.end() && it->value.token != token)
        ++it;
    if (it == clicks.end())
        return false;
    auto& click = it->value;
    if (auto receiver = click.awaited_documents.get(document_id); !receiver.has_value() || *receiver != &page)
        return true;
    click.awaited_documents.remove(document_id);
    if (!has_listeners && !click.awaited_documents.is_empty())
        return true;
    if (!has_listeners)
        note_unheard_click(it->key, click.event_name);
    clicks.remove(it);
    return true;
}

static RefPtr<Extension> loaded_extension(StringView extension_id)
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->id() == extension_id && extension->is_loaded())
            return extension;
    }
    return {};
}

static Web::UIEvents::KeyCode command_key(Web::KeyEvent const& event)
{
    using namespace Web::UIEvents;
    auto key = event.unmodified_key != Key_Invalid ? event.unmodified_key : event.key;
    if ((key >= Key_A && key <= Key_Z) || (key >= Key_0 && key <= Key_9))
        return key;
    if (event.physical_key >= Key_0 && event.physical_key <= Key_9)
        return event.physical_key;
    if (event.unmodified_key != Key_Invalid || !(event.modifiers & Mod_Shift) || key == Key_Comma || key == Key_Period)
        return key;
    if (event.physical_key == Key_Comma || event.physical_key == Key_Period)
        return event.physical_key;
    return key;
}

String command_shortcut(Web::KeyEvent const& event)
{
    using namespace Web::UIEvents;
    auto key = command_key(event);
    if (!(event.modifiers & (Mod_Ctrl | Mod_Super | Mod_Alt | Mod_Shift))) {
        switch (key) {
        case Key_NextTrack:
            return "MediaNextTrack"_string;
        case Key_PreviousTrack:
            return "MediaPrevTrack"_string;
        case Key_PlayPause:
            return "MediaPlayPause"_string;
        case Key_Stop:
            return "MediaStop"_string;
        default:
            break;
        }
    }
    if (!(event.modifiers & (Mod_Ctrl | Mod_Super | Mod_Alt)) && !(key >= Key_F1 && key <= Key_F12) && !(key >= Key_F13 && key <= Key_F19))
        return {};
#if !defined(AK_OS_MACOS)
    if (event.modifiers & Mod_Super)
        return {};
#endif
    StringBuilder shortcut;
    if (event.modifiers & Mod_Alt)
        shortcut.append("Alt+"sv);
    if (event.modifiers & Mod_PlatformCtrl)
        shortcut.append("Ctrl+"sv);
#if defined(AK_OS_MACOS)
    if (event.modifiers & Mod_Ctrl)
        shortcut.append("MacCtrl+"sv);
#endif
    if (event.modifiers & Mod_Shift)
        shortcut.append("Shift+"sv);
    switch (key) {
#define __ENUMERATE_KEY_CODE(name, ui_name, code) \
    case Key_##name:                              \
        shortcut.append(#name ""sv);              \
        break;
        ENUMERATE_KEY_CODES
#undef __ENUMERATE_KEY_CODE
    }
    return shortcut.to_string_without_validation();
}

Optional<bool> dispatch_action_command(ViewImplementation& tab, Extension const& extension, StringView name, CommandDispatch dispatch)
{
    if (name == "_execute_sidebar_action"sv)
        return extension.has_sidebar_action() && (dispatch == CommandDispatch::CheckOnly || !toggle_sidebar(tab, extension.id()).is_error());
    if (!name.is_one_of("_execute_action"sv, "_execute_browser_action"sv, "_execute_page_action"sv))
        return {};
    auto button = name == "_execute_page_action"sv ? ExtensionButton::PageAction : ExtensionButton::Action;
    auto action = name == "_execute_action"sv ? "action"sv : name == "_execute_browser_action"sv ? "browserAction"sv
                                                                                                 : "pageAction"sv;
    if (extension.action_namespace(button) != action)
        return false;
    auto state = extension.action_state(tab.view_id(), button);
    if (!state.has_value() || (!state->opens_sidebar && !state->enabled))
        return false;
    return dispatch == CommandDispatch::CheckOnly || !click(tab, extension.id(), 0, 0, button).is_error();
}

void commands_changed(Extension const& extension, String const& change)
{
    Application::the().extensions_did_change();
    ExtensionsUI::commands_changed(extension);
    if (!change.is_empty()) {
        WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "commands.onChanged"_string, change); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

bool dispatch_command(ViewImplementation& source, StringView shortcut, CommandDispatch dispatch)
{
    auto target = Application::extension_registry().command_target(shortcut);
    if (!target.has_value())
        return false;
    auto extension = loaded_extension(target->extension_id);
    auto window = ExtensionTabs::window_id_of(source);
    if (!extension || !window.has_value())
        return false;
    auto tab = ExtensionTabs::active_tab_of(*window);
    if (!tab.has_value() || !ExtensionTabs::is_tab_of(*extension, *tab))
        return false;
    if (&source != &*tab && !source.is_extension_popup() && !source.extension_sidebar_window().has_value())
        return false;

    auto const& name = target->name;
    if (auto executed = dispatch_action_command(*tab, *extension, name, dispatch); executed.has_value())
        return *executed;
    if (dispatch == CommandDispatch::CheckOnly)
        return true;

    extension->grant_active_tab(*tab);
    auto tab_json = ExtensionTabs::tab_json(*extension, *tab);
    if (!tab_json.has_value())
        return false;
    auto arguments = MUST(String::formatted("[{},{}]", JsonValue(name).serialized(), *tab_json));
    auto click = make_ref_counted<WebContentPage::ExtensionClick>(Extension::allocate_event_token());
    WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        page.note_extension_click(document_id, click);
        page.async_deliver_extension_event(document_id, {}, click->token, "commands.onCommand"_string, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    return true;
}

ErrorOr<void, String> toggle_sidebar(ViewImplementation& tab, StringView extension_id)
{
    auto extension = loaded_extension(extension_id);
    auto window = ExtensionTabs::window_id_of(tab);
    if (!extension || !ExtensionTabs::is_tab_of(*extension, tab) || !window.has_value()
        || (!extension->has_sidebar() && !(extension->has_browser_action() && extension->opens_sidebar_on_click()))
        || !extension->sidebar_state(tab.view_id()).has_value())
        return "The extension has no toolbar button"_string;
    auto& app = Application::the();
    if (app.close_extension_sidebar(*window, extension_id))
        return {};
    return app.open_extension_sidebar(*window, *extension);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/OnClickData
// NB: The names and their order are those of other browsers, which also name the Control key of macOS MacCtrl.
JsonArray modifier_names(u32 modifiers)
{
    JsonArray names;
    if (modifiers & Web::UIEvents::Mod_Shift)
        names.must_append("Shift"sv);
    if (modifiers & Web::UIEvents::Mod_Alt)
        names.must_append("Alt"sv);
    if (modifiers & Web::UIEvents::Mod_Super)
        names.must_append("Command"sv);
    if (modifiers & Web::UIEvents::Mod_Ctrl) {
        names.must_append("Ctrl"sv);
#if defined(AK_OS_MACOS)
        names.must_append("MacCtrl"sv);
#endif
    }
    return names;
}

ErrorOr<void, String> click(ViewImplementation& tab, StringView extension_id, u32 button, u32 modifiers, Optional<ExtensionButton> requested)
{
    if (button > 1)
        return "Only a primary or middle click can run an extension action"_string;
    auto extension = loaded_extension(extension_id);
    if (!extension)
        return "No extension has this ID"_string;
    if (!ExtensionTabs::is_tab(tab))
        return "Only a tab has the toolbar buttons of extensions"_string;
    if (!extension->may_run_in(tab.is_private()))
        return "The extension does not run in private browsing"_string;
    if (!ExtensionTabs::tab_json(*extension, tab).has_value())
        return "The tab is in no window yet"_string;
    auto kind = requested.value_or(extension->primary_button());
    auto state = extension->action_state(tab.view_id(), kind);
    if (kind == ExtensionButton::Sidebar || (state.has_value() && state->opens_sidebar)) {
        if (button == 1)
            return {};
        return toggle_sidebar(tab, extension_id);
    }
    // NB: A disabled button does nothing, as a page action that is not shown for the tab does.
    if (!state.has_value() || !state->enabled)
        return {};
    extension->grant_active_tab(tab);
    // NB: The click granted activeTab, so the tab of the event may tell more.
    auto tab_json = ExtensionTabs::tab_json(*extension, tab);
    if (!tab_json.has_value())
        return "The tab is in no window yet"_string;
    if (button == 0 && state->popup_url_path.has_value())
        return Application::the().open_extension_popup(tab, extension_id, kind);

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action/onClicked
    // NB: A document that has yet to commit may listen already, as its scripts run before it commits.
    auto event_name = MUST(String::formatted("{}.onClicked", *extension->action_namespace(kind)));
    JsonObject info;
    info.set("modifiers"sv, modifier_names(modifiers));
    info.set("button"sv, button);
    auto arguments = MUST(String::formatted("[{},{}]", *tab_json, info.serialized()));
    auto activation = make_ref_counted<WebContentPage::ExtensionClick>(Extension::allocate_event_token());
    ClickAwaitingListeners click { .token = activation->token, .event_name = event_name, .awaited_documents = {} };
    WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        click.awaited_documents.set(document_id, &page);
        page.note_extension_click(document_id, activation);
        page.async_deliver_extension_event(document_id, {}, click.token, event_name, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    if (click.awaited_documents.is_empty()) {
        clicks_awaiting_listeners().remove(extension->id());
        note_unheard_click(extension->id(), event_name);
    } else {
        clicks_awaiting_listeners().set(extension->id(), move(click));
    }
    return {};
}

// NB: An extension that may not see the tab, as one in a private window that it does not run in, has no entry there.
static RefPtr<Extension> extension_with_options_page_for(ViewImplementation const& tab, StringView extension_id)
{
    auto extension = loaded_extension(extension_id);
    if (!extension || !extension->options_url().has_value() || !ExtensionTabs::tab_json(*extension, tab).has_value())
        return {};
    return extension;
}

ErrorOr<void, String> open_options_page(ViewImplementation& tab, StringView extension_id)
{
    auto extension = extension_with_options_page_for(tab, extension_id);
    if (!extension)
        return "No extension with an options page for the tab has this ID"_string;
    return ExtensionTabs::open_options_page(*extension, tab);
}

String click_for_testing(ViewImplementation& tab, StringView argument)
{
    auto parts = argument.split_view(' ');
    if (parts.size() != 3)
        return "Expected a button, modifiers and an extension ID"_string;
    auto button = parts[0].to_number<u32>();
    auto modifiers = parts[1].to_number<u32>();
    if (!button.has_value() || !modifiers.has_value())
        return "The button or the modifiers are not a number"_string;
    auto result = click(tab, parts[2], *button, *modifiers);
    return result.is_error() ? result.release_error() : String {};
}

String state_for_testing(ViewImplementation const& tab, StringView extension_id)
{
    auto extension = loaded_extension(extension_id);
    auto state = extension ? extension->toolbar_state(tab.view_id(), extension->primary_button()) : Optional<ExtensionActionState> {};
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
    json.set("hasOptionsPage"sv, extension_with_options_page_for(tab, extension_id) != nullptr);
    auto popup_url = extension->popup_url(tab.view_id(), extension->primary_button());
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
        if (extension->is_loaded() && (extension->has_sidebar() || extension->opens_sidebar_on_click() || extension->action_tabs(ExtensionButton::Action).contains_slow(tab_id) || extension->action_tabs(ExtensionButton::PageAction).contains_slow(tab_id))) {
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
