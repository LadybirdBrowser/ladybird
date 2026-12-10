/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <LibWebView/Extension.h>
#include <RustFFI.h>

namespace WebView {

static StringView string_view_of(FFI::FfiBytes bytes)
{
    return { reinterpret_cast<char const*>(bytes.data), bytes.length };
}

static String string_of(FFI::FfiBytes bytes)
{
    return MUST(String::from_utf8(string_view_of(bytes)));
}

NonnullRefPtr<Extension> Extension::create(Badge<ExtensionRegistry>, FFI::FfiExtension* ffi_extension)
{
    return adopt_ref(*new Extension(ffi_extension));
}

Extension::Extension(FFI::FfiExtension* extension)
    : m_extension(extension)
{
    auto info = FFI::web_extensions_extension_info(m_extension);
    m_id = string_of(info.id);
    m_uuid = string_of(info.uuid);
    m_name = string_of(info.name);
    m_version = string_of(info.version);
    m_root_path = ByteString { string_view_of(info.root) };
    m_content_security_policy = string_of(info.content_security_policy);
    if (info.has_background)
        m_background_page_url_path = string_of(info.background_page_url_path);
    m_background_is_persistent = info.background_is_persistent;

    if (info.content_security_policy_error.length != 0)
        warnln("Extension {}: content_security_policy is not used: {}", m_id, string_view_of(info.content_security_policy_error));
    FFI::web_extensions_extension_for_each_warning(m_extension, &m_id, [](void* context, FFI::FfiBytes warning) {
        warnln("Extension {}: {}", *static_cast<String const*>(context), string_view_of(warning));
    });
}

Extension::~Extension()
{
    if (m_extension)
        FFI::web_extensions_extension_destroy(m_extension);
}

void Extension::did_unload(Badge<ExtensionRegistry>)
{
    if (m_extension)
        FFI::web_extensions_extension_destroy(exchange(m_extension, nullptr));
}

}
