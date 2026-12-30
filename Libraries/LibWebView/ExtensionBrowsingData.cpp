/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBrowsingData.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/FileDownloader.h>

namespace WebView::ExtensionBrowsingData {

// The Hub validated the complete selection and its filters in web_extensions/browsing_data.rs.
void remove(Extension const& extension, StringView options_json, ExtensionAPIReply reply)
{
    auto removal = MUST(JsonValue::from_string(options_json));
    auto const& options = removal.as_object();
    bool history = options.get_bool("history"sv).value();
    if (!options.get_bool("downloads"sv).value()) {
        if (history)
            return ExtensionPlaces::clear_history(extension, move(reply));
        return reply({}, "null"_string);
    }

    auto since = options.get_i64("since"sv).value();
    BrowsingDataScope scope;
    if (extension.may_run_in(IsPrivate::Yes)) {
        if (auto session = Application::private_session_if_open())
            scope.private_session_id = session->id();
    }
    auto clear_downloads = [id = extension.id(), serial = extension.load_serial(), scope, since](ExtensionAPIReply reply) {
        // The UI can answer after the extension was unloaded or its permissions changed.
        auto current = Application::extension_registry().find_by_id(id);
        if (!current || current->load_serial() != serial || !current->has_api_permission("browsingData"sv))
            return reply("The extension can no longer clear browsing data"_string, {});
        // A private browsing reset can leave the old session alive while a new one is open.
        auto private_session = Application::private_session_if_open();
        auto selected = current->may_run_in(IsPrivate::Yes) && private_session && scope.includes(*private_session) ? scope : BrowsingDataScope {};
        auto start_time = since == 0 ? UnixDateTime::earliest() : UnixDateTime::from_milliseconds_since_epoch(since);
        if (!Application::the().file_downloader().remove_inactive_downloads_created_since(start_time, selected))
            return reply("Could not clear download history"_string, {});
        reply({}, "null"_string);
    };
    if (history)
        ExtensionPlaces::clear_history(extension, move(reply), move(clear_downloads));
    else
        clear_downloads(move(reply));
}

}
