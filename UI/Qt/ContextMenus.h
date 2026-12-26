/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/ContextMenuRequest.h>

class QMenu;

namespace Ladybird {

class RemoteView;
class WebContentView;

// Makes the menu for what the user asked a context menu on in a view.
QMenu& create_context_menu(WebContentView&, WebView::ContextMenuRequest const&);

enum class ExtensionMenuLocation {
    Page,
    Button,
    Tab,
    Bookmark,
    Tools,
};

u64 allocate_browser_menu_request_id();

// Include the extensions' items and keep them up to date while the menu is open.
void add_extension_menus(QMenu&, RemoteView&, ExtensionMenuLocation, Vector<WebView::ExtensionMenu> const&, u64 request_id, Optional<String> overriding_extension = {});

}
