/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBrowsingData.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/FileDownloader.h>

namespace WebView::ExtensionBrowsingData {

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData/removeCookies
static ErrorOr<void> clear_cookies(JsonObject const& options, UnixDateTime since, BrowsingDataScope scope)
{
    // Firefox compares the cookie's domain exactly, including for domain cookies. Clearing
    // example.com leaves host-only cookies of store.example.com in place.
    Optional<HashTable<String>> domains;
    if (auto hosts = options.get_array("hostnames"sv); hosts.has_value()) {
        domains.emplace();
        for (auto const& host : hosts->values())
            domains->set(host.as_string());
    }
    if (options.get_bool("defaultStore"sv).value())
        TRY(Application::default_session().cookie_jar->remove_cookies_created_since(since, domains));
    if (options.get_bool("privateStore"sv).value()) {
        if (auto session = Application::private_session_if_open(); session && scope.includes(*session))
            TRY(session->cookie_jar->remove_cookies_created_since(since, domains));
    }
    return {};
}

// The Hub validated the complete selection and its filters in web_extensions/browsing_data.rs.
void remove(Extension const& extension, StringView options_json, ExtensionAPIReply reply)
{
    auto removal = MUST(JsonValue::from_string(options_json));
    auto const& options = removal.as_object();
    bool history = options.get_bool("history"sv).value();
    if (!options.get_bool("downloads"sv).value() && !options.get_bool("cookies"sv).value()) {
        if (history)
            return ExtensionPlaces::clear_history(extension, move(reply));
        return reply({}, "null"_string);
    }

    BrowsingDataScope scope;
    if (extension.may_run_in(IsPrivate::Yes)) {
        if (auto session = Application::private_session_if_open())
            scope.private_session_id = session->id();
    }
    auto clear_data = [id = extension.id(), serial = extension.load_serial(), scope, removal = move(removal)](ExtensionAPIReply reply) {
        // The UI can answer after the extension was unloaded or its permissions changed.
        auto current = Application::extension_registry().find_by_id(id);
        if (!current || current->load_serial() != serial || !current->has_api_permission("browsingData"sv))
            return reply("The extension can no longer clear browsing data"_string, {});
        // A private browsing reset can leave the old session alive while a new one is open.
        auto private_session = Application::private_session_if_open();
        auto selected = current->may_run_in(IsPrivate::Yes) && private_session && scope.includes(*private_session) ? scope : BrowsingDataScope {};
        auto const& data = removal.as_object();
        auto since = data.get_i64("since"sv).value();
        auto start_time = since == 0 ? UnixDateTime::earliest() : UnixDateTime::from_milliseconds_since_epoch(since);
        if (data.get_bool("cookies"sv).value()) {
            if (auto result = clear_cookies(data, start_time, selected); result.is_error()) {
                warnln("Unable to clear cookies: {}", result.error());
                return reply("Could not clear cookies"_string, {});
            }
        }
        if (data.get_bool("downloads"sv).value() && !Application::the().file_downloader().remove_inactive_downloads_created_since(start_time, selected))
            return reply("Could not clear download history"_string, {});
        reply({}, "null"_string);
    };
    if (history)
        ExtensionPlaces::clear_history(extension, move(reply), move(clear_data));
    else
        clear_data(move(reply));
}

}
