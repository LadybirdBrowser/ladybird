/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibWebCommon/FileAPI/BlobURLStore.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/IsolationKey.h>

namespace WebView {

using BlobURLEntryOwner = Variant<WeakPtr<WebContentClient>, WeakPtr<WebWorkerClient>>;

struct BlobURLSource {
    DocumentCreator creator;
    bool is_local_file_content { false };
};

// https://w3c.github.io/FileAPI/#BlobURLStore
class WEBVIEW_API BlobURLStore : public Weakable<BlobURLStore> {
public:
    AK_ALLOC_WITH_KMALLOC;

    Web::FileAPI::AddedBlobURLEntry add_an_entry(Web::FileAPI::SerializedBlobURLEntry, DocumentCreator, BlobURLEntryOwner added_by);
    void remove_entries(Vector<Utf16String> const& urls, URL::Origin const& environment_origin, BlobURLEntryOwner const& removed_by);
    void remove_entries_added_by(BlobURLEntryOwner const&);
    void remove_entries_added_by(Vector<Utf16String> const& urls, BlobURLEntryOwner const&);

    struct ResolvedEntry {
        Web::FileAPI::SerializedBlobURLEntry entry;
        BlobURLSource source;
    };
    Optional<ResolvedEntry> resolve(URL::URL const&) const;
    Optional<Web::FileAPI::SerializedBlobURLEntry> resolve(Utf16String const& url_string, Optional<URL::BlobURLEntry::Token>) const;

    Optional<URL::Origin> origin_of_entry(URL::BlobURLEntry::Token) const;

    // A revoked entry, or one whose process exited, is kept for as long as handles are held on its token, and is dropped
    // with the last of them. Session history holds none, so a blob URL cannot be traversed back to once it is revoked.
    void acquire(URL::BlobURLEntry::Token);
    void release(URL::BlobURLEntry::Token);

private:
    struct Entry {
        Web::FileAPI::SerializedBlobURLEntry entry;
        BlobURLEntryOwner added_by;
        Optional<IsolationKey> creator_isolation_key;
        bool is_local_file_content { false };
        bool revoked { false };
        size_t handles { 0 };
    };

    void remove_entry(Utf16String const& url);
    Entry const* entry_for(Utf16String const& url_string, Optional<URL::BlobURLEntry::Token>) const;

    HashMap<Utf16String, Entry> m_entries;
    HashMap<URL::BlobURLEntry::Token, Utf16String> m_entry_urls_by_token;
};

// NB: A renderer-supplied blob URL entry may have an incorrect origin.
WEBVIEW_API Optional<BlobURLStore::ResolvedEntry> rebind_blob_url_entry(BlobURLStore const*, URL::URL& url);

// Rebinds a URL that a process named. The token it names the entry by, which can be of a revoked entry, counts only where
// `may_have_entries_of` says that the process may have the entries of the entry's origin.
WEBVIEW_API Optional<Web::FileAPI::SerializedBlobURLEntry> rebind_blob_url_entry_named_by_process(BlobURLStore const*, URL::URL& url, Function<bool(URL::Origin const&)> const& may_have_entries_of);

// Keeps a blob URL entry alive for as long as it is held.
class WEBVIEW_API BlobURLHandle {
public:
    BlobURLHandle() = default;
    BlobURLHandle(BlobURLStore&, URL::BlobURLEntry::Token);
    ~BlobURLHandle() { release(); }

    BlobURLHandle(BlobURLHandle&&);
    BlobURLHandle& operator=(BlobURLHandle&&);

    BlobURLHandle(BlobURLHandle const&) = delete;
    BlobURLHandle& operator=(BlobURLHandle const&) = delete;

    // A handle on the blob URL entry `url` names, if it names one and the store still has it.
    static BlobURLHandle for_url(BlobURLStore*, Optional<URL::URL> const& url);

private:
    void release();

    WeakPtr<BlobURLStore> m_store;
    URL::BlobURLEntry::Token m_token { 0 };
};

}
