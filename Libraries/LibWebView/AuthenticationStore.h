/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibURL/URL.h>
#include <LibWebView/Forward.h>

namespace WebView {

// https://fetch.spec.whatwg.org/#authentication-entry
// The authentication entries of a browsing session, which last as long as it does. An entry is for a realm of an
// origin under a top-level site, and its protection space is the directories that requests have used it in.
class WEBVIEW_API AuthenticationStore {
public:
    using EntryId = u64;

    struct Credentials {
        ByteString username;
        ByteString password;

        bool operator==(Credentials const&) const = default;
    };

    // The credentials of an entry, as a request sends them.
    struct Authorization {
        ByteString value;
        EntryId entry { 0 };
    };

    static Credentials credentials_of(URL::URL const&);

    Optional<Authorization> authorization_for_url(Utf16String const& top_level_site, URL::URL const&) const;

    // The URL joins the protection space of the entry.
    Optional<Authorization> authorization_for_realm(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm);

    Optional<EntryId> entry_for_realm(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm) const;

    // Removes the entry if the challenge is for its realm. A challenge for another realm asks for other credentials.
    void remove_rejected_entry(Utf16String const& top_level_site, URL::URL const&, ByteString const& challenged_realm, EntryId);

    EntryId set_credentials(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm, Credentials);

    void remove_entries_created_since(UnixDateTime since);

private:
    struct Entry {
        EntryId id { 0 };
        Utf16String top_level_site;
        String origin;
        ByteString realm;
        Credentials credentials;
        UnixDateTime created_at;
        Vector<String> directories;

        void add_directory_of(URL::URL const&);
        Authorization authorization() const;
    };

    void add_to_protection_space(Entry&, URL::URL const&);
    Entry* find_entry(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm);
    Entry const* find_entry(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm) const;

    // The oldest entry is first.
    Vector<Entry> m_entries;
    EntryId m_next_entry_id { 1 };
};

}
