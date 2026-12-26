/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionCookies.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionCookies {

static StringView same_site_name(HTTP::Cookie::SameSite same_site)
{
    switch (same_site) {
    case HTTP::Cookie::SameSite::None:
        return "no_restriction"sv;
    case HTTP::Cookie::SameSite::Lax:
        return "lax"sv;
    case HTTP::Cookie::SameSite::Strict:
        return "strict"sv;
    case HTTP::Cookie::SameSite::Default:
        break;
    }
    return "unspecified"sv;
}

// The cookie of the jar of a session that is as private as given, as cookies.rs reads it, see JarCookie::from_json().
static JsonObject cookie_json(HTTP::Cookie::Cookie const& cookie, IsPrivate is_private)
{
    JsonObject object;
    object.set("private"sv, is_private == IsPrivate::Yes);
    object.set("name"sv, cookie.name);
    object.set("value"sv, cookie.value);
    object.set("domain"sv, cookie.domain);
    object.set("hostOnly"sv, cookie.host_only);
    object.set("path"sv, cookie.path);
    object.set("secure"sv, cookie.secure);
    object.set("httpOnly"sv, cookie.http_only);
    object.set("sameSite"sv, same_site_name(cookie.same_site));
    if (cookie.persistent)
        object.set("expiry"sv, cookie.expiry_time.milliseconds_since_epoch());
    object.set("creation"sv, cookie.creation_time.milliseconds_since_epoch());
    object.set("partitionKey"sv, cookie.partition_key.to_utf8());
    return object;
}

// The cookies of the jar that the call may find, as cookies.rs reads them, which picks from them: for details with a
// URL, those that the host of the URL may get; else for details with a domain, those of the domain and its subdomains;
// and of those, the ones with the name of the details, if they have one. set() and getAllCookieStores() find none.
static void append_candidate_cookies(JsonArray& cookies, CookieJar& jar, IsPrivate is_private, StringView function_name, StringView arguments_json)
{
    if (!function_name.is_one_of("get"sv, "getAll"sv, "remove"sv))
        return;
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().is_empty() || !arguments.value().as_array().at(0).is_object())
        return;
    auto const& details = arguments.value().as_array().at(0).as_object();
    Optional<ByteString> host;
    Optional<ByteString> domain;
    if (auto url_string = details.get_string("url"sv); url_string.has_value()) {
        auto url = URL::Parser::basic_parse(*url_string);
        if (!url.has_value() || !url->host().has_value())
            return;
        host = url->serialized_host().to_byte_string().to_lowercase();
    } else if (auto domain_string = details.get_string("domain"sv); domain_string.has_value()) {
        auto lowercase = domain_string->to_byte_string().to_lowercase();
        domain = lowercase.starts_with('.') ? lowercase.substring(1) : lowercase;
    }
    auto name = details.get_string("name"sv);
    // NB: A domain and its subdomains, in either direction.
    auto is_same_or_subdomain = [](StringView subdomain, StringView domain) {
        return subdomain == domain || (subdomain.ends_with(domain) && subdomain.length() > domain.length() && subdomain[subdomain.length() - domain.length() - 1] == '.');
    };
    for (auto const& cookie : jar.get_all_cookies()) {
        if (name.has_value() && cookie.name != *name)
            continue;
        if (host.has_value() && !is_same_or_subdomain(*host, cookie.domain))
            continue;
        if (domain.has_value() && !is_same_or_subdomain(cookie.domain, *domain))
            continue;
        cookies.must_append(cookie_json(cookie, is_private));
    }
}

// Sets the cookie that cookies.rs describes, see CookieToSet::to_json(), as a Set-Cookie header of a response from its
// URL would, so that the jar refuses what such a header could not set.
static Optional<HTTP::Cookie::Cookie> set_cookie(CookieJar& jar, StringView json)
{
    auto parsed = JsonValue::from_string(json);
    if (parsed.is_error() || !parsed.value().is_object())
        return {};
    auto const& object = parsed.value().as_object();
    auto url = URL::Parser::basic_parse(object.get_string("url"sv).value_or({}));
    if (!url.has_value())
        return {};
    HTTP::Cookie::ParsedCookie cookie;
    cookie.name = object.get_string("name"sv).value_or({});
    cookie.value = object.get_string("value"sv).value_or({});
    if (auto domain = object.get_string("domain"sv); domain.has_value())
        cookie.domain = *domain;
    if (auto path = object.get_string("path"sv); path.has_value())
        cookie.path = *path;
    cookie.secure_attribute_present = object.get_bool("secure"sv).value_or(false);
    cookie.http_only_attribute_present = object.get_bool("httpOnly"sv).value_or(false);
    if (auto same_site = object.get_string("sameSite"sv); same_site.has_value())
        cookie.same_site_attribute = HTTP::Cookie::same_site_from_string(*same_site);
    if (auto expiry = object.get_double_with_precision_loss("expiry"sv); expiry.has_value())
        cookie.expiry_time_from_max_age_attribute = UnixDateTime::from_milliseconds_since_epoch(static_cast<i64>(*expiry));
    Optional<HTTP::Cookie::PartitionContext> partition_context;
    if (auto site = object.get_string("partitionSite"sv); site.has_value())
        partition_context = HTTP::Cookie::PartitionContext { .top_level_site = Utf16String::from_utf8(*site), .has_cross_site_ancestor = true };
    return jar.set_cookie_and_return_it(*url, cookie, HTTP::Cookie::Source::Http, partition_context, HTTP::Cookie::SameSiteContext::same_site());
}

// Removes the cookie that cookies.rs names, see JarCookie::from_json().
static void remove_cookie(CookieJar& jar, StringView json)
{
    auto parsed = JsonValue::from_string(json);
    if (parsed.is_error() || !parsed.value().is_object())
        return;
    auto const& object = parsed.value().as_object();
    (void)jar.delete_cookie({
        .name = object.get_string("name"sv).value_or({}),
        .domain = object.get_string("domain"sv).value_or({}),
        .host_only = object.get_bool("hostOnly"sv).value_or(false),
        .path = object.get_string("path"sv).value_or({}),
        .partition_key = Utf16String::from_utf8(object.get_string("partitionKey"sv).value_or({})),
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData/removeCookies
void clear(Extension const& extension, JsonObject const& options)
{
    auto since = UnixDateTime::from_milliseconds_since_epoch(options.get_i64("since"sv).value());
    Optional<HashTable<String>> hosts;
    if (auto hostnames = options.get_array("hostnames"sv); hostnames.has_value()) {
        hosts.emplace();
        for (auto const& hostname : hostnames->values())
            hosts->set(hostname.as_string());
    }

    // Firefox compares the cookie's domain exactly, including for domain cookies. In particular,
    // a request for example.com leaves host-only cookies of store.example.com in place.
    Function<bool(HTTP::Cookie::Cookie const&)> matches = [&](HTTP::Cookie::Cookie const& cookie) {
        return cookie.creation_time >= since && (!hosts.has_value() || hosts->contains(cookie.domain));
    };
    if (options.get_bool("defaultStore"sv).value())
        Application::default_session().cookie_jar->expire_cookies_matching(matches);
    if (options.get_bool("privateStore"sv).value() && extension.may_run_in(IsPrivate::Yes)) {
        if (auto session = Application::private_session_if_open())
            session->cookie_jar->expire_cookies_matching(matches);
    }
}

void handle_request(WebContentPage& page, Extension const& extension, ExtensionAPIReply reply, StringView function_name, StringView arguments_json)
{
    auto respond = [&](ExtensionAPIAnswer answer) {
        if (answer.kind == ExtensionAPIAnswer::Kind::Result)
            reply({}, move(answer.value));
        else
            reply(move(answer.value), {});
    };
    // NB: The private store is open to an extension that runs in private windows, while there is a private session.
    auto& jar = *Application::default_session().cookie_jar;
    auto private_session = extension.may_run_in(IsPrivate::Yes) ? Application::private_session_if_open() : nullptr;
    auto jar_of = [&](StringView cookie_json) -> CookieJar* {
        auto parsed = JsonValue::from_string(cookie_json);
        auto is_private = !parsed.is_error() && parsed.value().is_object() && parsed.value().as_object().get_bool("private"sv).value_or(false);
        if (!is_private)
            return &jar;
        return private_session ? private_session->cookie_jar.ptr() : nullptr;
    };
    JsonArray candidates;
    append_candidate_cookies(candidates, jar, IsPrivate::No, function_name, arguments_json);
    Optional<Vector<u64>> private_tab_ids;
    if (private_session) {
        append_candidate_cookies(candidates, *private_session->cookie_jar, IsPrivate::Yes, function_name, arguments_json);
        private_tab_ids = ExtensionTabs::tab_ids(IsPrivate::Yes);
    }
    Optional<ReadonlySpan<u64>> private_tab_span;
    if (private_tab_ids.has_value())
        private_tab_span = private_tab_ids->span();
    auto answer = extension.handle_cookies_request(function_name, arguments_json, candidates.serialized(), ExtensionTabs::tab_ids(IsPrivate::No), private_tab_span, page.client().is_private());
    switch (answer.kind) {
    case ExtensionCookiesAnswer::Kind::Result:
        respond({ ExtensionAPIAnswer::Kind::Result, move(answer.value) });
        break;
    case ExtensionCookiesAnswer::Kind::Error:
        respond({ ExtensionAPIAnswer::Kind::Error, move(answer.value) });
        break;
    case ExtensionCookiesAnswer::Kind::Set: {
        auto* target = jar_of(answer.cookie_json);
        auto stored = target ? set_cookie(*target, answer.cookie_json) : Optional<HTTP::Cookie::Cookie> {};
        auto is_private = target == &jar ? IsPrivate::No : IsPrivate::Yes;
        respond(extension.cookies_set_result(answer.cookie_json, stored.has_value() ? cookie_json(*stored, is_private).serialized() : String {}));
        break;
    }
    case ExtensionCookiesAnswer::Kind::Remove:
        if (auto* target = jar_of(answer.cookie_json))
            remove_cookie(*target, answer.cookie_json);
        respond({ ExtensionAPIAnswer::Kind::Result, move(answer.value) });
        break;
    }
}

void cookie_did_change(HTTP::Cookie::Cookie const& cookie, CookieChange change, IsPrivate is_private)
{
    Optional<String> json;
    auto cause = [&] {
        switch (change.cause) {
        case CookieChange::Cause::Overwrite:
            return "overwrite"sv;
        case CookieChange::Cause::Expired:
            return "expired"sv;
        case CookieChange::Cause::ExpiredOverwrite:
            return "expired_overwrite"sv;
        case CookieChange::Cause::Explicit:
            break;
        }
        return "explicit"sv;
    }();
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->has_cookie_access())
            continue;
        if (!json.has_value())
            json = cookie_json(cookie, is_private).serialized();
        auto arguments = extension->cookie_changed_event(*json, change.removed, cause);
        if (!arguments.has_value())
            continue;
        auto event_name = "cookies.onChanged"_string;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, event_name, *arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

}
