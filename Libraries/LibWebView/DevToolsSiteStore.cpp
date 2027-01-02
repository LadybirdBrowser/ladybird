/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/DevToolsSiteStore.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

DevToolsSiteStore::DevToolsSiteStore(StringView path)
    : m_store(FFI::webview_devtools_site_store_create(ffi_bytes(path)))
{
}

DevToolsSiteStore::~DevToolsSiteStore()
{
    FFI::webview_devtools_site_store_destroy(m_store);
}

String DevToolsSiteStore::state(StringView site) const
{
    String state;
    FFI::webview_devtools_site_store_state(m_store, ffi_bytes(site), &state, set_string);
    return state;
}

ErrorOr<void> DevToolsSiteStore::save(StringView site, StringView state)
{
    if (!FFI::webview_devtools_site_store_save(m_store, ffi_bytes(site), ffi_bytes(state)))
        return Error::from_string_literal("Unable to save the state of the developer tools");
    return {};
}

bool DevToolsSiteStore::remove_saved_since(UnixDateTime since)
{
    return FFI::webview_devtools_site_store_remove_saved_since(m_store, since.nanoseconds_since_epoch());
}

}
