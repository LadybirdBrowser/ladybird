/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGfx/Point.h>
#include <LibGfx/Size.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Page/MediaContextMenu.h>
#include <LibWebCommon/WebView/DictionaryLookup.h>

namespace WebView {

enum class ContextMenuKind : u8 {
    Page,
    Link,
    Image,
    Media,
};

// An item that an extension adds to a context menu. The ID names the item to the Hub until the next menu opens.
struct ExtensionMenuItem {
    u64 id { 0 };
    Optional<u64> parent_id;
    // "normal", "checkbox", "radio" or "separator".
    String type;
    String title;
    bool enabled { true };
    bool checked { false };
    Gfx::IntSize icon_size {};
    ByteBuffer icon_rgba {};
    bool icon_is_premultiplied { false };
};

// The items of one extension in a context menu, in their order, each after its parent.
struct ExtensionMenu {
    String extension_id;
    String extension_name;
    Vector<ExtensionMenuItem> items;
    // A refresh with only newly decoded images leaves open submenus in place.
    bool icons_only { false };
};

// What the user asked for a context menu on. The view finds this out, and the application decides what to offer.
struct ContextMenuRequest {
    u64 id { 0 };
    ContextMenuKind kind { ContextMenuKind::Page };
    Gfx::IntPoint widget_position;

    bool is_editable { false };
    // Text is selected, which may be only white space. The selected text is that text with its white space collapsed,
    // which is none where nothing is left.
    bool has_selection { false };
    Optional<String> selected_text;
    Optional<DictionaryLookup> dictionary_lookup;
    Gfx::IntPoint dictionary_lookup_position;
    Optional<Utf16String> misspelled_word;
    Vector<Utf16String> spelling_guesses;

    // A link to the selected text is being made, and arrives later.
    bool makes_link_to_highlight { false };
    bool can_inspect_element { false };

    Optional<URL::URL> link_url;
    Optional<URL::URL> resource_url;
    // The image has pixels, which the page copies when asked to.
    bool image_can_be_copied { false };
    Optional<Web::MediaContextMenu> media;
    Optional<String> overriding_extension;
    bool hide_default_items { false };
    Vector<ExtensionMenu> extension_menus;
};

enum class ContextMenuNavigationTarget : u8 {
    Link,
    Resource,
};

enum class ContextMenuNavigationAction : u8 {
    Open,
    OpenInNewTab,
    OpenInNewWindow,
    OpenInPrivateWindow,
    Download,
    SaveAs,
};

enum class ContextMenuMediaAction : u8 {
    TogglePlay,
    ToggleMute,
    ToggleControls,
    ToggleLoop,
    ToggleStatistics,
    TogglePictureInPicture,
    ToggleFullscreen,
};

}
