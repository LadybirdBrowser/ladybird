/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/Authentication.h>
#include <LibWebView/AuthenticationStore.h>

namespace WebView {

static constexpr size_t MAXIMUM_ENTRY_COUNT = 256;
static constexpr size_t MAXIMUM_ENTRY_COUNT_OF_A_TOP_LEVEL_SITE = 32;
static constexpr size_t MAXIMUM_DIRECTORY_COUNT_OF_AN_ENTRY = 16;

static String directory_of(URL::URL const& url)
{
    auto path = url.serialize_path();
    auto last_slash = path.find_last('/');
    if (!last_slash.has_value())
        return "/"_string;
    return MUST(String::from_utf8(path.substring_view(0, *last_slash + 1)));
}

AuthenticationStore::Credentials AuthenticationStore::credentials_of(URL::URL const& url)
{
    return { URL::percent_decode(url.username()), URL::percent_decode(url.password()) };
}

void AuthenticationStore::Entry::add_directory_of(URL::URL const& url)
{
    auto directory = directory_of(url);
    for (auto const& existing : directories) {
        if (directory.starts_with_bytes(existing))
            return;
    }
    directories.remove_all_matching([&](auto const& existing) { return existing.starts_with_bytes(directory); });
    if (directories.size() >= MAXIMUM_DIRECTORY_COUNT_OF_AN_ENTRY)
        directories.remove(0);
    directories.append(move(directory));
}

static size_t length_of_the_covering_directory(Vector<String> const& entry_directories, String const& directory)
{
    size_t length = 0;
    for (auto const& entry_directory : entry_directories) {
        if (directory.starts_with_bytes(entry_directory))
            length = max(length, entry_directory.bytes().size());
    }
    return length;
}

// A directory is in the protection space of the realm that was last used in it.
void AuthenticationStore::add_to_protection_space(Entry& entry, URL::URL const& url)
{
    entry.add_directory_of(url);

    auto directory = directory_of(url);
    auto covered_length = length_of_the_covering_directory(entry.directories, directory);
    for (auto& other_entry : m_entries) {
        if (&other_entry == &entry || other_entry.origin != entry.origin || other_entry.top_level_site != entry.top_level_site)
            continue;
        if (length_of_the_covering_directory(other_entry.directories, directory) < covered_length)
            continue;

        // The other entry keeps the directories around this one.
        other_entry.directories.remove_all_matching([&](auto const& other_directory) { return other_directory == directory; });
        if (covered_length < directory.bytes().size()) {
            if (entry.directories.size() >= MAXIMUM_DIRECTORY_COUNT_OF_AN_ENTRY)
                entry.directories.remove(0);
            entry.directories.append(directory);
            covered_length = directory.bytes().size();
        }
    }
}

AuthenticationStore::Authorization AuthenticationStore::Entry::authorization() const
{
    return { HTTP::basic_authorization(credentials.username.bytes(), credentials.password.bytes()), id };
}

AuthenticationStore::Entry const* AuthenticationStore::find_entry(Utf16String const& top_level_site, URL::URL const& url, ByteString const& realm) const
{
    auto origin = url.origin().serialize();
    for (auto const& entry : m_entries) {
        if (entry.realm == realm && entry.origin == origin && entry.top_level_site == top_level_site)
            return &entry;
    }
    return nullptr;
}

AuthenticationStore::Entry* AuthenticationStore::find_entry(Utf16String const& top_level_site, URL::URL const& url, ByteString const& realm)
{
    return const_cast<Entry*>(static_cast<AuthenticationStore const&>(*this).find_entry(top_level_site, url, realm));
}

Optional<AuthenticationStore::Authorization> AuthenticationStore::authorization_for_url(Utf16String const& top_level_site, URL::URL const& url) const
{
    if (m_entries.is_empty())
        return {};

    auto origin = url.origin().serialize();
    auto directory = directory_of(url);

    Entry const* closest_entry = nullptr;
    size_t closest_length = 0;
    for (auto const& entry : m_entries) {
        if (entry.origin != origin || entry.top_level_site != top_level_site)
            continue;
        for (auto const& entry_directory : entry.directories) {
            auto length = entry_directory.bytes().size();
            if (length > closest_length && directory.starts_with_bytes(entry_directory)) {
                closest_entry = &entry;
                closest_length = length;
            }
        }
    }

    if (!closest_entry)
        return {};
    return closest_entry->authorization();
}

Optional<AuthenticationStore::Authorization> AuthenticationStore::authorization_for_entry(Utf16String const& top_level_site, URL::URL const& url, EntryId entry_id)
{
    auto origin = url.origin().serialize();
    auto entry = m_entries.find_if([&](auto const& candidate) {
        return candidate.id == entry_id && candidate.origin == origin && candidate.top_level_site == top_level_site;
    });
    if (entry.is_end())
        return {};
    add_to_protection_space(*entry, url);
    return entry->authorization();
}

Optional<AuthenticationStore::EntryId> AuthenticationStore::entry_for_realm(Utf16String const& top_level_site, URL::URL const& url, ByteString const& realm) const
{
    if (auto const* entry = find_entry(top_level_site, url, realm))
        return entry->id;
    return {};
}

void AuthenticationStore::remove_rejected_entry(Utf16String const& top_level_site, URL::URL const& url, ByteString const& challenged_realm, EntryId rejected_entry)
{
    auto const* entry = find_entry(top_level_site, url, challenged_realm);
    if (!entry || entry->id != rejected_entry)
        return;
    m_entries.remove_first_matching([&](auto const& candidate) { return &candidate == entry; });
}

void AuthenticationStore::remove_entries_created_since(UnixDateTime since)
{
    m_entries.remove_all_matching([&](auto const& entry) { return entry.created_at >= since; });
}

AuthenticationStore::EntryId AuthenticationStore::set_credentials(Utf16String const& top_level_site, URL::URL const& url, ByteString const& realm, Credentials credentials)
{
    if (auto* entry = find_entry(top_level_site, url, realm)) {
        // An entry whose credentials change gets a new ID, so that a rejection of the old ones leaves it alone.
        if (entry->credentials != credentials) {
            entry->credentials = move(credentials);
            entry->created_at = UnixDateTime::now();
            entry->id = m_next_entry_id++;
        }
        add_to_protection_space(*entry, url);
        return entry->id;
    }

    // A site with many entries loses its own oldest entry before those of other sites.
    size_t entry_count_of_the_top_level_site = 0;
    for (auto const& entry : m_entries) {
        if (entry.top_level_site == top_level_site)
            ++entry_count_of_the_top_level_site;
    }
    if (entry_count_of_the_top_level_site >= MAXIMUM_ENTRY_COUNT_OF_A_TOP_LEVEL_SITE)
        m_entries.remove_first_matching([&](auto const& entry) { return entry.top_level_site == top_level_site; });
    else if (m_entries.size() >= MAXIMUM_ENTRY_COUNT)
        m_entries.remove(0);

    Entry entry {
        .id = m_next_entry_id++,
        .top_level_site = top_level_site,
        .origin = url.origin().serialize(),
        .realm = realm,
        .credentials = move(credentials),
        .created_at = UnixDateTime::now(),
        .directories = {},
    };
    m_entries.append(move(entry));
    add_to_protection_space(m_entries.last(), url);
    return m_entries.last().id;
}

}
