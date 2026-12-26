/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/Bitmap.h>
#include <LibImageDecoderClient/Client.h>
#include <LibWebView/ExtensionImageDecoder.h>
#include <LibWebView/ImageDecoderManager.h>

namespace WebView {

static NeverDestroyed<RefPtr<ImageDecoderClient::Client>> s_decoder;
static NeverDestroyed<HashMap<u64, Function<void(RefPtr<Gfx::Bitmap const>)>>> s_pending;

static void release_decoder()
{
    if (!*s_decoder)
        return;
    (*s_decoder)->on_death = nullptr;
    // The connection must outlive the callback that's running.
    Core::deferred_invoke([decoder = move(*s_decoder)] { });
    ImageDecoderManager::the().process_did_release_decoder(ImageDecoderManager::browser_client_id);
}

static void did_finish(u64 id, RefPtr<Gfx::Bitmap const> bitmap)
{
    if (auto callback = s_pending->take(id); callback.has_value())
        (*callback)(move(bitmap));
    if (s_pending->is_empty())
        release_decoder();
}

void decode_extension_image(ReadonlyBytes data, Optional<Gfx::IntSize> ideal_size, Function<void(RefPtr<Gfx::Bitmap const>)> on_decoded)
{
    if (!*s_decoder) {
        auto decoder = [] -> ErrorOr<NonnullRefPtr<ImageDecoderClient::Client>> {
            auto channel = TRY(IPC::open_channel<ImageDecoderClient::Client>());
            TRY(ImageDecoderManager::the().connect_browser_client(move(channel.peer_end)));
            return channel.connection;
        }();
        if (decoder.is_error()) {
            warnln("Could not decode an extension image: {}", decoder.error());
            return on_decoded({});
        }
        *s_decoder = decoder.release_value();
        // The client rejects its outstanding requests after calling on_death.
        (*s_decoder)->on_death = release_decoder;
    }

    static u64 next_id = 0;
    auto id = next_id++;
    s_pending->set(id, move(on_decoded));
    auto on_resolved = [id](ImageDecoderClient::DecodedImage& image) -> ErrorOr<void> {
        did_finish(id, image.first_frame->bitmap_sharing_pixels());
        return {};
    };
    auto on_rejected = [id](Error&) { did_finish(id, {}); };
    (void)(*s_decoder)->decode_image(ImageDecoderClient::share_encoded_data(data), move(on_resolved), move(on_rejected), ideal_size);
}

}
