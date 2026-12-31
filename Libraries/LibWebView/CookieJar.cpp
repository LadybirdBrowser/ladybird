/*
 * Copyright (c) 2021-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 * Copyright (c) 2022, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2023, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/IPv4Address.h>
#include <AK/JsonArray.h>
#include <AK/StringBuilder.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibDatabase/Database.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibURL/PublicSuffixData.h>
#include <LibURL/Site.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView {

// For updates to the "Cookies: HTTP State Management Mechanism" RFC, see:
// https://datatracker.ietf.org/doc/draft-ietf-httpbis-rfc6265bis/history/

static constexpr auto DATABASE_SYNCHRONIZATION_TIMER = AK::Duration::from_seconds(30);

static constexpr u32 COOKIES_SCHEMA_BASELINE_VERSION = 1u;
static constexpr u32 COOKIES_SCHEMA_PARTITION_KEY_VERSION = 2u;
static constexpr u32 COOKIES_SCHEMA_HOST_ONLY_KEY_VERSION = 3u;

static CookieStorageKey storage_key_for_cookie(HTTP::Cookie::Cookie const& cookie)
{
    return { cookie.name, cookie.domain, cookie.host_only, cookie.path, cookie.partition_key };
}

// AD-HOC: The partition of the cookies that a context uses for url. See HTTP::Cookie::Cookie::partition_key.
static Utf16String partition_key_for(URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& context)
{
    if (!context.has_value())
        return {};

    // NB: A WebSocket handshake is an HTTP request of the corresponding scheme.
    auto http_url = url;
    if (url.scheme() == "ws"sv)
        http_url.set_scheme("http"_string);
    else if (url.scheme() == "wss"sv)
        http_url.set_scheme("https"_string);

    // NB: Like Chrome, a context with an ancestor of another site is third-party even under its own site.
    if (!context->has_cross_site_ancestor && URL::Site::serialize_for_partitioning(http_url.origin()) == context->top_level_site)
        return {};
    return context->top_level_site;
}

ErrorOr<Database::MigrationOutcome> CookieJar::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    // Shipped migration text is immutable, so the CHECK constraint hardcodes the largest
    // SameSite value instead of deriving it from the enum.
    static_assert(to_underlying(HTTP::Cookie::SameSite::Lax) == 3);

    auto migrations = to_array<Database::Migration>({
        {
            .version = COOKIES_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS Cookies (
                    name TEXT,
                    value TEXT,
                    same_site INTEGER CHECK (same_site >= 0 AND same_site <= 3),
                    creation_time INTEGER,
                    last_access_time INTEGER,
                    expiry_time INTEGER,
                    domain TEXT,
                    path TEXT,
                    secure BOOLEAN,
                    http_only BOOLEAN,
                    host_only BOOLEAN,
                    persistent BOOLEAN,
                    PRIMARY KEY(name, domain, path)
                );
            )#"sv,
        },
        {
            // Cookies set in a third-party context belong to the top-level site they were set under, so the partition
            // key joins the primary key. Existing cookies were set before partitioning and stay first-party cookies.
            .version = COOKIES_SCHEMA_PARTITION_KEY_VERSION,
            .sql = R"#(
                CREATE TABLE PartitionedCookies (
                    name TEXT,
                    value TEXT,
                    same_site INTEGER CHECK (same_site >= 0 AND same_site <= 3),
                    creation_time INTEGER,
                    last_access_time INTEGER,
                    expiry_time INTEGER,
                    domain TEXT,
                    path TEXT,
                    secure BOOLEAN,
                    http_only BOOLEAN,
                    host_only BOOLEAN,
                    persistent BOOLEAN,
                    partition_key TEXT NOT NULL DEFAULT '',
                    PRIMARY KEY(name, domain, path, partition_key)
                );
                INSERT INTO PartitionedCookies (name, value, same_site, creation_time, last_access_time, expiry_time, domain, path, secure, http_only, host_only, persistent)
                    SELECT name, value, same_site, creation_time, last_access_time, expiry_time, domain, path, secure, http_only, host_only, persistent FROM Cookies;
                DROP TABLE Cookies;
                ALTER TABLE PartitionedCookies RENAME TO Cookies;
            )#"sv,
        },
        {
            // A cookie set with a domain attribute equal to the host is distinct from a host-only cookie of that host,
            // so the host-only-flag joins the primary key.
            .version = COOKIES_SCHEMA_HOST_ONLY_KEY_VERSION,
            .sql = R"#(
                CREATE TABLE HostOnlyKeyedCookies (
                    name TEXT,
                    value TEXT,
                    same_site INTEGER CHECK (same_site >= 0 AND same_site <= 3),
                    creation_time INTEGER,
                    last_access_time INTEGER,
                    expiry_time INTEGER,
                    domain TEXT,
                    path TEXT,
                    secure BOOLEAN,
                    http_only BOOLEAN,
                    host_only BOOLEAN,
                    persistent BOOLEAN,
                    partition_key TEXT NOT NULL DEFAULT '',
                    PRIMARY KEY(name, domain, host_only, path, partition_key)
                );
                INSERT INTO HostOnlyKeyedCookies (name, value, same_site, creation_time, last_access_time, expiry_time, domain, path, secure, http_only, host_only, persistent, partition_key)
                    SELECT name, value, same_site, creation_time, last_access_time, expiry_time, domain, path, secure, http_only, host_only, persistent, partition_key FROM Cookies;
                DROP TABLE Cookies;
                ALTER TABLE HostOnlyKeyedCookies RENAME TO Cookies;
            )#"sv,
        },
    });

    return database.migrate("Cookies"sv, migrations, mode);
}

ErrorOr<NonnullOwnPtr<CookieJar>> CookieJar::create(Database::Database& database, PreviousSessionCookies previous_session_cookies)
{
    Statements statements {};

    statements.insert_cookie = TRY(database.prepare_statement("INSERT OR REPLACE INTO Cookies (name, value, same_site, creation_time, last_access_time, expiry_time, domain, path, secure, http_only, host_only, persistent, partition_key) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);"sv));
    statements.delete_cookies_created_since = TRY(database.prepare_statement(R"#(
        DELETE FROM Cookies WHERE creation_time >= ?1 AND (?2 OR domain IN (SELECT value FROM json_each(?3)));
    )#"sv));
    statements.delete_cookies_accessed_since = TRY(database.prepare_statement("DELETE FROM Cookies WHERE last_access_time >= ?;"sv));
    statements.delete_cookie = TRY(database.prepare_statement("DELETE FROM Cookies WHERE name = ? AND domain = ? AND host_only = ? AND path = ? AND partition_key = ?;"sv));
    statements.expire_cookie = TRY(database.prepare_statement("DELETE FROM Cookies WHERE (expiry_time < ?);"sv));
    statements.select_cookies = TRY(database.prepare_statement("SELECT name, value, same_site, creation_time, last_access_time, expiry_time, domain, path, secure, http_only, host_only, persistent, partition_key FROM Cookies WHERE persistent OR ?;"sv));

    return adopt_own(*new CookieJar { PersistedStorage { database, statements, previous_session_cookies } });
}

NonnullOwnPtr<CookieJar> CookieJar::create()
{
    return adopt_own(*new CookieJar { OptionalNone {} });
}

CookieJar::CookieJar(Optional<PersistedStorage> persisted_storage)
    : m_persisted_storage(move(persisted_storage))
{
    if (!m_persisted_storage.has_value())
        return;

    // FIXME: Make cookie retrieval lazy so we don't need to retrieve all cookies up front.
    m_persisted_storage->discard_previous_session_cookies_if_needed();
    auto cookies = m_persisted_storage->select_cookies();
    m_transient_storage.set_cookies(move(cookies));

    m_persisted_storage->synchronization_timer = Core::Timer::create_repeating(
        DATABASE_SYNCHRONIZATION_TIMER,
        [this]() {
            // A write that fails, e.g. while another process holds the database's lock, leaves its cookie and the ones
            // not yet written dirty, and the expired cookies in the database, for the next synchronization to try
            // again. Each write would wait out the busy timeout, so this one stops at the first failure.
            bool write_failed = !m_persisted_storage->discard_previous_session_cookies_if_needed();
            for (auto& [key, cookie] : m_transient_storage.take_dirty_cookies()) {
                if (!write_failed) {
                    auto result = m_persisted_storage->insert_cookie(cookie);
                    if (!result.is_error())
                        continue;
                    dbgln("Failed to save cookies: {}", result.error());
                    write_failed = true;
                }
                m_transient_storage.restore_dirty_cookie(move(key), move(cookie));
            }

            auto now = m_transient_storage.purge_expired_cookies();
            if (write_failed)
                return;
            if (auto result = m_persisted_storage->database->try_execute_statement(m_persisted_storage->statements.expire_cookie, {}, now); result.is_error())
                dbgln("Failed to delete expired cookies: {}", result.error());
        });
    m_persisted_storage->synchronization_timer->start();
}

CookieJar::~CookieJar()
{
    // NB: The jar may outlive what hears of its changes, and the last synchronization below may still remove cookies.
    m_transient_storage.set_on_cookie_change({});

    if (!m_persisted_storage.has_value())
        return;

    m_persisted_storage->synchronization_timer->stop();
    m_persisted_storage->synchronization_timer->on_timeout();
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.8.3
String CookieJar::get_cookie(URL::URL const& url, HTTP::Cookie::Source source, Optional<HTTP::Cookie::PartitionContext> const& context, HTTP::Cookie::SameSiteContext same_site_context, Optional<UnixDateTime>* earliest_expiry)
{
    m_transient_storage.purge_expired_cookies();

    auto cookie_list = get_matching_cookies(url, source, partition_key_for(url, context), same_site_context);

    // 6. Serialize the cookie-list into a cookie-string by processing each cookie in the cookie-list in order:
    StringBuilder builder;

    if (earliest_expiry)
        earliest_expiry->clear();
    for (auto const& cookie : cookie_list) {
        if (earliest_expiry && cookie.persistent)
            *earliest_expiry = min(earliest_expiry->value_or(UnixDateTime::latest()), cookie.expiry_time);

        if (!builder.is_empty())
            builder.append("; "sv);

        // 1. If the cookies' name is not empty, output the cookie's name followed by the %x3D ("=") character.
        if (!cookie.name.is_empty())
            builder.appendff("{}=", cookie.name);

        // 2. If the cookies' value is not empty, output the cookie's value.
        if (!cookie.value.is_empty())
            builder.append(cookie.value);

        // 3. If the cookie was not the last cookie in the cookie-list, output the characters %x3B and %x20 ("; ").
    }

    return MUST(builder.to_string());
}

void CookieJar::set_cookie(URL::URL const& url, HTTP::Cookie::ParsedCookie const& parsed_cookie, HTTP::Cookie::Source source, Optional<HTTP::Cookie::PartitionContext> const& context, HTTP::Cookie::SameSiteContext same_site_context)
{
    (void)set_cookie_and_return_it(url, parsed_cookie, source, context, same_site_context);
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.7
Optional<HTTP::Cookie::Cookie> CookieJar::set_cookie_and_return_it(URL::URL const& url, HTTP::Cookie::ParsedCookie const& parsed_cookie, HTTP::Cookie::Source source, Optional<HTTP::Cookie::PartitionContext> const& context, HTTP::Cookie::SameSiteContext same_site_context)
{
    // 1. A user agent MAY ignore a received cookie in its entirety. See Section 5.3.

    // 2. If cookie-name is empty and cookie-value is empty, abort this algorithm and ignore the cookie entirely.
    if (parsed_cookie.name.is_empty() && parsed_cookie.value.is_empty())
        return {};

    // 3. If the cookie-name or the cookie-value contains a %x00-08 / %x0A-1F / %x7F character (CTL characters excluding
    //    HTAB), abort this algorithm and ignore the cookie entirely.
    if (HTTP::Cookie::cookie_contains_invalid_control_character(parsed_cookie.name))
        return {};
    if (HTTP::Cookie::cookie_contains_invalid_control_character(parsed_cookie.value))
        return {};

    // 4. If the sum of the lengths of cookie-name and cookie-value is more than 4096 octets, abort this algorithm and
    //    ignore the cookie entirely.
    if (parsed_cookie.name.byte_count() + parsed_cookie.value.byte_count() > 4096)
        return {};

    // 5. Create a new cookie with name cookie-name, value cookie-value. Set the creation-time and the last-access-time
    //    to the current date and time.
    HTTP::Cookie::Cookie cookie { parsed_cookie.name, parsed_cookie.value };
    cookie.creation_time = UnixDateTime::now();
    cookie.last_access_time = cookie.creation_time;
    cookie.partition_key = partition_key_for(url, context);

    // 6. If the cookie-attribute-list contains an attribute with an attribute-name of "Max-Age":
    if (parsed_cookie.expiry_time_from_max_age_attribute.has_value()) {
        // 1. Set the cookie's persistent-flag to true.
        cookie.persistent = true;

        // 2. Set the cookie's expiry-time to attribute-value of the last attribute in the cookie-attribute-list with
        //    an attribute-name of "Max-Age".
        cookie.expiry_time = parsed_cookie.expiry_time_from_max_age_attribute.value();
    }
    // Otherwise, if the cookie-attribute-list contains an attribute with an attribute-name of "Expires" (and does not
    // contain an attribute with an attribute-name of "Max-Age"):
    else if (parsed_cookie.expiry_time_from_expires_attribute.has_value()) {
        // 1. Set the cookie's persistent-flag to true.
        cookie.persistent = true;

        // 2. Set the cookie's expiry-time to attribute-value of the last attribute in the cookie-attribute-list with
        //    an attribute-name of "Expires".
        cookie.expiry_time = parsed_cookie.expiry_time_from_expires_attribute.value();
    }
    // Otherwise:
    else {
        // 1. Set the cookie's persistent-flag to false.
        cookie.persistent = false;

        // 2. Set the cookie's expiry-time to the latest representable date.
        cookie.expiry_time = UnixDateTime::from_unix_time_parts(3000, 1, 1, 0, 0, 0, 0);
    }

    String domain_attribute;

    // 7. If the cookie-attribute-list contains an attribute with an attribute-name of "Domain":
    if (parsed_cookie.domain.has_value()) {
        // 1. Let the domain-attribute be the attribute-value of the last attribute in the cookie-attribute-list with
        //    both an attribute-name of "Domain" and an attribute-value whose length is no more than 1024 octets. (Note
        //    that a leading %x2E ("."), if present, is ignored even though that character is not permitted.)
        if (parsed_cookie.domain->byte_count() <= 1024)
            domain_attribute = parsed_cookie.domain.value();
    }
    // Otherwise:
    else {
        // 1. Let the domain-attribute be the empty string.
    }

    // 8. If the domain-attribute contains a character that is not in CHAR, abort this algorithm and ignore the cookie
    //    entirely.
    if (!domain_attribute.is_ascii())
        return {};

    auto request_host_canonical = HTTP::Cookie::canonicalize_domain(url);
    if (!request_host_canonical.has_value())
        return {};

    // 9. If the user agent is configured to reject "public suffixes" and the domain-attribute is a public suffix:
    if (URL::PublicSuffixData::is_matching_public_suffix(domain_attribute, URL::PublicSuffixData::IncludeStarRule::Yes)) {
        // 1. Let request-host-canonical be the canonicalized request-host.
        // 2. If request-host fails to be canonicalized then abort this algorithm and ignore the cookie entirely.

        // 3. If the domain-attribute is identical to the request-host-canonical:
        if (domain_attribute == *request_host_canonical) {
            // 1. Let the domain-attribute be the empty string.
            domain_attribute = String {};
        }
        // Otherwise:
        else {
            // 1. Abort this algorithm and ignore the cookie entirely.
            return {};
        }
    }

    // 10. If the domain-attribute is non-empty:
    if (!domain_attribute.is_empty()) {
        // 1. If request-host-canonical does not domain-match (see Section 5.1.3) the domain-attribute:
        if (!HTTP::Cookie::domain_matches(*request_host_canonical, domain_attribute)) {
            // 1. Abort this algorithm and ignore the cookie entirely.
            return {};
        }
        // Otherwise:
        else {
            // 1. Set the cookie's host-only-flag to false.
            cookie.host_only = false;

            // 2. Set the cookie's domain to the domain-attribute.
            cookie.domain = move(domain_attribute);
        }
    }
    // Otherwise:
    else {
        // 1. Set the cookie's host-only-flag to true.
        cookie.host_only = true;

        // 2. Set the cookie's domain to request-host-canonical.
        cookie.domain = request_host_canonical.release_value();
    }

    // 11. If the cookie-attribute-list contains an attribute with an attribute-name of "Path", set the cookie's path to
    //     attribute-value of the last attribute in the cookie-attribute-list with both an attribute-name of "Path" and
    //     an attribute-value whose length is no more than 1024 octets. Otherwise, set the cookie's path to the
    //     default-path of the request-uri.
    if (parsed_cookie.path.has_value()) {
        if (parsed_cookie.path->byte_count() <= 1024)
            cookie.path = parsed_cookie.path.value();
    } else {
        cookie.path = HTTP::Cookie::default_path(url);
    }

    // 12. If the cookie-attribute-list contains an attribute with an attribute-name of "Secure", set the cookie's
    //     secure-only-flag to true. Otherwise, set the cookie's secure-only-flag to false.
    cookie.secure = parsed_cookie.secure_attribute_present;

    // 13. If the request-uri does not denote a "secure" connection (as defined by the user agent), and the cookie's
    //     secure-only-flag is true, then abort these steps and ignore the cookie entirely.
    if (cookie.secure && !HTTP::Cookie::denotes_secure_connection(url))
        return {};

    // 14. If the cookie-attribute-list contains an attribute with an attribute-name of "HttpOnly", set the cookie's
    //     http-only-flag to true. Otherwise, set the cookie's http-only-flag to false.
    cookie.http_only = parsed_cookie.http_only_attribute_present;

    // 15. If the cookie was received from a "non-HTTP" API and the cookie's http-only-flag is true, abort this
    //     algorithm and ignore the cookie entirely.
    if (source != HTTP::Cookie::Source::Http && cookie.http_only)
        return {};

    // 16. If the cookie's secure-only-flag is false, and the request-uri does not denote a "secure" connection, then
    //     abort this algorithm and ignore the cookie entirely if the cookie store contains one or more cookies that
    //     meet all of the following criteria:
    if (!cookie.secure && !HTTP::Cookie::denotes_secure_connection(url)) {
        auto ignore_cookie = false;

        m_transient_storage.for_each_cookie([&](HTTP::Cookie::Cookie const& old_cookie) {
            // NB: Cookies of other partitions are never sent along with this one, so it does not shadow them.
            if (old_cookie.partition_key != cookie.partition_key)
                return IterationDecision::Continue;

            // 1. Their name matches the name of the newly-created cookie.
            if (old_cookie.name != cookie.name)
                return IterationDecision::Continue;

            // 2. Their secure-only-flag is true.
            if (!old_cookie.secure)
                return IterationDecision::Continue;

            // 3. Their domain domain-matches (see Section 5.1.3) the domain of the newly-created cookie, or vice-versa.
            if (!HTTP::Cookie::domain_matches(old_cookie.domain, cookie.domain) && !HTTP::Cookie::domain_matches(cookie.domain, old_cookie.domain))
                return IterationDecision::Continue;

            // 4. The path of the newly-created cookie path-matches the path of the existing cookie.
            if (!HTTP::Cookie::path_matches(cookie.path, old_cookie.path))
                return IterationDecision::Continue;

            ignore_cookie = true;
            return IterationDecision::Break;
        });

        if (ignore_cookie)
            return {};
    }

    // 17. If the cookie-attribute-list contains an attribute with an attribute-name of "SameSite", and an
    //     attribute-value of "Strict", "Lax", or "None", set the cookie's same-site-flag to the attribute-value of the
    //     last attribute in the cookie-attribute-list with an attribute-name of "SameSite". Otherwise, set the cookie's
    //     same-site-flag to "Default".
    cookie.same_site = parsed_cookie.same_site_attribute;

    // 18. If the cookie's same-site-flag is not "None":
    if (cookie.same_site != HTTP::Cookie::SameSite::None) {
        // 1. If the cookie was received from a "non-HTTP" API, and the API was called from a navigable's active
        //    document whose "site for cookies" is not same-site with the top-level origin, then abort this algorithm
        //    and ignore the newly created cookie entirely.
        if (source != HTTP::Cookie::Source::Http && same_site_context.status == HTTP::Cookie::SameSiteStatus::CrossSite)
            return {};

        // 2. If the cookie was received from a "same-site" request (as defined in Section 5.2), skip the remaining
        //    substeps and continue processing the cookie.
        // AD-HOC: A same-site non-HTTP write also continues here.

        // 3. If the cookie was received from a request which is navigating a top-level traversable [HTML] (e.g. if
        //    the request's "reserved client" is either null or an environment whose "target browsing context"'s
        //    navigable is a top-level traversable), skip the remaining substeps and continue processing the cookie.

        // Note: Top-level navigations can create a cookie with any SameSite value, even if the new cookie wouldn't
        // have been sent along with the request had it already existed prior to the navigation.

        // 4. Abort this algorithm and ignore the newly created cookie entirely.
        if (same_site_context.status == HTTP::Cookie::SameSiteStatus::CrossSite && !same_site_context.is_top_level_navigation)
            return {};
    }

    // 19. If the cookie's "same-site-flag" is "None", abort this algorithm and ignore the cookie entirely unless the
    //     cookie's secure-only-flag is true.
    if (cookie.same_site == HTTP::Cookie::SameSite::None && !cookie.secure)
        return {};

    auto has_case_insensitive_prefix = [&](StringView value, StringView prefix) {
        if (value.length() < prefix.length())
            return false;

        value = value.substring_view(0, prefix.length());
        return value.equals_ignoring_ascii_case(prefix);
    };

    // 20. If the cookie-name begins with a case-insensitive match for the string "__Secure-", abort this algorithm and
    //     ignore the cookie entirely unless the cookie's secure-only-flag is true.
    if (has_case_insensitive_prefix(cookie.name, "__Secure-"sv) && !cookie.secure)
        return {};

    if (has_case_insensitive_prefix(cookie.name, "__Http-"sv) && (!cookie.secure || !cookie.http_only))
        return {};

    if (has_case_insensitive_prefix(cookie.name, "__Host-Http-"sv)
        && (!cookie.secure || !cookie.http_only || !cookie.host_only || parsed_cookie.path != "/"sv))
        return {};

    // 21. If the cookie-name begins with a case-insensitive match for the string "__Host-", abort this algorithm and
    //     ignore the cookie entirely unless the cookie meets all the following criteria:
    if (has_case_insensitive_prefix(cookie.name, "__Host-"sv)) {
        // 1. The cookie's secure-only-flag is true.
        if (!cookie.secure)
            return {};

        // 2. The cookie's host-only-flag is true.
        if (!cookie.host_only)
            return {};

        // 3. The cookie-attribute-list contains an attribute with an attribute-name of "Path", and the cookie's path is /.
        if (parsed_cookie.path != "/"sv)
            return {};
    }

    // 22. If the cookie-name is empty and either of the following conditions are true, abort this algorithm and ignore
    //     the cookie entirely:
    if (cookie.name.is_empty()) {
        // * the cookie-value begins with a case-insensitive match for the string "__Secure-"
        if (has_case_insensitive_prefix(cookie.value, "__Secure-"sv))
            return {};

        if (has_case_insensitive_prefix(cookie.value, "__Http-"sv))
            return {};

        // * the cookie-value begins with a case-insensitive match for the string "__Host-"
        if (has_case_insensitive_prefix(cookie.value, "__Host-"sv))
            return {};
    }

    auto key = storage_key_for_cookie(cookie);

    // 23. If the cookie store contains a cookie with the same name, domain, host-only-flag, and path as the
    //     newly-created cookie:
    if (auto const& old_cookie = m_transient_storage.get_cookie(key); old_cookie.has_value()) {
        // 1. Let old-cookie be the existing cookie with the same name, domain, host-only-flag, and path as the
        //    newly-created cookie. (Notice that this algorithm maintains the invariant that there is at most one such
        //    cookie.)

        // 2. If the newly-created cookie was received from a "non-HTTP" API and the old-cookie's http-only-flag is true,
        //    abort this algorithm and ignore the newly created cookie entirely.
        if (source != HTTP::Cookie::Source::Http && old_cookie->http_only)
            return {};

        // 3. Update the creation-time of the newly-created cookie to match the creation-time of the old-cookie.
        // AD-HOC: A cookie with a new value keeps its own creation-time, so that "Lax-allowing-unsafe" enforcement
        //         treats it as recently created.
        if (cookie.value == old_cookie->value)
            cookie.creation_time = old_cookie->creation_time;
        // A clock rollback must not move this cookie out of a pending timed clear.
        cookie.last_access_time = max(cookie.last_access_time, old_cookie->last_access_time);

        // 4. Remove the old-cookie from the cookie store.
        // NOTE: Rather than deleting then re-inserting this cookie, we update it in-place.
    }

    // 24. Insert the newly-created cookie into the cookie store.
    auto stored_cookie = cookie;
    m_transient_storage.set_cookie(move(key), move(cookie), CookieChange::Cause::ExpiredOverwrite);

    m_transient_storage.purge_expired_cookies();
    return stored_cookie;
}

// This is based on store_cookie() below, however the whole ParsedCookie->Cookie conversion is skipped.
void CookieJar::update_cookie(HTTP::Cookie::Cookie cookie)
{
    auto key = storage_key_for_cookie(cookie);

    // 23. If the cookie store contains a cookie with the same name, domain, host-only-flag, and path as the
    //     newly-created cookie:
    if (auto const& old_cookie = m_transient_storage.get_cookie(key); old_cookie.has_value()) {
        // 3. Update the creation-time of the newly-created cookie to match the creation-time of the old-cookie.
        cookie.creation_time = old_cookie->creation_time;

        // 4. Remove the old-cookie from the cookie store.
        // NOTE: Rather than deleting then re-inserting this cookie, we update it in-place.
    }

    // 24. Insert the newly-created cookie into the cookie store.
    m_transient_storage.set_cookie(move(key), move(cookie));

    m_transient_storage.purge_expired_cookies();
}

ErrorOr<void> CookieJar::set_cookie_from_devtools(URL::URL const& url, Optional<CookieStorageKey> old_key, HTTP::Cookie::Cookie cookie)
{
    auto new_key = storage_key_for_cookie(cookie);
    auto parsed_cookie = TRY(HTTP::Cookie::parse_cookie(cookie));
    // NB: DevTools edits a cookie in its own partition.
    if (cookie.partition_key.is_empty())
        set_cookie(url, parsed_cookie, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site());
    else
        set_cookie(url, parsed_cookie, HTTP::Cookie::Source::Http, HTTP::Cookie::PartitionContext { cookie.partition_key, true }, HTTP::Cookie::SameSiteContext::same_site());

    if (old_key.has_value() && *old_key != new_key)
        delete_cookie(*old_key);

    return {};
}

bool CookieJar::delete_cookie(CookieStorageKey const& key)
{
    auto cookie = m_transient_storage.get_cookie(key);
    if (!cookie.has_value())
        return false;

    auto expired_cookie = *cookie;
    expired_cookie.expiry_time = UnixDateTime::earliest();
    expired_cookie.persistent = true;
    update_cookie(move(expired_cookie));
    return true;
}

void CookieJar::dump_cookies()
{
    StringBuilder builder;

    m_transient_storage.for_each_cookie([&](auto const& cookie) {
        static constexpr auto key_color = "\033[34;1m"sv;
        static constexpr auto attribute_color = "\033[33m"sv;
        static constexpr auto no_color = "\033[0m"sv;

        builder.appendff("{}{}{} - ", key_color, cookie.name, no_color);
        builder.appendff("{}{}{} - ", key_color, cookie.domain, no_color);
        builder.appendff("{}{}{}\n", key_color, cookie.path, no_color);

        builder.appendff("\t{}Value{} = {}\n", attribute_color, no_color, cookie.value);
        builder.appendff("\t{}CreationTime{} = {}\n", attribute_color, no_color, cookie.creation_time_to_string());
        builder.appendff("\t{}LastAccessTime{} = {}\n", attribute_color, no_color, cookie.last_access_time_to_string());
        builder.appendff("\t{}ExpiryTime{} = {}\n", attribute_color, no_color, cookie.expiry_time_to_string());
        builder.appendff("\t{}Secure{} = {:s}\n", attribute_color, no_color, cookie.secure);
        builder.appendff("\t{}HttpOnly{} = {:s}\n", attribute_color, no_color, cookie.http_only);
        builder.appendff("\t{}HostOnly{} = {:s}\n", attribute_color, no_color, cookie.host_only);
        builder.appendff("\t{}Persistent{} = {:s}\n", attribute_color, no_color, cookie.persistent);
        builder.appendff("\t{}SameSite{} = {:s}\n", attribute_color, no_color, HTTP::Cookie::same_site_to_string(cookie.same_site));
    });

    dbgln("{} cookies stored\n{}", m_transient_storage.size(), builder.string_view());
}

Vector<HTTP::Cookie::Cookie> CookieJar::get_all_cookies()
{
    // NB: Purging first tells of the cookies that expired since the last purge, as a jar in memory has no purge timer.
    m_transient_storage.purge_expired_cookies();

    Vector<HTTP::Cookie::Cookie> cookies;
    cookies.ensure_capacity(m_transient_storage.size());

    m_transient_storage.for_each_cookie([&](auto const& cookie) {
        cookies.unchecked_append(cookie);
    });

    return cookies;
}

// https://w3c.github.io/webdriver/#dfn-associated-cookies
Vector<HTTP::Cookie::Cookie> CookieJar::get_all_cookies_webdriver(URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& context)
{
    // NB: WebDriver drives top-level documents, which use first-party cookies. Tests may look at cookies from the
    //     context of another top-level site.
    return get_matching_cookies(url, HTTP::Cookie::Source::Http, partition_key_for(url, context), HTTP::Cookie::SameSiteContext::same_site(), MatchingCookiesSpecMode::WebDriver);
}

Vector<HTTP::Cookie::Cookie> CookieJar::get_all_cookies_cookiestore(URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& context, HTTP::Cookie::SameSiteContext same_site_context)
{
    return get_matching_cookies(url, HTTP::Cookie::Source::NonHttp, partition_key_for(url, context), same_site_context);
}

Optional<HTTP::Cookie::Cookie> CookieJar::get_named_cookie(URL::URL const& url, StringView name)
{
    auto cookie_list = get_matching_cookies(url, HTTP::Cookie::Source::Http, {}, HTTP::Cookie::SameSiteContext::same_site(), MatchingCookiesSpecMode::WebDriver);

    for (auto const& cookie : cookie_list) {
        if (cookie.name == name)
            return cookie;
    }

    return {};
}

void CookieJar::expire_cookies_with_time_offset(AK::Duration offset)
{
    m_transient_storage.purge_expired_cookies(offset);
}

void CookieJar::delete_all_cookies(URL::URL const& url)
{
    for (auto& cookie : get_all_cookies_webdriver(url)) {
        cookie.expiry_time = UnixDateTime::earliest();
        update_cookie(move(cookie));
    }
}

ErrorOr<void> CookieJar::remove_cookies_created_since(UnixDateTime since, Optional<HashTable<String>> const& domains)
{
    m_transient_storage.purge_expired_cookies();
    return m_transient_storage.remove_cookies_since(CookieTime::Creation, since, domains, m_persisted_storage.has_value() ? &*m_persisted_storage : nullptr);
}

ErrorOr<void> CookieJar::expire_cookies_accessed_since(UnixDateTime since)
{
    TRY(m_transient_storage.remove_cookies_since(CookieTime::LastAccess, since, {}, m_persisted_storage.has_value() ? &*m_persisted_storage : nullptr));
    m_transient_storage.purge_expired_cookies();
    return {};
}

Requests::CacheSizes CookieJar::estimate_storage_size_accessed_since(UnixDateTime since) const
{
    return m_transient_storage.estimate_storage_size_accessed_since(since);
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.8.3
Vector<HTTP::Cookie::Cookie> CookieJar::get_matching_cookies(URL::URL const& url, HTTP::Cookie::Source source, Utf16String const& partition_key, HTTP::Cookie::SameSiteContext same_site_context, MatchingCookiesSpecMode mode)
{
    auto now = UnixDateTime::now();

    // 1. Let retrieval-host-canonical be the canonicalized host of the retrieval's URI.
    auto retrieval_host_canonical = HTTP::Cookie::canonicalize_domain(url);

    // 2. If the host of the retrieval's URI fails to be canonicalized then abort this algorithm.
    if (!retrieval_host_canonical.has_value())
        return {};

    // 3. Let cookie-list be the set of cookies from the cookie store that meets all of the following requirements:
    Vector<HTTP::Cookie::Cookie> cookie_list;

    m_transient_storage.for_each_cookie([&](HTTP::Cookie::Cookie& cookie) {
        if (cookie.partition_key != partition_key)
            return;
        if (!HTTP::Cookie::cookie_matches_url(cookie, url, *retrieval_host_canonical, source, same_site_context, m_lax_allowing_unsafe))
            return;

        // NOTE: The WebDriver spec expects only step 1 above to be executed to match cookies.
        if (mode == MatchingCookiesSpecMode::WebDriver) {
            cookie_list.append(cookie);
            return;
        }

        // 5. Update the last-access-time of each cookie in the cookie-list to the current date and time.
        // NOTE: We do this first so that both our internal storage and cookie-list are updated.
        cookie.last_access_time = max(cookie.last_access_time, now);

        // 4. The user agent SHOULD sort the cookie-list in the following order:
        auto cookie_path_length = cookie.path.bytes().size();
        auto cookie_creation_time = cookie.creation_time;

        cookie_list.insert_before_matching(cookie, [cookie_path_length, cookie_creation_time](auto const& entry) {
            // * Cookies with longer paths are listed before cookies with shorter paths.
            if (cookie_path_length > entry.path.bytes().size()) {
                return true;
            }

            // * Among cookies that have equal-length path fields, cookies with earlier creation-times are listed
            //   before cookies with later creation-times.
            if (cookie_path_length == entry.path.bytes().size()) {
                if (cookie_creation_time < entry.creation_time)
                    return true;
            }

            return false;
        });
    });

    if (mode != MatchingCookiesSpecMode::WebDriver)
        m_transient_storage.purge_expired_cookies();

    return cookie_list;
}

void CookieJar::TransientStorage::set_cookies(Cookies cookies)
{
    m_cookies = move(cookies);
    purge_expired_cookies();
}

void CookieJar::TransientStorage::set_cookie(CookieStorageKey key, HTTP::Cookie::Cookie cookie, CookieChange::Cause cause_of_removal_by_expired_cookie)
{
    auto now = UnixDateTime::now();

    // AD-HOC: Skip adding immediately-expiring cookies (i.e., only allow updating to immediately-expiring) to prevent
    //         firing deletion events for them.
    //         Spec issue: https://github.com/whatwg/cookiestore/issues/282
    if (cookie.expiry_time < now && !m_cookies.contains(key))
        return;

    // NB: An expired cookie that replaces one removes it now, so the change is told now, rather than as an expiry once
    //     the cookie is purged, which purge_expired_cookies() tells apart by this expiry time.
    if (cookie.expiry_time < now) {
        if (auto const& old_cookie = *m_cookies.get(key); m_on_cookie_change && old_cookie.expiry_time != UnixDateTime::earliest())
            m_on_cookie_change(old_cookie, { .removed = true, .cause = old_cookie.expiry_time < now ? CookieChange::Cause::Expired : cause_of_removal_by_expired_cookie });
        cookie.expiry_time = UnixDateTime::earliest();
    }

    auto cookie_changed = true;
    Optional<HTTP::Cookie::Cookie> replaced_cookie;
    if (cookie.expiry_time >= now) {
        if (auto old_cookie = m_cookies.get(key); old_cookie.has_value()) {
            replaced_cookie = *old_cookie;

            // AD-HOC: Overwriting a cookie with an identical one is not a cookie change, as in other engines.
            cookie_changed = old_cookie->value != cookie.value
                || old_cookie->same_site != cookie.same_site
                || old_cookie->expiry_time != cookie.expiry_time
                || old_cookie->secure != cookie.secure
                || old_cookie->http_only != cookie.http_only
                || old_cookie->persistent != cookie.persistent;
        }
    }

    auto cookie_for_notification = cookie;
    m_cookies.set(key, cookie);
    m_dirty_cookies.set(move(key), move(cookie));

    // We skip notifying about updating expired cookies, as they will be notified as being
    // expired immediately after instead.
    if (cookie_for_notification.expiry_time >= now && cookie_changed) {
        if (m_on_cookie_change) {
            // NB: A cookie that expired before the purge that would have removed it counts as expired.
            if (replaced_cookie.has_value())
                m_on_cookie_change(*replaced_cookie, { .removed = true, .cause = replaced_cookie->expiry_time < now ? CookieChange::Cause::Expired : CookieChange::Cause::Overwrite });
            m_on_cookie_change(cookie_for_notification, { .removed = false, .cause = CookieChange::Cause::Explicit });
        }
        send_cookie_changed_notifications({ { CookieEntry { {}, move(cookie_for_notification) } } });
    }
}

void CookieJar::TransientStorage::restore_dirty_cookie(CookieStorageKey key, HTTP::Cookie::Cookie cookie)
{
    // A cookie that changed again since it was taken is dirty already, and in its newer state.
    m_dirty_cookies.ensure(move(key), [&] { return move(cookie); });
}

Optional<HTTP::Cookie::Cookie const&> CookieJar::TransientStorage::get_cookie(CookieStorageKey const& key)
{
    return m_cookies.get(key);
}

UnixDateTime CookieJar::TransientStorage::purge_expired_cookies(Optional<AK::Duration> offset)
{
    auto now = UnixDateTime::now();
    if (offset.has_value()) {
        now += *offset;

        for (auto& cookie : m_dirty_cookies)
            cookie.value.expiry_time -= *offset;
    }

    auto is_expired = [&](auto const&, auto const& cookie) { return cookie.expiry_time < now; };

    if (auto removed_entries = m_cookies.take_all_matching(is_expired); !removed_entries.is_empty()) {
        // NB: A cookie that expires at the earliest time was removed on purpose, which was told then.
        if (m_on_cookie_change) {
            for (auto const& entry : removed_entries) {
                if (entry.value.expiry_time != UnixDateTime::earliest())
                    m_on_cookie_change(entry.value, { .removed = true, .cause = CookieChange::Cause::Expired });
            }
        }
        send_cookie_changed_notifications(removed_entries);
    }

    return now;
}

ErrorOr<void> CookieJar::TransientStorage::remove_cookies_since(CookieTime time, UnixDateTime since, Optional<HashTable<String>> const& domains, PersistedStorage* storage)
{
    VERIFY(time == CookieTime::Creation || !domains.has_value());
    auto matches = [&](CookieStorageKey const& key, HTTP::Cookie::Cookie const& cookie) {
        auto timestamp = time == CookieTime::Creation ? cookie.creation_time : cookie.last_access_time;
        return timestamp >= since && (!domains.has_value() || domains->contains(key.domain));
    };
    auto pending_deletion = [&](CookieStorageKey const& key, HTTP::Cookie::Cookie const& cookie) {
        return !m_cookies.contains(key) && matches(key, cookie);
    };

    // Commit before dropping dirty cookies or telling observers, so a failed removal can be retried.
    if (storage) {
        TRY(storage->database->transaction([&]() -> ErrorOr<void> {
            if (time == CookieTime::LastAccess) {
                TRY(storage->database->try_execute_statement(storage->statements.delete_cookies_accessed_since, {}, since));
            } else {
                JsonArray domain_list;
                if (domains.has_value()) {
                    for (auto const& domain : *domains)
                        TRY(domain_list.append(domain));
                }
                TRY(storage->database->try_execute_statement(storage->statements.delete_cookies_created_since, {}, since, !domains.has_value(), domain_list.serialized()));
            }
            if (since == UnixDateTime::earliest())
                return {};

            // A replacement or a read can put a cookie in range while its row on disk predates the cutoff.
            // Reads update the live cookie's access time without marking it dirty.
            auto delete_key = [&](CookieStorageKey const& key) {
                return storage->database->try_execute_statement(storage->statements.delete_cookie, {}, key.name, key.domain, key.host_only, key.path, key.partition_key);
            };
            for (auto const& [key, cookie] : m_cookies) {
                if (matches(key, cookie) && (time == CookieTime::LastAccess || m_dirty_cookies.contains(key)))
                    TRY(delete_key(key));
            }
            for (auto const& [key, cookie] : m_dirty_cookies) {
                if (pending_deletion(key, cookie))
                    TRY(delete_key(key));
            }
            return {};
        }));
    }

    m_dirty_cookies.remove_all_matching(pending_deletion);
    auto removed = m_cookies.take_all_matching(matches);
    for (auto const& entry : removed)
        m_dirty_cookies.remove(entry.key);
    if (removed.is_empty())
        return {};
    for (auto& entry : removed) {
        if (m_on_cookie_change)
            m_on_cookie_change(entry.value, { .removed = true, .cause = CookieChange::Cause::Explicit });
        entry.value.expiry_time = UnixDateTime::earliest();
    }
    send_cookie_changed_notifications(removed);
    return {};
}

Requests::CacheSizes CookieJar::TransientStorage::estimate_storage_size_accessed_since(UnixDateTime since) const
{
    Requests::CacheSizes sizes;

    for (auto const& [key, value] : m_cookies) {
        auto size = key.name.byte_count() + key.domain.byte_count() + key.path.byte_count() + value.value.byte_count();
        sizes.total += size;

        if (value.last_access_time >= since)
            sizes.since_requested_time += size;
    }

    return sizes;
}

void CookieJar::TransientStorage::send_cookie_changed_notifications(ReadonlySpan<CookieEntry> cookies)
{
    HashTable<String> changed_domains;
    for (auto const& cookie : cookies)
        changed_domains.set(cookie.value.domain);

    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        // Resetting private browsing can leave views from two different private sessions alive.
        auto const& jar = view.session().cookie_jar;
        if (!jar || &jar->m_transient_storage != this)
            return IterationDecision::Continue;

        view.invalidate_document_cookie_versions(changed_domains);

        auto retrieval_host_canonical = HTTP::Cookie::canonicalize_domain(view.url());
        if (!retrieval_host_canonical.has_value())
            return IterationDecision::Continue;

        Vector<HTTP::Cookie::Cookie> page_cookies;
        Vector<HTTP::Cookie::Cookie> host_cookies;

        auto document_may_use_cookies = false;
        if (view.has_traversable()) {
            auto const& origin = view.traversable().active_document().origin();
            document_may_use_cookies = !origin.is_opaque() && view.url().origin().is_same_origin(origin);
        }

        for (auto const& cookie : cookies) {
            // NB: Changes go to the view's top-level document, a first-party context for its URL, which never sees the
            //     cookies set in third-party contexts. A document whose origin is opaque or not that of the URL gets
            //     none, as the URL's cookies are not its own.
            if (document_may_use_cookies && cookie.value.partition_key.is_empty() && HTTP::Cookie::cookie_matches_url(cookie.value, view.url(), *retrieval_host_canonical, HTTP::Cookie::Source::NonHttp, HTTP::Cookie::SameSiteContext::same_site(), HTTP::Cookie::LaxAllowingUnsafe::No))
                page_cookies.append(cookie.value);

            if (cookie.value.host_only) {
                if (cookie.value.domain == *retrieval_host_canonical)
                    host_cookies.append(cookie.value);
            } else if (HTTP::Cookie::domain_matches(*retrieval_host_canonical, cookie.value.domain)) {
                host_cookies.append(cookie.value);
            }
        }

        view.notify_cookies_changed(page_cookies, host_cookies);
        return IterationDecision::Continue;
    });
}

ErrorOr<void> CookieJar::PersistedStorage::insert_cookie(HTTP::Cookie::Cookie const& cookie)
{
    return database->try_execute_statement(
        statements.insert_cookie,
        {},
        cookie.name,
        cookie.value,
        to_underlying(cookie.same_site),
        cookie.creation_time,
        cookie.last_access_time,
        cookie.expiry_time,
        cookie.domain,
        cookie.path,
        cookie.secure,
        cookie.http_only,
        cookie.host_only,
        cookie.persistent,
        cookie.partition_key);
}

static HTTP::Cookie::Cookie parse_cookie(Database::Database& database, Database::StatementID statement_id)
{
    int column = 0;
    auto convert_text = [&](auto& field) { field = database.result_column<String>(statement_id, column++); };
    auto convert_bool = [&](auto& field) { field = database.result_column<bool>(statement_id, column++); };
    auto convert_time = [&](auto& field) { field = database.result_column<UnixDateTime>(statement_id, column++); };

    auto convert_same_site = [&](auto& field) {
        auto same_site = database.result_column<UnderlyingType<HTTP::Cookie::SameSite>>(statement_id, column++);
        field = static_cast<HTTP::Cookie::SameSite>(same_site);
    };

    HTTP::Cookie::Cookie cookie;
    convert_text(cookie.name);
    convert_text(cookie.value);
    convert_same_site(cookie.same_site);
    convert_time(cookie.creation_time);
    convert_time(cookie.last_access_time);
    convert_time(cookie.expiry_time);
    convert_text(cookie.domain);
    convert_text(cookie.path);
    convert_bool(cookie.secure);
    convert_bool(cookie.http_only);
    convert_bool(cookie.host_only);
    convert_bool(cookie.persistent);
    cookie.partition_key = database.result_column<Utf16String>(statement_id, column++);

    return cookie;
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.7
bool CookieJar::PersistedStorage::discard_previous_session_cookies_if_needed()
{
    if (previous_session_cookies != PreviousSessionCookies::Discard)
        return true;

    // When "the current session is over" (as defined by the user agent), the user agent MUST remove from the cookie
    // store all cookies with the persistent-flag set to false.
    if (auto result = database->execute_raw("DELETE FROM Cookies WHERE NOT persistent;"); result.is_error()) {
        dbgln("Failed to delete session cookies: {}", result.error());
        return false;
    }
    previous_session_cookies = PreviousSessionCookies::Ignore;
    return true;
}

CookieJar::TransientStorage::Cookies CookieJar::PersistedStorage::select_cookies()
{
    HashMap<CookieStorageKey, HTTP::Cookie::Cookie> cookies;

    database->execute_statement(
        statements.select_cookies,
        [&](auto statement_id) -> ErrorOr<void> {
            auto cookie = parse_cookie(database, statement_id);

            auto key = storage_key_for_cookie(cookie);
            cookies.set(move(key), move(cookie));
            return {};
        },
        previous_session_cookies == PreviousSessionCookies::Restore);

    return cookies;
}

}
