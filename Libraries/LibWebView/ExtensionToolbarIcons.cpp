/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibGfx/Bitmap.h>
#include <LibImageDecoderClient/Client.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/ImageDecoderManager.h>

namespace WebView {

// The largest file of an icon that is decoded. Icons are a few KiB, and the decoder gets the whole file.
static constexpr size_t MAXIMUM_ICON_FILE_SIZE = 4 * MiB;
// The largest icon that is kept. The toolbar shows icons at a few dozen pixels, and each one stays in memory.
static constexpr int MAXIMUM_ICON_SIZE = 512;
// The size that the decoder is asked for, for the formats that it can decode at any size.
static constexpr Gfx::IntSize IDEAL_ICON_SIZE { 32, 32 };

ExtensionToolbarIcons::ExtensionToolbarIcons(Function<void()> on_icon_decoded)
    : m_on_icon_decoded(move(on_icon_decoded))
{
}

ExtensionToolbarIcons::~ExtensionToolbarIcons()
{
    m_icons.clear();
    release_decoder_if_idle();
}

Optional<Gfx::ShareableBitmap> ExtensionToolbarIcons::icon_of(Extension const& extension, bool sidebar)
{
    if (auto icon = m_icons.get(extension.load_serial()); icon.has_value())
        return icon->bitmap;
    auto const& url_path = sidebar ? extension.sidebar_icon_url_path() : extension.action_icon_url_path();
    if (!url_path.has_value())
        return {};

    m_icons.set(extension.load_serial(), {});
    extension.read_resource_in_background(*url_path, ExtensionResourceAccess::All, {}, [this, load_serial = extension.load_serial()](Optional<ExtensionResource> resource) {
        if (!m_icons.contains(load_serial))
            return;
        if (!resource.has_value() || resource->data.size() > MAXIMUM_ICON_FILE_SIZE) {
            did_finish(load_serial, {});
            return;
        }
        Optional<ByteString> mime_type;
        for (auto const& header : resource->response_headers) {
            if (header.name.equals_ignoring_ascii_case("Content-Type"sv))
                mime_type = header.value;
        }
        decode(load_serial, move(resource->data), move(mime_type));
    });
    return {};
}

void ExtensionToolbarIcons::keep_only(Vector<u64> const& load_serials)
{
    m_icons.remove_all_matching([&](u64 load_serial, Icon const&) {
        return !load_serials.contains_slow(load_serial);
    });
    release_decoder_if_idle();
}

void ExtensionToolbarIcons::decode(u64 load_serial, ByteBuffer data, Optional<ByteString> mime_type)
{
    if (!m_decoder) {
        auto handle = ImageDecoderManager::the().connect_browser_client();
        auto transport = handle.is_error() ? ErrorOr<NonnullOwnPtr<IPC::Transport>> { handle.release_error() } : handle.value().create_transport();
        if (transport.is_error()) {
            warnln("Could not decode the icon of an extension: {}", transport.error());
            if (!handle.is_error())
                ImageDecoderManager::the().process_did_release_decoder(ImageDecoderManager::browser_client_id);
            did_finish(load_serial, {});
            return;
        }
        m_decoder = make_ref_counted<ImageDecoderClient::Client>(transport.release_value());
        m_decoder->on_death = [this] {
            // NB: A decoder that died answers no more, so what waits for it gets no icon. An icon whose file is still
            //     being read goes to the next decoder.
            Core::deferred_invoke([decoder = move(m_decoder)] { });
            ImageDecoderManager::the().process_did_release_decoder(ImageDecoderManager::browser_client_id);
            Vector<u64> pending;
            for (auto const& [serial, icon] : m_icons) {
                if (icon.is_pending && icon.is_decoding)
                    pending.append(serial);
            }
            for (auto serial : pending)
                did_finish(serial, {});
        };
    }

    auto on_resolved = [this, load_serial](ImageDecoderClient::DecodedImage& image) -> ErrorOr<void> {
        if (image.frames.is_empty()) {
            did_finish(load_serial, {});
            return {};
        }
        auto bitmap = image.frames.first().bitmap;
        if (bitmap->width() > MAXIMUM_ICON_SIZE || bitmap->height() > MAXIMUM_ICON_SIZE) {
            did_finish(load_serial, {});
            return {};
        }
        auto shareable = bitmap->to_bitmap_backed_by_anonymous_buffer();
        if (shareable.is_error()) {
            did_finish(load_serial, {});
            return {};
        }
        did_finish(load_serial, Gfx::ShareableBitmap { shareable.release_value(), Gfx::ShareableBitmap::ConstructWithKnownGoodBitmap });
        return {};
    };
    auto on_rejected = [this, load_serial](Error&) {
        did_finish(load_serial, {});
    };
    if (auto icon = m_icons.find(load_serial); icon != m_icons.end())
        icon->value.is_decoding = true;
    // FIXME: Render SVG icons, which the image decoder cannot decode, so that such an extension gets the generic icon.
    (void)m_decoder->decode_image(data, move(on_resolved), move(on_rejected), IDEAL_ICON_SIZE, move(mime_type));
}

void ExtensionToolbarIcons::did_finish(u64 load_serial, Optional<Gfx::ShareableBitmap> bitmap)
{
    auto icon = m_icons.get(load_serial);
    if (icon.has_value() && icon->is_pending) {
        m_icons.set(load_serial, { .is_pending = false, .bitmap = move(bitmap) });
        m_on_icon_decoded();
    }
    release_decoder_if_idle();
}

// NB: The decoder ends once nothing needs it, and a new one starts for the next icon.
void ExtensionToolbarIcons::release_decoder_if_idle()
{
    if (!m_decoder)
        return;
    for (auto const& [serial, icon] : m_icons) {
        if (icon.is_pending)
            return;
    }
    m_decoder->on_death = nullptr;
    // NB: This may run in a callback of the decoder's connection, which must outlive it.
    Core::deferred_invoke([decoder = move(m_decoder)] { });
    ImageDecoderManager::the().process_did_release_decoder(ImageDecoderManager::browser_client_id);
}

}
