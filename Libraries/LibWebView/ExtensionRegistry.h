/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibWebView/Export.h>
#include <LibWebView/Extension.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct ExtensionRegistry;

}

namespace WebView {

// The WebExtensions that the browser has loaded. The Hub is the authority on them: which extensions there are, what
// their files are, and what each may do.
class WEBVIEW_API ExtensionRegistry {
    AK_MAKE_NONCOPYABLE(ExtensionRegistry);
    AK_MAKE_NONMOVABLE(ExtensionRegistry);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The extensions keep their UUIDs in the file at the path, or only in memory if there is none. Their messages are
    // in the user's locale, such as "en-US", as far as they have it.
    ExtensionRegistry(Optional<ByteString> uuids_path, StringView ui_locale);
    ~ExtensionRegistry();

    // Forgets the UUID of the extension with the ID and the directory that the ID is bound to, as the user asked with
    // --forget-extension.
    ErrorOr<void, String> forget(StringView id);

    // Gives the extension with the ID the UUID, which is never written to the file, so that tests know its URLs.
    ErrorOr<void, String> pin_uuid_for_testing(StringView id, StringView uuid);

    // Loads the extension in the directory, which must be an absolute path.
    ErrorOr<NonnullRefPtr<Extension>, String> load(StringView directory);

    Vector<NonnullRefPtr<Extension>> const& extensions() const { return m_extensions; }
    RefPtr<Extension> find_by_uuid(StringView uuid) const;
    // The extension whose files the URL names, if it is an extension URL of a loaded extension.
    RefPtr<Extension> extension_for_url(URL::URL const&) const;

private:
    FFI::ExtensionRegistry* m_registry { nullptr };
    Vector<NonnullRefPtr<Extension>> m_extensions;
};

}
