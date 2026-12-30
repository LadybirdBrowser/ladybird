/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionTheme.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionTheme {

// getCurrent() and onUpdated keep the extension's spelling of colors, while the UI receives only the parsed colors.
struct Theme {
    u64 load_serial;
    String details;
    String colors;
};

static NeverDestroyed<Optional<Theme>> s_global;
static NeverDestroyed<HashMap<u64, Theme>> s_overrides;
static NeverDestroyed<SetColors> s_set_colors;

void set_ui(SetColors set_colors)
{
    *s_set_colors = move(set_colors);
}

static Theme const* current(Optional<u64> window_id)
{
    if (window_id.has_value()) {
        if (auto theme = s_overrides->get(*window_id); theme.has_value())
            return &*theme;
    }
    return s_global->has_value() ? &s_global->value() : nullptr;
}

static void apply(u64 window_id)
{
    if (!*s_set_colors)
        return;
    if (auto key = ExtensionTabs::window_key_of(window_id); key.has_value()) {
        auto theme = current(window_id);
        (*s_set_colors)(*key, theme ? theme->colors : String {});
    }
}

void window_created(u64 window_id)
{
    if (s_global->has_value())
        apply(window_id);
}

void window_removed(u64 window_id)
{
    s_overrides->remove(window_id);
}

static void changed(Optional<u64> window_id, Theme const* theme)
{
    auto is_private = IsPrivate::No;
    if (window_id.has_value()) {
        auto privacy = ExtensionTabs::window_privacy(*window_id);
        if (!privacy.has_value())
            return;
        is_private = *privacy;
        apply(*window_id);
    } else if (*s_set_colors) {
        for (auto id : ExtensionTabs::window_ids(IsPrivate::No))
            apply(id);
    }

    // A reset reports an empty theme even when the window now shows a global theme.
    auto const& details = theme ? theme->details : "{}"_string;
    auto arguments = window_id.has_value()
        ? MUST(String::formatted("[{{\"theme\":{},\"windowId\":{}}}]", details, *window_id))
        : MUST(String::formatted("[{{\"theme\":{}}}]", details));
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->may_run_in(is_private))
            continue;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "theme.onUpdated"_string, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

void clear_themes_of(Extension const& extension)
{
    auto serial = extension.load_serial();
    auto clear_global = s_global->has_value() && s_global->value().load_serial == serial;
    if (clear_global)
        s_global->clear();
    for (auto id : s_overrides->keys()) {
        if (s_overrides->get(id)->load_serial == serial) {
            s_overrides->remove(id);
            changed(id, nullptr);
        }
    }
    if (clear_global)
        changed({}, nullptr);
}

// windows.WINDOW_ID_CURRENT
static constexpr i64 window_id_current = -2;

// A tab can call the API before the UI tells us its window. Only requests relative to
// that tab have to wait. Without a window ID, update and reset affect the global theme.
bool needs_current_window(StringView function, StringView arguments_json)
{
    auto parsed = JsonValue::from_string(arguments_json);
    if (parsed.is_error() || !parsed.value().is_array() || parsed.value().as_array().is_empty())
        return false;
    auto const& id = parsed.value().as_array().at(0);
    return id.get_i64() == window_id_current || (id.is_null() && function == "getCurrent"sv);
}

ErrorOr<Optional<String>, String> handle_request(Extension const& extension, Optional<u64> current_window, StringView function, StringView arguments_json)
{
    auto read = function == "getCurrent"sv;
    auto update = function == "update"sv;
    if (!read && !extension.has_api_permission("theme"sv))
        return "The extension does not have the theme permission"_string;
    auto parsed = JsonValue::from_string(arguments_json);
    if (parsed.is_error() || !parsed.value().is_array())
        return "Invalid arguments"_string;
    auto const& args = parsed.value().as_array();
    if (args.size() != (update ? 3u : 1u) || (!args.at(0).is_null() && !args.at(0).get_i64().has_value()))
        return "Invalid arguments"_string;

    auto requested_id = args.at(0).get_i64();
    Optional<u64> window_id;
    if (requested_id.has_value()) {
        if (*requested_id == window_id_current)
            window_id = current_window;
        else if (*requested_id > 0)
            window_id = *requested_id;
        auto privacy = window_id.has_value() ? ExtensionTabs::window_privacy(*window_id) : Optional<IsPrivate> {};
        if (!privacy.has_value() || !extension.may_run_in(*privacy))
            return MUST(String::formatted("Invalid window ID: {}", *requested_id));
    }

    if (read) {
        auto theme = current(window_id.has_value() ? window_id : current_window);
        return Optional<String> { theme ? theme->details : R"({"colors":null,"images":null,"properties":null})"_string };
    }

    if (update) {
        if (!args.at(1).is_object() || !args.at(2).is_object())
            return "Invalid arguments"_string;
        Theme theme { extension.load_serial(), args.at(1).serialized(), args.at(2).serialized() };
        if (window_id.has_value()) {
            s_overrides->set(*window_id, move(theme));
        } else {
            *s_global = move(theme);
            s_overrides->clear();
        }
        changed(window_id, current(window_id));
    } else if (function == "reset"sv) {
        // An extension can replace the current theme, but cannot reset a theme installed by another extension.
        auto theme = current(window_id);
        if (!theme || theme->load_serial != extension.load_serial())
            return Optional<String> {};
        if (window_id.has_value()) {
            s_overrides->remove(*window_id);
        } else {
            s_global->clear();
            // Another extension may have styled an individual window since our global update.
            s_overrides->remove_all_matching([&](auto, Theme const& override_theme) {
                return override_theme.load_serial == extension.load_serial();
            });
        }
        changed(window_id, nullptr);
    }
    return Optional<String> {};
}

}
