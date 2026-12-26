/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/RefPtr.h>
#include <AK/Weakable.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/Forward.h>

namespace ImageDecoderClient {

class Client;

}

namespace WebView {

class WEBVIEW_API ExtensionToolbarIcons final : public Weakable<ExtensionToolbarIcons> {
public:
    AK_ALLOC_WITH_KMALLOC;

    enum class Use {
        Toolbar,
        Menu,
    };

    // Calls `on_icon_decoded` once an icon that was not decoded is, or failed to be.
    explicit ExtensionToolbarIcons(Function<void()> on_icon_decoded, Use = Use::Toolbar);
    ~ExtensionToolbarIcons();

    // Whether to try again to decode an icon that failed because the process that rendered it did.
    enum class RetryFailedIcon : u8 {
        No,
        Yes,
    };

    // The icon of the toolbar button of the extension, if it is decoded. One that is not yet starts decoding.
    Optional<Gfx::ShareableBitmap> icon_of(Extension const&, Web::CSS::PreferredColorScheme, ExtensionButton = ExtensionButton::Action, RetryFailedIcon = RetryFailedIcon::Yes);

    static constexpr size_t maximum_menu_icons = 32;
    void prepare_for_menu();
    Optional<Gfx::ShareableBitmap> icon_for_path(Extension const&, String const& path, Web::CSS::PreferredColorScheme, RetryFailedIcon = RetryFailedIcon::Yes);

    // Forgets the icons of the loads of extensions that are not in the list.
    void keep_only(Vector<u64> const& load_serials);

private:
    struct Key {
        u64 load_serial;
        String path;
        Web::CSS::PreferredColorScheme color_scheme;
        bool operator==(Key const&) const = default;
    };
    struct KeyTraits : public DefaultTraits<Key> {
        static unsigned hash(Key const& key) { return pair_int_hash(u64_hash(key.load_serial), pair_int_hash(key.path.hash(), to_underlying(key.color_scheme))); }
    };
    struct SVGIcon {
        Key key;
        ByteBuffer data;
    };
    struct Icon {
        bool is_pending { true };
        // Whether the decoder has the file of the icon, which the icon waits for once it is read.
        bool is_decoding { false };
        bool retryable { false };
        Optional<Gfx::ShareableBitmap> bitmap;
    };

    void decode(Key, ByteBuffer data, Optional<ByteString> mime_type);
    void did_finish(Key, Optional<Gfx::ShareableBitmap>, bool retryable = false);
    void release_decoder_if_idle();
    void render_next_svg();
    void close_svg_renderer();
    void finish_svg(Key, Optional<Gfx::ShareableBitmap>, bool retryable);

    Function<void()> m_on_icon_decoded;
    Use m_use;
    // NB: The icon of each load of an extension, as one that loads again may have another.
    HashMap<Key, Icon, KeyTraits> m_icons;
    Vector<SVGIcon> m_svg_icons;
    RefPtr<WebContentClient> m_svg_renderer;
    bool m_notifying { false };
    RefPtr<ImageDecoderClient::Client> m_decoder;
};

}
