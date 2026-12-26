/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibWebCommon/FileAPI/BlobURLStore.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebWorkerClient.h>

namespace WebView {

static void const* owner_pointer(BlobURLEntryOwner const& owner)
{
    return owner.visit([](auto const& client) -> void const* { return client.ptr(); });
}

static Optional<URL::BlobURLEntry::Token> token_of(Web::FileAPI::SerializedBlobURLEntry const& entry)
{
    if (auto const* blob = entry.object.get_pointer<Web::FileAPI::SerializedBlobURLEntry::Blob>())
        return blob->token;
    return {};
}

// https://w3c.github.io/FileAPI/#add-an-entry
Web::FileAPI::AddedBlobURLEntry BlobURLStore::add_an_entry(Web::FileAPI::SerializedBlobURLEntry entry, URL::Origin const& settings_origin, BlobURLEntryOwner added_by, AddedByLocalFileContent added_by_local_file_content, String content_script_precursor)
{
    // 1. Let store be the user agent’s blob URL store.

    // 2. Let url be the result of generating a new blob URL.
    auto url = Web::FileAPI::generate_a_new_blob_url(settings_origin);

    // 3. Let entry be a new blob URL entry consisting of object and the current settings object.
    entry.origin = settings_origin;

    // NB: The token is unguessable and assigned here so that a process cannot name an entry it was not given.
    URL::BlobURLEntry::Token token = 0;
    if (auto* blob = entry.object.get_pointer<Web::FileAPI::SerializedBlobURLEntry::Blob>()) {
        token = get_random<URL::BlobURLEntry::Token>();
        blob->token = token;
        m_entry_urls_by_token.set(token, url);
    }

    // 4. Set store[url] to entry.
    m_entries.set(url, Entry { move(entry), move(added_by), added_by_local_file_content, move(content_script_precursor) });

    // 5. Return url.
    return { .url = move(url), .token = token };
}

void BlobURLStore::remove_entry(Utf16String const& url)
{
    auto entry = m_entries.get(url);
    if (!entry.has_value())
        return;

    if (auto token = token_of(entry->entry); token.has_value())
        m_entry_urls_by_token.remove(*token);
    m_entries.remove(url);
}

// https://w3c.github.io/FileAPI/#dfn-revokeObjectURL
void BlobURLStore::remove_entries(Vector<Utf16String> const& urls, URL::Origin const& environment_origin, BlobURLEntryOwner const& removed_by)
{
    for (auto const& url : urls) {
        // 3. Let entry be urlRecord’s blob URL entry.
        auto entry = m_entries.get(url);

        // 4. If entry is null, return.
        if (!entry.has_value() || entry->revoked)
            continue;

        // 5. Let isAuthorized be the result of checking for same-partition blob URL usage with entry and the current settings object.
        bool is_authorized = Web::FileAPI::check_for_same_partition_blob_url_usage(entry->entry.origin, environment_origin);

        // 6. If isAuthorized is false, then return.
        if (!is_authorized)
            continue;

        // 7. Remove an entry from the Blob URL Store for url.
        auto added_by = entry->added_by;
        auto handles = entry->handles;
        entry->revoked = true;

        // NB: The process that added the entry keeps it for its parser. Tell it, unless it is the one revoking.
        if (owner_pointer(added_by) != owner_pointer(removed_by)) {
            added_by.visit([&](auto const& client) {
                if (client)
                    client->async_blob_url_entry_removed(url);
            });
        }

        if (handles == 0)
            remove_entry(url);
    }
}

void BlobURLStore::remove_entries_added_by(BlobURLEntryOwner const& owner)
{
    auto const* owner_to_remove = owner_pointer(owner);
    if (!owner_to_remove)
        return;

    m_entries.remove_all_matching([&](auto const&, auto& entry) {
        if (owner_pointer(entry.added_by) != owner_to_remove)
            return false;
        if (entry.handles > 0) {
            entry.revoked = true;
            return false;
        }
        if (auto token = token_of(entry.entry); token.has_value())
            m_entry_urls_by_token.remove(*token);
        return true;
    });
}

void BlobURLStore::remove_entries_added_by(Vector<Utf16String> const& urls, BlobURLEntryOwner const& owner)
{
    for (auto const& url : urls) {
        auto entry = m_entries.get(url);
        if (!entry.has_value() || entry->revoked || owner_pointer(entry->added_by) != owner_pointer(owner))
            continue;

        entry->revoked = true;
        if (entry->handles == 0)
            remove_entry(url);
    }
}

void BlobURLStore::acquire(URL::BlobURLEntry::Token token)
{
    auto url = m_entry_urls_by_token.get(token);
    if (!url.has_value())
        return;

    if (auto entry = m_entries.get(*url); entry.has_value())
        ++entry->handles;
}

void BlobURLStore::release(URL::BlobURLEntry::Token token)
{
    auto url = m_entry_urls_by_token.get(token);
    if (!url.has_value())
        return;

    auto url_string = *url;
    auto entry = m_entries.get(url_string);
    if (!entry.has_value() || entry->handles == 0)
        return;

    if (--entry->handles == 0 && entry->revoked)
        remove_entry(url_string);
}

BlobURLStore::Entry const* BlobURLStore::entry_for(Utf16String const& url_string, Optional<URL::BlobURLEntry::Token> token) const
{
    if (token.has_value()) {
        auto entry_url = m_entry_urls_by_token.get(*token);
        if (!entry_url.has_value() || *entry_url != url_string)
            return nullptr;
        return m_entries.get(*entry_url).ptr();
    }
    auto entry = m_entries.get(url_string);
    if (!entry.has_value() || entry->revoked)
        return nullptr;
    return entry.ptr();
}

static Optional<URL::BlobURLEntry::Token> held_token(URL::URL const& url)
{
    if (auto const& entry = url.blob_url_entry(); entry.has_value()) {
        if (auto const* blob = entry->object.get_pointer<URL::BlobURLEntry::Blob>())
            return blob->token;
    }
    return {};
}

// https://w3c.github.io/FileAPI/#blob-url-resolve
Optional<Web::FileAPI::SerializedBlobURLEntry> BlobURLStore::resolve(URL::URL const& url, String* content_script_precursor) const
{
    // 1. Assert: url’s scheme is "blob".
    VERIFY(url.scheme() == "blob"sv);

    // 2. Let store be the user agent’s blob URL store.

    // 3. Let url string be the result of serializing url with the exclude fragment flag set.
    auto url_string = Utf16String::from_utf8(url.serialize(URL::ExcludeFragment::Yes));

    // 4. If store[url string] exists, return store[url string]; otherwise return failure.
    // NB: A previously parsed URL retains its blob URL entry after revocation.
    return resolve(url_string, held_token(url), content_script_precursor);
}

Optional<Web::FileAPI::SerializedBlobURLEntry> BlobURLStore::resolve(Utf16String const& url_string, Optional<URL::BlobURLEntry::Token> token, String* content_script_precursor) const
{
    auto const* entry = entry_for(url_string, token);
    if (!entry)
        return {};
    if (content_script_precursor)
        *content_script_precursor = entry->content_script_precursor;
    return entry->entry;
}

Optional<URL::Origin> BlobURLStore::origin_of_entry(URL::BlobURLEntry::Token token) const
{
    auto url = m_entry_urls_by_token.get(token);
    if (!url.has_value())
        return {};
    return m_entries.get(*url).map([](auto const& entry) { return entry.entry.origin; });
}

bool BlobURLStore::is_entry_of_local_file_content(Utf16String const& url, URL::Origin const& origin) const
{
    auto entry = m_entries.get(url);
    return entry.has_value()
        && !entry->revoked
        && entry->added_by_local_file_content == AddedByLocalFileContent::Yes
        && entry->entry.origin.is_file_origin()
        && entry->entry.origin.is_same_origin(origin);
}

// https://url.spec.whatwg.org/#concept-url-parser
Optional<Web::FileAPI::SerializedBlobURLEntry> rebind_blob_url_entry(BlobURLStore const* store, URL::URL& url, String* content_script_precursor)
{
    // 3. If url’s scheme is not "blob", return url.
    if (url.scheme() != "blob"sv) {
        url.set_blob_url_entry({});
        return {};
    }

    // 4. Set url’s blob URL entry to the result of resolving the blob URL url, if that did not return failure, and null
    //    otherwise.
    auto entry = store ? store->resolve(url, content_script_precursor) : Optional<Web::FileAPI::SerializedBlobURLEntry> {};
    if (!entry.has_value()) {
        url.set_blob_url_entry({});
        return {};
    }
    auto object = entry->object.visit(
        [](Web::FileAPI::SerializedBlobURLEntry::Blob const& blob) -> URL::BlobURLEntry::Object {
            return URL::BlobURLEntry::Blob { .token = blob.token, .object = nullptr };
        },
        [](Web::FileAPI::SerializedBlobURLEntry::MediaSource const&) -> URL::BlobURLEntry::Object {
            return URL::BlobURLEntry::MediaSource {};
        });
    url.set_blob_url_entry(URL::BlobURLEntry { .object = move(object), .environment = { .origin = entry->origin } });
    return entry;
}

Optional<Web::FileAPI::SerializedBlobURLEntry> rebind_blob_url_entry_named_by_process(BlobURLStore const* store, URL::URL& url, Function<bool(URL::Origin const&)> const& may_have_entries_of)
{
    if (auto token = held_token(url); token.has_value()) {
        auto entry_origin = store ? store->origin_of_entry(*token) : Optional<URL::Origin> {};
        if (!entry_origin.has_value() || !may_have_entries_of(*entry_origin))
            url.set_blob_url_entry({});
    }
    return rebind_blob_url_entry(store, url);
}

BlobURLHandle::BlobURLHandle(BlobURLStore& store, URL::BlobURLEntry::Token token)
    : m_store(store.make_weak_ptr())
    , m_token(token)
{
    store.acquire(token);
}

BlobURLHandle::BlobURLHandle(BlobURLHandle&& other)
    : m_store(move(other.m_store))
    , m_token(exchange(other.m_token, 0))
{
}

BlobURLHandle& BlobURLHandle::operator=(BlobURLHandle&& other)
{
    if (this != &other) {
        release();
        m_store = move(other.m_store);
        m_token = exchange(other.m_token, 0);
    }
    return *this;
}

void BlobURLHandle::release()
{
    if (m_token == 0)
        return;
    if (auto* store = m_store.ptr())
        store->release(m_token);
    m_token = 0;
}

BlobURLHandle BlobURLHandle::for_url(BlobURLStore* store, Optional<URL::URL> const& url)
{
    if (!store || !url.has_value() || !url->blob_url_entry().has_value())
        return {};

    auto const* blob = url->blob_url_entry()->object.get_pointer<URL::BlobURLEntry::Blob>();
    if (!blob || blob->token == 0)
        return {};

    return BlobURLHandle { *store, blob->token };
}

}
