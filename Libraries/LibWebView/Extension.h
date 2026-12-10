/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/ByteString.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/String.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct FfiExtension;

}

namespace WebView {

// A WebExtension, loaded from an unpacked directory. The Hub owns it, and only the Hub decides what it may do.
class WEBVIEW_API Extension final : public RefCounted<Extension> {
public:
    // Takes the extension over.
    static NonnullRefPtr<Extension> create(Badge<ExtensionRegistry>, FFI::FfiExtension*);
    ~Extension();

    // The ID of the manifest's browser_specific_settings, or one made from the path of the directory.
    String const& id() const { return m_id; }
    // The host of the extension's URLs, which the extension has in this profile.
    String const& uuid() const { return m_uuid; }
    String const& name() const { return m_name; }
    String const& version() const { return m_version; }
    ByteString const& root_path() const { return m_root_path; }

    // The Content Security Policy of the extension's pages: the manifest's, or the default one.
    String const& content_security_policy() const { return m_content_security_policy; }

    // The path of the extension URL of the background page, if the extension has one.
    Optional<String> const& background_page_url_path() const { return m_background_page_url_path; }
    bool background_is_persistent() const { return m_background_is_persistent; }

    bool is_loaded() const { return m_extension; }
    void did_unload(Badge<ExtensionRegistry>);

private:
    explicit Extension(FFI::FfiExtension*);

    FFI::FfiExtension* m_extension { nullptr };
    String m_id;
    String m_uuid;
    String m_name;
    String m_version;
    ByteString m_root_path;
    String m_content_security_policy;
    Optional<String> m_background_page_url_path;
    bool m_background_is_persistent { false };
};

}
