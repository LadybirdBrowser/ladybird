/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SystemTheme.h>
#include <LibImageDecoderClient/Client.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionToolbarIcons.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ImageDecoderManager.h>
#include <LibWebView/Utilities.h>

namespace WebView {

// The largest file of an icon that is decoded. Icons are a few KiB, and the decoder gets the whole file.
static constexpr size_t MAXIMUM_ICON_FILE_SIZE = 4 * MiB;
// The largest icon that is kept. The toolbar shows icons at a few dozen pixels, and each one stays in memory.
static constexpr int MAXIMUM_ICON_SIZE = 512;
// The size that the decoder is asked for, for the formats that it can decode at any size.
static constexpr Gfx::IntSize IDEAL_ICON_SIZE { 32, 32 };

class SVGIconView final : public HeadlessWebView {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<SVGIconView>> create()
    {
        auto path = LexicalPath::join(s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
        auto theme = TRY(Gfx::load_system_theme(path.string()));
        auto view = adopt_own(*new SVGIconView(move(theme)));
        TRY(view->initialize_tab(Web::HTML::VisibilityState::Hidden));
        return view;
    }

private:
    explicit SVGIconView(Core::AnonymousBuffer theme)
        : HeadlessWebView(move(theme), { 32, 32 })
    {
        m_is_icon_renderer = true;
    }
};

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
    auto const& url_path = sidebar ? extension.sidebar_icon_url_path() : extension.action_icon_url_path();
    if (!url_path.has_value())
        return {};
    Key key { extension.load_serial(), *url_path };
    if (auto icon = m_icons.get(key); icon.has_value())
        return icon->bitmap;

    m_icons.set(key, {});
    extension.read_resource_in_background(*url_path, ExtensionResourceAccess::All, {}, [weak_this = make_weak_ptr(), key](Optional<ExtensionResource> resource) {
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
    });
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
        m_timeout = nullptr;
        m_view = nullptr;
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
        if (bitmap->width() > MAXIMUM_ICON_SIZE || bitmap->height() > MAXIMUM_ICON_SIZE) {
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

void ExtensionToolbarIcons::render_next_svg()
{
    auto request = ++m_request;
    if (m_svg_icons.is_empty()) {
        m_view = nullptr;
        return;
    }

    // A failed favicon decode needn't change the page's favicon, so it may never report one.
    m_timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [this, request] {
        finish_svg(request, {});
    });
    m_timeout->start();
    if (m_view) {
        load_svg();
        return;
    }

    auto view = SVGIconView::create();
    if (view.is_error()) {
        Core::deferred_invoke([weak_this = make_weak_ptr(), request] {
            if (weak_this)
                weak_this->finish_svg(request, {});
        });
        return;
    }
    m_view = view.release_value();
    m_view->on_web_content_crashed = [this](auto) {
        Core::deferred_invoke([weak_this = make_weak_ptr(), request = m_request] {
            if (weak_this)
                weak_this->finish_svg(request, {});
        });
    };
    m_view->on_load_finish = [this](auto const& url) {
        if (url == URL::about_blank())
            load_svg();
    };
}

void ExtensionToolbarIcons::load_svg()
{
    auto encoded = encode_base64(m_svg_icons.first().data);
    if (encoded.is_error()) {
        Core::deferred_invoke([weak_this = make_weak_ptr(), request = m_request] {
            if (weak_this)
                weak_this->finish_svg(request, {});
        });
        return;
    }
    // Another favicon change from the outgoing document may arrive before the navigation commits.
    auto prefix = ByteString::formatted("data:image/svg+xml;request={};base64,", m_request);
    m_view->on_favicon_change = [this, request = m_request, prefix](auto bitmap, auto url) {
        if (!bitmap.has_value() || !url.has_value() || !url->serialize().bytes_as_string_view().starts_with(prefix))
            return;
        auto result = bitmap->size() == IDEAL_ICON_SIZE ? bitmap->to_shareable_bitmap() : Gfx::ShareableBitmap {};
        Core::deferred_invoke([weak_this = make_weak_ptr(), request, result = move(result)] {
            if (weak_this)
                weak_this->finish_svg(request, result.is_valid() ? Optional<Gfx::ShareableBitmap> { result } : OptionalNone {});
        });
    };
    m_view->load_html(ByteString::formatted(R"(<link rel="icon" href="{}{}">)", prefix, encoded.value()));
}

void ExtensionToolbarIcons::finish_svg(u64 request, Optional<Gfx::ShareableBitmap> bitmap)
{
    if (request != m_request || m_svg_icons.is_empty())
        return;
    m_timeout = nullptr;
    if (!bitmap.has_value())
        m_view = nullptr;
    auto icon = m_svg_icons.take_first();
    render_next_svg();
    did_finish(move(icon.key), move(bitmap));
}

void ExtensionToolbarIcons::did_finish(Key key, Optional<Gfx::ShareableBitmap> bitmap)
{
    auto icon = m_icons.get(key);
    if (!icon.has_value() || !icon->is_pending)
        return;
    m_icons.set(key, { .is_pending = false, .bitmap = move(bitmap) });
    release_decoder_if_idle();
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
