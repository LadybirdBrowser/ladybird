/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/Authentication.h>
#include <LibWebView/AuthenticationStore.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

AuthenticationStore::AuthenticationStore()
    : m_store(FFI::webview_authentication_store_create())
{
}

AuthenticationStore::~AuthenticationStore()
{
    FFI::webview_authentication_store_destroy(m_store);
}

AuthenticationStore::Credentials AuthenticationStore::credentials_of(URL::URL const& url)
{
    return { URL::percent_decode(url.username()), URL::percent_decode(url.password()) };
}

Optional<AuthenticationStore::Authorization> AuthenticationStore::authorization_for_url(Utf16String const& top_level_site, URL::URL const& url) const
{
    return look_up(top_level_site, url, {});
}

Optional<AuthenticationStore::Authorization> AuthenticationStore::authorization_for_entry(Utf16String const& top_level_site, URL::URL const& url, EntryId entry)
{
    return look_up(top_level_site, url, entry);
}

Optional<AuthenticationStore::Authorization> AuthenticationStore::look_up(Utf16String const& top_level_site, URL::URL const& url, Optional<EntryId> entry) const
{
    Optional<Authorization> authorization;
    auto rust_url = url.to_rust();
    FFI::webview_authentication_store_look_up(m_store, &top_level_site, &rust_url, entry.has_value() ? &*entry : nullptr, &authorization, [](void* context, u64 entry, FFI::FfiBytes username, FFI::FfiBytes password) {
        *static_cast<Optional<Authorization>*>(context) = Authorization { HTTP::basic_authorization(string_view(username).bytes(), string_view(password).bytes()), entry };
    });
    return authorization;
}

Optional<AuthenticationStore::EntryId> AuthenticationStore::entry_for_realm(Utf16String const& top_level_site, URL::URL const& url, ByteString const& realm) const
{
    auto rust_url = url.to_rust();
    auto entry = FFI::webview_authentication_store_entry_for_realm(m_store, &top_level_site, &rust_url, ffi_bytes(realm));
    return entry == 0 ? Optional<EntryId> {} : entry;
}

void AuthenticationStore::remove_rejected_entry(Utf16String const& top_level_site, URL::URL const& url, ByteString const& challenged_realm, EntryId rejected_entry)
{
    auto rust_url = url.to_rust();
    FFI::webview_authentication_store_remove_rejected_entry(m_store, &top_level_site, &rust_url, ffi_bytes(challenged_realm), rejected_entry);
}

void AuthenticationStore::remove_entries_created_since(UnixDateTime since)
{
    FFI::webview_authentication_store_remove_entries_created_since(m_store, since.nanoseconds_since_epoch());
}

AuthenticationStore::EntryId AuthenticationStore::set_credentials(Utf16String const& top_level_site, URL::URL const& url, ByteString const& realm, Credentials credentials)
{
    auto rust_url = url.to_rust();
    return FFI::webview_authentication_store_set_credentials(m_store, &top_level_site, &rust_url, ffi_bytes(realm), ffi_bytes(credentials.username), ffi_bytes(credentials.password));
}

}
