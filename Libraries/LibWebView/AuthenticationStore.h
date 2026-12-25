/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibURL/URL.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct AuthenticationStore;

}

namespace WebView {

// https://fetch.spec.whatwg.org/#authentication-entry
// The authentication entries of a browsing session, which last as long as it does. An entry is for a realm of an
// origin under a top-level site, and its protection space is the directories that requests have used it in.
class WEBVIEW_API AuthenticationStore {
    AK_MAKE_NONCOPYABLE(AuthenticationStore);
    AK_MAKE_NONMOVABLE(AuthenticationStore);

public:
    AuthenticationStore();
    ~AuthenticationStore();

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
    Optional<Authorization> authorization_for_entry(Utf16String const& top_level_site, URL::URL const&, EntryId);

    Optional<EntryId> entry_for_realm(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm) const;

    // Removes the entry if the challenge is for its realm. A challenge for another realm asks for other credentials.
    void remove_rejected_entry(Utf16String const& top_level_site, URL::URL const&, ByteString const& challenged_realm, EntryId);

    EntryId set_credentials(Utf16String const& top_level_site, URL::URL const&, ByteString const& realm, Credentials);

    void remove_entries_created_since(UnixDateTime since);

private:
    Optional<Authorization> look_up(Utf16String const& top_level_site, URL::URL const&, Optional<EntryId>) const;

    FFI::AuthenticationStore* m_store { nullptr };
};

}
