/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/Forward.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/SelectedFile.h>

namespace Web::Clipboard {

// The name of the representation that holds the strings a page put in a copy or cut event under types that have no format
// of their own on the system clipboard, packed by Bindings/Rust/src/clipboard/clipboard_actions.rs. Only this browser
// reads it, so that a page can't hand other applications data under a type of its choosing.
constexpr inline auto web_custom_data_format = "application/x-ladybird-web-custom-data"sv;

// https://w3c.github.io/clipboard-apis/#system-clipboard-representation
struct SystemClipboardRepresentation {
    String name;

    // AD-HOC: We store clipboard entries as a ByteString if the original source of the entry was either a text-based
    //         string or any entry written via navigator.clipboard.write.
    //
    //         We store them as a SelectedFile only if the user themself copied a file on their desktop. That file is
    //         never exposed to navigator.clipboard APIs, which is not specified, but generally matches the behavior of
    //         other browsers. Users may still explicitly paste files themselves.
    Variant<ByteString, HTML::SelectedFile> data;
};

// https://w3c.github.io/clipboard-apis/#system-clipboard-item
struct SystemClipboardItem {
    Vector<SystemClipboardRepresentation> system_clipboard_representations;
};

enum class PasteMode : u8 {
    AllMimeTypes,
    PlainTextOnly,
};

WEBCOMMON_API void apply_paste_mode(SystemClipboardItem&, PasteMode);

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::Clipboard::SystemClipboardRepresentation const&);

template<>
WEBCOMMON_API ErrorOr<Web::Clipboard::SystemClipboardRepresentation> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::Clipboard::SystemClipboardItem const&);

template<>
WEBCOMMON_API ErrorOr<Web::Clipboard::SystemClipboardItem> decode(Decoder&);

}

GC_UNTRACED_CAPTURE(Web::Clipboard::SystemClipboardItem);
