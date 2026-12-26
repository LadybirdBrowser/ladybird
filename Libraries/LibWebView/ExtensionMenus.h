/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/ContextMenuRequest.h>
#include <LibWebView/Export.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/Forward.h>

// The Hub's side of the menus API of extensions, also called contextMenus. It determines the
// extension items of a context menu and what a click on one of them does.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus
namespace WebView::ExtensionMenus {

// The page is about to ask the view for a context menu for the document of the navigable, see menus_for().
void page_will_request_context_menu(ViewImplementation&, WebContentPage const&, Web::HTML::CrossProcessId navigable_id, String extension_options, String link_text = {});

// The items of extensions that the context menu of the view shows, which the view keeps, with what the menu is for,
// until the next menu opens. The page that last asked for a menu is the one that the menu is for. The selected text is
// from the page that the request for it went to, and without that page extensions do not see it.
Vector<ExtensionMenu> menus_for(ViewImplementation&, ContextMenuRequest&, Optional<String> const& selected_text, Optional<Web::PageId> selection_page);

WEBVIEW_API Vector<ExtensionMenu> tab_menu_for(ViewImplementation&, u64 request_id);
WEBVIEW_API Vector<ExtensionMenu> button_menu_for(ViewImplementation&, u64 request_id, StringView extension_id, ExtensionButton);

// The tools supplied by extensions for the active tab of a window.
WEBVIEW_API Vector<ExtensionMenu> tools_menu_for(ViewImplementation&, u64 request_id);

// The items of a bookmark or folder. The view determines the window's private browsing mode.
WEBVIEW_API Vector<ExtensionMenu> bookmark_menu_for(ViewImplementation&, u64 request_id, StringView bookmark_id);

// Rebuild the extension's part of an open menu for menus.refresh().
void refresh(Extension const&);

// Fill in newly decoded icons without picking up edits made since the menu opened.
void icons_did_change(Extension const&);

// The user clicked the item with the ID in the last context menu of the view, with the keyboard modifiers as the bits of
// Web::UIEvents::KeyModifier, which fires menus.onClicked in the pages of its extension.
WEBVIEW_API void click(ViewImplementation&, u64 item_id, u32 modifiers);

// The UI dismissed the menu. A request ID of zero is for a menu outside the page.
WEBVIEW_API void hide(ViewImplementation const&, Optional<u64> request_id = {});

// What the test of the tab asked for: the items for a context menu for the context as JSON, of the menu of the toolbar
// button of the extension that a context {"buttonOf": ID} names, of the tab for {"tabMenu": true}, or of the last
// menu for the empty string, or of a bookmark for {"bookmarkId": ID}, and a click on one of them.
String items_for_testing(ViewImplementation&, StringView context_json);
String click_for_testing(ViewImplementation&, StringView item_id_and_modifiers);

void view_will_close(ViewImplementation const&);

}
