/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibURL/Origin.h>
#include <LibURL/Site.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

struct DocumentCreator;

struct WEBVIEW_API IsolationKey {
    struct SandboxedOrigin {
        bool operator==(SandboxedOrigin const&) const = default;

        URL::Origin origin;
    };
    struct LocalFiles {
        bool operator==(LocalFiles const&) const = default;
    };
    struct WebUI {
        bool operator==(WebUI const&) const = default;

        String host;
    };
    struct Extension {
        bool operator==(Extension const&) const = default;

        String uuid;
    };

    static Optional<IsolationKey> for_document(CanonicalDocument const&, Optional<DocumentCreator> const&);

    static bool allows_hosting(Optional<IsolationKey> const& key_of_process, CanonicalDocument const&);

    // Whether it gives a process access that a site must not get.
    bool is_privileged() const;
    bool may_read_local_files() const;
    Optional<Utf16String> site_for_image_decoder() const;

    bool operator==(IsolationKey const&) const = default;

    using Owner = Variant<URL::Site, URL::Origin, SandboxedOrigin, LocalFiles, WebUI, Extension>;
    Owner owner;
    bool is_cross_origin_isolated { false };
};

struct DocumentCreator {
    URL::Origin origin;
    Optional<IsolationKey> isolation_key {};
};

}
