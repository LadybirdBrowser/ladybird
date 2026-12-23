/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Weakable.h>
#include <LibCore/Forward.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibWebView/Forward.h>

namespace ImageDecoderClient {

class Client;

}

namespace WebView {

class SVGIconView;

// The icons of the toolbar buttons and sidebars of the loaded extensions. The files of an extension are as untrusted as
// a web page, so a decoder process that serves only the browser decodes the images, and a hidden page renders the SVGs.
class WEBVIEW_API ExtensionToolbarIcons final : public Weakable<ExtensionToolbarIcons> {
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
    struct Key {
        u64 load_serial;
        String path;
        bool operator==(Key const&) const = default;
    };
    struct KeyTraits : public DefaultTraits<Key> {
        static unsigned hash(Key const& key) { return pair_int_hash(u64_hash(key.load_serial), key.path.hash()); }
    };
    struct SVGIcon {
        Key key;
        ByteBuffer data;
    };
    struct Icon {
        bool is_pending { true };
        // Whether the decoder has the file of the icon, which the icon waits for once it is read.
        bool is_decoding { false };
        Optional<Gfx::ShareableBitmap> bitmap;
    };

    void decode(Key, ByteBuffer data, Optional<ByteString> mime_type);
    void did_finish(Key, Optional<Gfx::ShareableBitmap>);
    void release_decoder_if_idle();
    void render_next_svg();
    void load_svg();
    void finish_svg(u64 request, Optional<Gfx::ShareableBitmap>);

    Function<void()> m_on_icon_decoded;
    // NB: The icon of each load of an extension, as one that loads again may have another.
    HashMap<Key, Icon, KeyTraits> m_icons;
    Vector<SVGIcon> m_svg_icons;
    OwnPtr<SVGIconView> m_view;
    RefPtr<Core::Timer> m_timeout;
    u64 m_request { 0 };
    RefPtr<ImageDecoderClient::Client> m_decoder;
};

}
