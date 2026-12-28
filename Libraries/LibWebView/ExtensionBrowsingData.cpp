/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/WeakPtr.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBrowsingData.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/IndexedDBRegistry.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/StorageJar.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView::ExtensionBrowsingData {

static ErrorOr<void> clear_site_data(BrowsingSession& session, JsonObject const& options, UnixDateTime since, Optional<HashTable<String>> const& hosts)
{
    enum class IncludePort : u8 {
        No,
        Yes,
    };
    auto matches = [&](String const& storage_key, IncludePort include_port) {
        // A storage key is the serialized origin. Only clear website storage, leaving
        // the browser's own pages and extensions alone even when no hosts were given.
        auto url = URL::Parser::basic_parse(storage_key);
        if (!url.has_value() || !url->scheme().is_one_of("http"sv, "https"sv, "file"sv))
            return false;
        if (!hosts.has_value())
            return true;
        // Firefox includes the port for local storage and IndexedDB but not session storage.
        if (include_port == IncludePort::Yes && url->port().has_value())
            return hosts->contains(MUST(String::formatted("{}:{}", url->serialized_host(), *url->port())));
        return hosts->contains(url->serialized_host());
    };
    Function<bool(String const&)> matches_origin = [&](String const& key) { return matches(key, IncludePort::Yes); };

    // https://developer.chrome.com/docs/extensions/reference/api/browsingData#method-removeIndexedDB
    if (options.get_bool("indexedDB"sv).value()) {
        if (!IndexedDBRegistry::the().clear_site_data_since(session, since, matches_origin))
            return Error::from_string_literal("Could not clear IndexedDB");
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData/removeLocalStorage
    if (options.get_bool("localStorage"sv).value()) {
        TRY(session.storage_jar->clear_matching(StorageEndpointType::LocalStorage, matches_origin));
        ViewImplementation::for_each_session_storage(session, [&](StorageJar& jar) {
            // Session storage is always transient.
            MUST(jar.clear_matching(StorageEndpointType::SessionStorage, [&](auto const& key) {
                return matches(key, IncludePort::No);
            }));
        });
    }

    // https://developer.chrome.com/docs/extensions/reference/api/browsingData#method-removeServiceWorkers
    // https://developer.chrome.com/docs/extensions/reference/api/browsingData#method-removeCacheStorage
    Function<bool(URL::Origin const&)> matches_worker_origin = [&](URL::Origin const& origin) {
        return matches(origin.serialize(), IncludePort::No);
    };
    if (options.get_bool("serviceWorkers"sv).value())
        TRY(session.service_worker_registry->clear_registrations_since(since, matches_worker_origin));
    if (options.get_bool("cacheStorage"sv).value())
        TRY(session.service_worker_registry->clear_caches_since(since, matches_worker_origin));

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData/removeCookies
    if (options.get_bool("cookies"sv).value()) {
        // Firefox compares the cookie's domain exactly, including for domain cookies. In particular,
        // a request for example.com leaves host-only cookies of store.example.com in place.
        TRY(session.cookie_jar->expire_cookies_matching([&](HTTP::Cookie::Cookie const& cookie) {
            return cookie.creation_time >= since && (!hosts.has_value() || hosts->contains(cookie.domain));
        }));
    }
    return {};
}

static ErrorOr<void> clear_site_data(JsonObject const& options, UnixDateTime since, BrowsingSession* private_session)
{
    Optional<HashTable<String>> hosts;
    if (auto hostnames = options.get_array("hostnames"sv); hostnames.has_value()) {
        hosts.emplace();
        for (auto const& hostname : hostnames->values())
            hosts->set(hostname.as_string());
    }
    if (options.get_bool("defaultStore"sv).value())
        TRY(clear_site_data(Application::default_session(), options, since, hosts));
    if (options.get_bool("privateStore"sv).value() && private_session)
        TRY(clear_site_data(*private_session, options, since, hosts));
    return {};
}

// The Hub validates the complete selection and its filters in web_extensions/browsing_data.rs
// before asking the UI to clear history or clearing any data here.
void remove(Extension const& extension, StringView options_json, ExtensionAPIReply reply)
{
    auto removal = MUST(JsonValue::from_string(options_json));
    // A shared disk cache cannot tell website entries from those of extension pages.
    if (removal.as_object().get_bool("cache"sv).value() && !RequestServerManager::the().uses_site_request_servers())
        return reply("Cannot clear only website caches with a shared RequestServer"_string, {});
    bool clear_history = removal.as_object().get_bool("history"sv).value();
    WeakPtr<BrowsingSession> selected_private_session;
    if (extension.may_run_in(IsPrivate::Yes))
        selected_private_session = Application::private_session_if_open();
    auto clear_data = [id = extension.id(), serial = extension.load_serial(), selected_private_session, removal = move(removal)](ExtensionAPIReply reply) {
        // Qt can answer the history request after the extension was unloaded or its permissions changed.
        auto current = Application::extension_registry().find_by_id(id);
        if (!current || current->load_serial() != serial || !current->has_api_permission("browsingData"sv))
            return reply("The extension can no longer clear browsing data"_string, {});

        // Don't keep a private session alive for the reply or clear a session opened in the meantime.
        auto private_session = selected_private_session.strong_ref();
        if (private_session && (!current->may_run_in(IsPrivate::Yes) || private_session != Application::private_session_if_open()))
            private_session = nullptr;

        auto const& data = removal.as_object();
        using Delete = Application::ClearBrowsingDataOptions::Delete;
        auto since = data.get_i64("since"sv).value();
        Application::ClearBrowsingDataOptions options {
            .since = since == 0 ? UnixDateTime::earliest() : UnixDateTime::from_milliseconds_since_epoch(since),
            .delete_cached_files = data.get_bool("cache"sv).value() ? Delete::Yes : Delete::No,
            .delete_download_history = data.get_bool("downloads"sv).value() ? Delete::Yes : Delete::No,
        };
        options.scope.websites_only = true;
        if (private_session)
            options.scope.private_session_id = private_session->id();
        if (auto result = clear_site_data(data, options.since, private_session.ptr()); result.is_error()) {
            warnln("Unable to clear site data: {}", result.error());
            return reply("Could not clear site data"_string, {});
        }
        struct PendingRemoval : RefCounted<PendingRemoval> {
            explicit PendingRemoval(ExtensionAPIReply reply)
                : reply(move(reply))
            {
            }
            ExtensionAPIReply reply;
        };
        auto pending = adopt_ref(*new PendingRemoval(move(reply)));
        auto promise = Application::the().clear_browsing_data(options);
        promise->when_resolved([pending](Empty) { pending->reply({}, {}); })
            .when_rejected([pending](Error const& error) {
                warnln("Unable to clear browsing data: {}", error);
                pending->reply("Could not clear browsing data"_string, {});
            });
    };
    if (clear_history)
        ExtensionPlaces::clear_history(extension, move(reply), move(clear_data));
    else
        clear_data(move(reply));
}

}
