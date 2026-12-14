/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/kmalloc.h>
#include <LibURL/URL.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

class WEBVIEW_API ExtensionSidebar {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ExtensionSidebar(String extension_id)
        : m_extension_id(move(extension_id))
    {
    }
    virtual ~ExtensionSidebar() = default;
    virtual ViewImplementation& view() = 0;
    String const& extension_id() const { return m_extension_id; }
    u64 window_id();
    Optional<u64> tab_id;
    bool presented { false };
    bool follows_active_tab { false };
    URL::URL const& url() const { return m_url; }
    void attach();
    bool visible() const { return m_visible; }
    void set_visible(bool);
    void show(URL::URL);

private:
    virtual void set_view_visible(bool);
    bool m_visible { true };
    String m_extension_id;
    URL::URL m_url;
    bool m_loaded { false };
};

}
