/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/WebUI.h>

namespace WebView {

// about:extensions, which lists the extensions that the user installed, to enable, disable or remove them.
class ExtensionsUI final : public WebUI {
    WEB_UI(ExtensionsUI);

public:
    virtual ~ExtensionsUI() override;

    // Tells every open page to list the installed extensions anew.
    static void installed_extensions_changed();
    static void commands_changed(Extension const&);
    void focus_shortcuts(String const& url);

private:
    virtual void register_interfaces() override;

    void load_extensions();
};

}
