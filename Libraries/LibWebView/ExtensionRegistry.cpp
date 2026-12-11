/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/ExtensionScheme.h>
#include <LibURL/URL.h>
#include <LibWebView/ExtensionRegistry.h>
#include <RustFFI.h>

namespace WebView {

static FFI::FfiBytes bytes_of(StringView string)
{
    return { reinterpret_cast<u8 const*>(string.characters_without_null_termination()), string.length() };
}

static void set_error(void* context, FFI::FfiBytes message)
{
    *static_cast<String*>(context) = String::from_utf8_with_replacement_character({ reinterpret_cast<char const*>(message.data), message.length });
}

ExtensionRegistry::ExtensionRegistry(Optional<ByteString> uuids_path, StringView ui_locale)
    : m_registry(FFI::web_extensions_registry_create(bytes_of(uuids_path.value_or({})), bytes_of(ui_locale)))
{
}

ExtensionRegistry::~ExtensionRegistry()
{
    for (auto& extension : m_extensions)
        extension->did_unload({});
    FFI::web_extensions_registry_destroy(m_registry);
}

ErrorOr<void, String> ExtensionRegistry::forget(StringView id)
{
    String error;
    if (!FFI::web_extensions_registry_forget(m_registry, bytes_of(id), &error, set_error))
        return error;
    return {};
}

ErrorOr<void, String> ExtensionRegistry::pin_uuid_for_testing(StringView id, StringView uuid)
{
    String error;
    if (!FFI::web_extensions_registry_pin_uuid_for_testing(m_registry, bytes_of(id), bytes_of(uuid), &error, set_error))
        return error;
    return {};
}

ErrorOr<NonnullRefPtr<Extension>, String> ExtensionRegistry::load(StringView directory)
{
    String error;
    auto* ffi_extension = FFI::web_extensions_registry_load(m_registry, bytes_of(directory), &error, set_error);
    if (!ffi_extension)
        return error;

    auto extension = Extension::create({}, ffi_extension);
    m_extensions.append(extension);
    return extension;
}

RefPtr<Extension> ExtensionRegistry::find_by_uuid(StringView uuid) const
{
    for (auto const& extension : m_extensions) {
        if (extension->uuid() == uuid)
            return extension;
    }
    return nullptr;
}

RefPtr<Extension> ExtensionRegistry::extension_for_url(URL::URL const& url) const
{
    // NB: A page can name an extension URL without a host, which names no extension.
    if (!URL::is_extension_scheme(url.scheme()) || !url.host().has_value())
        return nullptr;
    // NB: A URL of another flavor's scheme names no extension, even with the UUID of one.
    auto extension = find_by_uuid(url.serialized_host());
    if (!extension || extension->base_url().scheme() != url.scheme())
        return nullptr;
    return extension;
}

}
