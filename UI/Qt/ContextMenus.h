/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/ContextMenuRequest.h>

class QMenu;

namespace Ladybird {

class WebContentView;

// Makes the menu for what the user asked a context menu on in a view.
QMenu& create_context_menu(WebContentView&, WebView::ContextMenuRequest const&);

// Adds the items of an extension to the menu, whose clicks name them to the Hub for the view.
void add_extension_menu_items(QMenu&, u64 view_id, Vector<WebView::ExtensionMenuItem> const&);

}
