/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Debug.h>
#include <LibCore/Promise.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibImageDecoderClient/Client.h>
#include <LibURL/Parser.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/Favicon.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(Favicon);

// FIXME: Calculate size based on device pixel ratio
static constexpr Gfx::IntSize favicon_size { 32, 32 };

GC::Ref<Favicon> Favicon::create(URL::URL url, NonnullRefPtr<Gfx::Bitmap const> bitmap, GC::Ptr<DecodedImageData> svg_image, CSS::PreferredColorScheme svg_color_scheme)
{
    return GC::Heap::the().allocate<Favicon>(move(url), move(bitmap), svg_image, svg_color_scheme);
}

Favicon::Favicon(URL::URL url, NonnullRefPtr<Gfx::Bitmap const> bitmap, GC::Ptr<DecodedImageData> svg_image, CSS::PreferredColorScheme svg_color_scheme)
    : m_url(move(url))
    , m_bitmap(move(bitmap))
    , m_svg_image(svg_image)
    , m_svg_color_scheme(svg_color_scheme)
{
}

Favicon::~Favicon() = default;

void Favicon::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_svg_image);
}

RefPtr<Gfx::Bitmap const> Favicon::rasterize_svg(DecodedImageData const& image, CSS::PreferredColorScheme color_scheme)
{
    auto frame = image.vector_frame(favicon_size, color_scheme);
    if (!frame.has_value())
        return {};
    return frame->bitmap_sharing_pixels();
}

GC::Ptr<Favicon> Favicon::of_link_element(HTMLLinkElement const& link)
{
    return static_cast<Favicon*>(DOM::RustFFI::rust_html_link_element_favicon(&link));
}

bool Favicon::update_svg_for_color_scheme(CSS::PreferredColorScheme color_scheme)
{
    if (!m_svg_image || m_svg_color_scheme == color_scheme)
        return false;

    auto bitmap = rasterize_svg(*m_svg_image, color_scheme);
    if (!bitmap)
        return false;
    m_bitmap = bitmap.release_nonnull();
    m_svg_color_scheme = color_scheme;
    return true;
}

NonnullRefPtr<Core::Promise<GC::Root<Favicon>>> Favicon::decode(ReadonlyBytes favicon_data, URL::URL icon_url, URL::URL const& response_url, Optional<MimeSniff::MimeType> const& mime_type, GC::Ref<DOM::Document> document)
{
    auto promise = Core::Promise<GC::Root<Favicon>>::construct();

    auto is_svg_icon = (mime_type.has_value() && mime_type.value().essence() == "image/svg+xml"sv) || response_url.basename().ends_with(".svg"sv);

    if (is_svg_icon) {
        SVG::decode_svg_image(document->page(), response_url, favicon_data)
            ->when_resolved([promise, icon_url = move(icon_url), document = GC::Root(document)](auto& image_data) {
                auto color_scheme = document->page().preferred_color_scheme();
                auto bitmap = rasterize_svg(*image_data, color_scheme);
                if (!bitmap) {
                    promise->reject(Error::from_string_view("Failed to get bitmap from SVG favicon"sv));
                    return;
                }
                promise->resolve(GC::make_root(create(icon_url, bitmap.release_nonnull(), image_data.ptr(), color_scheme)));
            })
            .when_rejected([promise](Error& error) {
                promise->reject(move(error));
            });
        return promise;
    }

    auto on_failed_decode = [response_url, promise]([[maybe_unused]] Error& error) {
        dbgln_if(IMAGE_DECODER_DEBUG, "Failed to decode favicon {}: {}", response_url, error);
        promise->reject(move(error));
    };

    auto on_successful_decode = [icon_url = move(icon_url), promise](Web::Platform::DecodedImage& decoded_image) -> ErrorOr<void> {
        // NB: Only the first frame is used, so an animation the decoder opened is stopped right away.
        if (decoded_image.session_id != 0)
            Platform::ImageCodecPlugin::the().stop_animation_decode(decoded_image.session_id);
        auto favicon_bitmap = decoded_image.frames[0].bitmap;
        dbgln_if(IMAGE_DECODER_DEBUG, "Decoded favicon, {}", favicon_bitmap->size());

        promise->resolve(GC::make_root(create(icon_url, favicon_bitmap.release_nonnull())));
        return {};
    };

    (void)Platform::ImageCodecPlugin::the().decode_image(ImageDecoderClient::share_encoded_data(favicon_data), {}, move(on_successful_decode), move(on_failed_decode));

    return promise;
}

// https://html.spec.whatwg.org/multipage/links.html#rel-icon:the-link-element-3
void load_fallback_favicon_if_needed(GC::Ref<DOM::Document> document)
{
    // NB: A headless page shows no favicon.
    if (document->page().client().is_headless())
        return;

    // In the absence of a link with the icon keyword, for Document objects whose URL's scheme is an HTTP(S) scheme,
    // user agents may instead run these steps in parallel:
    if (document->has_active_favicon())
        return;
    if (!document->url().scheme().is_one_of("http"sv, "https"sv))
        return;
    bool has_icon_link = false;
    document->for_each_in_subtree_of_type<HTMLLinkElement>([&](HTMLLinkElement const& link) {
        has_icon_link = DOM::RustFFI::rust_html_link_element_has_icon_link_type(&link);
        return has_icon_link ? TraversalDecision::Break : TraversalDecision::Continue;
    });
    if (has_icon_link)
        return;

    // AD-HOC: Don't load fallback favicon for auxiliary browsing contexts (popup windows).
    // This matches the behavior observed in Chrome and Firefox, and avoids unnecessary network requests
    // that can interfere with Content Security Policy violation reporting.
    // See: https://github.com/whatwg/html/issues/12082
    if (auto browsing_context = document->browsing_context(); browsing_context->is_auxiliary())
        return;

    // 1. Let request be a new request whose URL is the URL record obtained by resolving the URL "/favicon.ico" against
    //    the Document object's URL, client is the Document object's relevant settings object, destination is "image",
    //    credentials mode is "include", and whose use-URL-credentials flag is set.
    auto favicon_url = URL::Parser::basic_parse("/favicon.ico"sv, document->url());
    if (!favicon_url.has_value())
        return;

    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(favicon_url.release_value());
    request->set_client(document->relevant_settings_object().address());
    request->set_destination(Fetch::Infrastructure::Request::Destination::Image);
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);
    // AD-HOC: The icon of a page does not prompt the end user for credentials.
    request->set_prompts_for_credentials(false);

    // 2. Fetch request, with processResponse set to the following steps given response response:
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(document, request), [](auto& document, auto& request, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        auto mime_type = Fetch::Infrastructure::extract_mime_type(response->header_list());
        auto icon_url = request->url();
        auto response_url = response->url().value_or(icon_url);

        auto process_body = GC::create_function(GC::Heap::the(), GC::captures(document, move(icon_url), move(response_url), move(mime_type)), [](auto& document, auto& icon_url, auto& response_url, auto& mime_type, ByteBuffer body) {
            Favicon::decode(body, icon_url, response_url, mime_type, document)
                ->when_resolved(GC::weak_callback(*document, [](DOM::Document& document, GC::Root<Favicon>& favicon) {
                    auto navigable = document.navigable();
                    if (!navigable || !navigable->is_traversable() || !document.is_fully_active())
                        return;
                    if (document.has_active_favicon())
                        return;
                    document.set_fallback_svg_favicon(favicon->is_svg() ? favicon.ptr() : nullptr);
                    navigable->page().client().page_did_change_favicon(document.id(), favicon->url(), favicon->bitmap(), FaviconChangeCause::Page);
                }));
        });
        auto process_body_error = GC::create_function(GC::Heap::the(), [](Streams::StreamError) {
        });

        // Check for failed favicon response
        if (!Fetch::Infrastructure::is_ok_status(response->status()) || !response->body()) {
            return;
        }

        // 1. Use response's unsafe response as an icon as if it had been declared using the icon keyword.
        if (auto body = response->unsafe_response()->body())
            body->fully_read(document->relevant_settings_object(), process_body, process_body_error, GC::Ref { document->relevant_settings_object() });
    });

    Fetch::Fetching::fetch(document->relevant_settings_object(), request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
}

}
