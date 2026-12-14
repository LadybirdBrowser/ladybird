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
    virtual void set_title(String const&) { }
    String const& extension_id() const { return m_extension_id; }
    URL::URL const& url() const { return m_url; }
    void attach();
    void show(URL::URL, String title);

private:
    String m_extension_id;
    URL::URL m_url;
    String m_title;
};

}
