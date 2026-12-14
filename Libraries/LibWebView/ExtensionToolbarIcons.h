/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/RefPtr.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibWebView/Forward.h>

namespace ImageDecoderClient {

class Client;

}

namespace WebView {

// The icons of the toolbar buttons of the loaded extensions. The files of an extension are as untrusted as a web page,
// so the icons are decoded in a decoder process that serves only the browser.
class WEBVIEW_API ExtensionToolbarIcons {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Calls `on_icon_decoded` once an icon that was not decoded is, or failed to be.
    explicit ExtensionToolbarIcons(Function<void()> on_icon_decoded);
    ~ExtensionToolbarIcons();

    // The icon of the toolbar button of the extension, if it is decoded. One that is not yet starts decoding.
    Optional<Gfx::ShareableBitmap> icon_of(Extension const&, bool sidebar = false);

    // Forgets the icons of the loads of extensions that are not in the list.
    void keep_only(Vector<u64> const& load_serials);

private:
    struct Icon {
        bool is_pending { true };
        // Whether the decoder has the file of the icon, which the icon waits for once it is read.
        bool is_decoding { false };
        Optional<Gfx::ShareableBitmap> bitmap;
    };

    void decode(u64 load_serial, ByteBuffer data, Optional<ByteString> mime_type);
    void did_finish(u64 load_serial, Optional<Gfx::ShareableBitmap>);
    void release_decoder_if_idle();

    Function<void()> m_on_icon_decoded;
    // NB: The icon of each load of an extension, as one that loads again may have another.
    HashMap<u64, Icon> m_icons;
    RefPtr<ImageDecoderClient::Client> m_decoder;
};

}
