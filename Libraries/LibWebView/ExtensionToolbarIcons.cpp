/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/Bitmap.h>
#include <LibImageDecoderClient/Client.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Fetch/Infrastructure/DataURL.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ImageDecoderManager.h>
#include <LibWebView/WebContentClient.h>

namespace WebView {

// The largest file of an icon that is decoded. Icons are a few KiB, and the decoder gets the whole file.
static constexpr size_t MAXIMUM_ICON_FILE_SIZE = 4 * MiB;
// The largest icon that is kept. The toolbar shows icons at a few dozen pixels, and each one stays in memory.
static constexpr int MAXIMUM_ICON_SIZE = 512;
// The size that the decoder is asked for, for the formats that it can decode at any size.
static constexpr Gfx::IntSize IDEAL_ICON_SIZE { 32, 32 };

ExtensionToolbarIcons::ExtensionToolbarIcons(Function<void()> on_icon_decoded, Use use)
    : m_on_icon_decoded(move(on_icon_decoded))
    , m_use(use)
{
}

ExtensionToolbarIcons::~ExtensionToolbarIcons()
{
    m_icons.clear();
    m_svg_icons.clear();
    close_svg_renderer();
    release_decoder_if_idle();
}

Optional<Gfx::ShareableBitmap> ExtensionToolbarIcons::icon_of(Extension const& extension, Web::CSS::PreferredColorScheme color_scheme, ExtensionButton button, RetryFailedIcon retry_failed_icon)
{
    auto const& url_path = button == ExtensionButton::Sidebar ? extension.sidebar_icon_url_path()
        : button == ExtensionButton::PageAction               ? extension.page_action_icon_url_path()
                                                              : extension.action_icon_url_path(color_scheme);
    if (!url_path.has_value())
        return {};
    return icon_for_path(extension, *url_path, color_scheme, retry_failed_icon);
}

void ExtensionToolbarIcons::prepare_for_menu()
{
    // Make room for a new menu before starting any reads. Keep pending entries so that their
    // callbacks cannot be mistaken for replies to later requests for the same file.
    if (m_icons.size() > maximum_menu_icons)
        m_icons.remove_all_matching([](Key const&, Icon const& icon) { return !icon.is_pending; });
}

Optional<Gfx::ShareableBitmap> ExtensionToolbarIcons::icon_for_path(Extension const& extension, String const& path, Web::CSS::PreferredColorScheme color_scheme, RetryFailedIcon retry_failed_icon)
{
    Key key { extension.load_serial(), path, color_scheme };
    if (auto icon = m_icons.get(key); icon.has_value() && (!icon->retryable || m_notifying || retry_failed_icon == RetryFailedIcon::No))
        return icon->bitmap;

    // Menus can have many more icons than toolbar buttons, and change on every opening. As each
    // request completes the open menu looks up its outstanding icons again, starting the next one.
    if (m_use == Use::Menu) {
        size_t pending = 0;
        for (auto const& entry : m_icons)
            pending += entry.value.is_pending;
        if (pending >= 4 || m_icons.size() >= 2 * maximum_menu_icons)
            return {};
    }

    m_icons.set(key, {});
    if (m_use == Use::Menu && path.bytes_as_string_view().starts_with("data:"sv)) {
        Core::deferred_invoke([weak_this = make_weak_ptr(), key] {
            if (!weak_this)
                return;
            if (auto url = URL::Parser::basic_parse(key.path); url.has_value()) {
                auto data = Web::Fetch::Infrastructure::process_data_url(*url);
                if (!data.is_error() && !data.value().body.is_empty() && data.value().mime_type.essence().bytes_as_string_view().starts_with("image/"sv)) {
                    weak_this->decode(key, move(data.value().body), data.value().mime_type.essence().to_byte_string());
                    return;
                }
            }
            weak_this->did_finish(key, {});
        });
        return {};
    }
    auto on_read = [weak_this = make_weak_ptr(), key](Optional<ExtensionResource> resource) {
        if (!weak_this || !weak_this->m_icons.contains(key))
            return;
        if (!resource.has_value() || resource->data.is_empty() || resource->data.size() > MAXIMUM_ICON_FILE_SIZE) {
            weak_this->did_finish(key, {});
            return;
        }
        Optional<ByteString> mime_type;
        for (auto const& header : resource->response_headers) {
            if (header.name.equals_ignoring_ascii_case("Content-Type"sv))
                mime_type = header.value;
        }
        weak_this->decode(key, move(resource->data), move(mime_type));
    };
    extension.read_resource_in_background(path, ExtensionResourceAccess::All, {}, move(on_read), MAXIMUM_ICON_FILE_SIZE);
    return {};
}

void ExtensionToolbarIcons::keep_only(Vector<u64> const& load_serials)
{
    m_icons.remove_all_matching([&](Key const& key, Icon const&) {
        return !load_serials.contains_slow(key.load_serial);
    });
    bool canceled = !m_svg_icons.is_empty() && !m_icons.contains(m_svg_icons.first().key);
    m_svg_icons.remove_all_matching([&](auto const& icon) { return !m_icons.contains(icon.key); });
    if (canceled) {
        close_svg_renderer();
        render_next_svg();
    }
    release_decoder_if_idle();
}

void ExtensionToolbarIcons::decode(Key key, ByteBuffer data, Optional<ByteString> mime_type)
{
    if (mime_type.has_value() && mime_type->equals_ignoring_ascii_case("image/svg+xml"sv)) {
        m_svg_icons.append({ move(key), move(data) });
        if (m_svg_icons.size() == 1)
            render_next_svg();
        return;
    }

    if (!m_decoder) {
        auto decoder = [] -> ErrorOr<NonnullRefPtr<ImageDecoderClient::Client>> {
            auto channel = TRY(IPC::open_channel<ImageDecoderClient::Client>());
            TRY(ImageDecoderManager::the().connect_browser_client(move(channel.peer_end)));
            return channel.connection;
        }();
        if (decoder.is_error()) {
            warnln("Could not decode the icon of an extension: {}", decoder.error());
            did_finish(key, {});
            return;
        }
        m_decoder = decoder.release_value();
        m_decoder->on_death = [this] {
            // NB: A decoder that died answers no more, so what waits for it gets no icon. An icon whose file is still
            //     being read goes to the next decoder.
            Core::deferred_invoke([decoder = move(m_decoder)] { });
            ImageDecoderManager::the().process_did_release_decoder(ImageDecoderManager::browser_client_id);
            Vector<Key> pending;
            for (auto const& [icon_key, icon] : m_icons) {
                if (icon.is_pending && icon.is_decoding)
                    pending.append(icon_key);
            }
            for (auto const& icon_key : pending)
                did_finish(icon_key, {});
        };
    }

    auto on_resolved = [weak_this = make_weak_ptr(), key](ImageDecoderClient::DecodedImage& image) -> ErrorOr<void> {
        if (!weak_this)
            return {};
        auto bitmap = image.first_frame->bitmap_sharing_pixels();
        // Bound the decoded menu cache to 4 MiB of pixels per extension.
        auto max_size = weak_this->m_use == Use::Menu ? 128 : MAXIMUM_ICON_SIZE;
        if (bitmap->width() > max_size || bitmap->height() > max_size) {
            weak_this->did_finish(key, {});
            return {};
        }
        auto shareable = bitmap->to_bitmap_backed_by_anonymous_buffer();
        if (shareable.is_error()) {
            weak_this->did_finish(key, {});
            return {};
        }
        weak_this->did_finish(key, Gfx::ShareableBitmap { shareable.release_value(), Gfx::ShareableBitmap::ConstructWithKnownGoodBitmap });
        return {};
    };
    auto on_rejected = [weak_this = make_weak_ptr(), key](Error&) {
        if (weak_this)
            weak_this->did_finish(key, {});
    };
    if (auto icon = m_icons.find(key); icon != m_icons.end())
        icon->value.is_decoding = true;
    (void)m_decoder->decode_image(ImageDecoderClient::share_encoded_data(data), move(on_resolved), move(on_rejected), IDEAL_ICON_SIZE);
}

void ExtensionToolbarIcons::close_svg_renderer()
{
    if (auto renderer = move(m_svg_renderer); renderer && renderer->is_open())
        renderer->close_server_if_unused();
}

void ExtensionToolbarIcons::render_next_svg()
{
    if (m_svg_icons.is_empty()) {
        close_svg_renderer();
        return;
    }

    if (!m_svg_renderer || !m_svg_renderer->is_open()) {
        auto renderer = Application::the().launch_web_content_process_without_page(Application::default_session());
        if (renderer.is_error()) {
            Core::deferred_invoke([weak_this = make_weak_ptr(), key = m_svg_icons.first().key] {
                if (weak_this)
                    weak_this->finish_svg(key, {}, true);
            });
            return;
        }
        m_svg_renderer = renderer.release_value();
    }

    auto const& icon = m_svg_icons.first();
    auto on_reply = [weak_this = make_weak_ptr(), key = icon.key](IPC::ReplyOr<Optional<Gfx::ShareableBitmap>> reply) {
        if (!weak_this || weak_this->m_svg_icons.is_empty() || weak_this->m_svg_icons.first().key != key)
            return;
        if (reply.is_error()) {
            auto renderer = move(weak_this->m_svg_renderer);
            if (reply.error() == IPC::ReplyError::TimedOut)
                end_unresponsive_helper(*renderer);
            else if (renderer->is_open())
                renderer->close_server_if_unused();
            weak_this->finish_svg(key, {}, true);
            return;
        }
        auto bitmap = reply.release_value();
        if (bitmap.has_value() && (!bitmap->is_valid() || bitmap->bitmap()->size() != IDEAL_ICON_SIZE))
            bitmap.clear();
        weak_this->finish_svg(key, move(bitmap), false);
    };
    m_svg_renderer->render_svg_icon(ImageDecoderClient::share_encoded_data(icon.data), IDEAL_ICON_SIZE, icon.key.color_scheme, { move(on_reply), { .time_limit = helper_response_timeout } });
}

void ExtensionToolbarIcons::finish_svg(Key key, Optional<Gfx::ShareableBitmap> bitmap, bool retryable)
{
    if (m_svg_icons.is_empty() || m_svg_icons.first().key != key)
        return;
    m_svg_icons.take_first();
    render_next_svg();
    did_finish(move(key), move(bitmap), retryable);
}

void ExtensionToolbarIcons::did_finish(Key key, Optional<Gfx::ShareableBitmap> bitmap, bool retryable)
{
    auto icon = m_icons.get(key);
    if (!icon.has_value() || !icon->is_pending)
        return;
    m_icons.set(key, { .is_pending = false, .retryable = retryable, .bitmap = move(bitmap) });
    release_decoder_if_idle();
    // The Hub looks up every icon again from this callback. Only a later request should retry a failed process.
    TemporaryChange notifying { m_notifying, true };
    m_on_icon_decoded();
}

// NB: The decoder ends once nothing needs it, and a new one starts for the next icon.
void ExtensionToolbarIcons::release_decoder_if_idle()
{
    if (!m_decoder)
        return;
    for (auto const& [icon_key, icon] : m_icons) {
        if (icon.is_decoding)
            return;
    }
    m_decoder->on_death = nullptr;
    // NB: This may run in a callback of the decoder's connection, which must outlive it.
    Core::deferred_invoke([decoder = move(m_decoder)] { });
    ImageDecoderManager::the().process_did_release_decoder(ImageDecoderManager::browser_client_id);
}

}
