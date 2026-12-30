/*
 * Copyright (c) 2023-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibAudio/RecordStream.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakHashMap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoading.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/XMLDocument.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintableTypes.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGForeignObjectElement.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::SVG {

struct DocumentObserverRoot : RefCounted<DocumentObserverRoot> {
    GC_HOLDS_NO_CELL_EDGES;

    explicit DocumentObserverRoot(DOM::DocumentObserver& observer)
        : observer(observer)
    {
    }

    GC::Root<DOM::DocumentObserver> observer;
};

GC_DEFINE_ALLOCATOR(SVGPageClient);

extern "C" {
HTML::DecodedImageData* web_rust_decoded_image_data_create_vector(SVGSVGElement&);
// Defined in Bindings/Rust/src/html/shared_resource_request.rs.
void web_rust_shared_resource_request_svg_decoded(GC::ForeignCell& request, HTML::DecodedImageData*, bool is_cors_cross_origin);
}

static GC::WeakHashMap<Page, SVGPageClient>& shared_svg_page_clients()
{
    static NeverDestroyed<GC::WeakHashMap<Page, SVGPageClient>> page_clients;
    return *page_clients;
}

void redraw_svg_images_for_environment_change(Page& host_page, DOM::StyleEnvironmentChange changes)
{
    GC::Ptr<SVGPageClient> page_client = shared_svg_page_clients().get(host_page);
    if (!page_client)
        return;
    // NB: The SVG page hosts the images that its images draw themselves.
    redraw_svg_images_for_environment_change(page_client->page(), changes);
    page_client->record_style_environment_change(changes);
    page_client->request_frame();
}

static GC::Ref<SVGPageClient> shared_svg_page_client_for_page(GC::Ref<Page> host_page)
{
    auto& page_clients = shared_svg_page_clients();
    if (auto* page_client = page_clients.get(host_page))
        return *page_client;

    auto page_client = SVGPageClient::create(*host_page);
    auto page = Page::create(*page_client);
    page->set_is_scripting_enabled(false);
    page_client->m_svg_page = page.ptr();
    page->set_top_level_traversable(HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {}));
    page_clients.set(host_page, page_client);
    return page_client;
}

Optional<ScopedSVGImageDocument> ScopedSVGImageDocument::create_if_needed(GC::Ptr<DOM::Document const> document, FrameRequests frame_requests)
{
    if (!document || !document->is_decoded_svg())
        return {};

    return ScopedSVGImageDocument { *const_cast<DOM::Document*>(document.ptr()), frame_requests };
}

ScopedSVGImageDocument::ScopedSVGImageDocument(DOM::Document& document, FrameRequests frame_requests)
    : m_page_client(as<SVGPageClient>(document.page().client()))
    , m_navigable(m_page_client->page().local_traversable())
    , m_window(m_page_client->window())
    , m_previous_document(m_window->associated_document())
    , m_previous_current_image_data(m_page_client->current_svg_image_data())
    , m_should_unsuppress_frame_requests(frame_requests == FrameRequests::Suppress)
{
    VERIFY(document.is_decoded_svg());

    if (m_should_unsuppress_frame_requests)
        m_page_client->suppress_frame_requests();

    GC::Ptr<HTML::DecodedImageData> current_image_data;

    for (auto& image : m_page_client->m_svg_image_data) {
        if (&image.svg_document() == &document) {
            current_image_data = &image;
            break;
        }
    }

    m_page_client->set_current_svg_image_data(current_image_data);

    document.set_browsing_context(m_navigable->active_browsing_context());
    document.set_window(*m_window);
    m_window->set_associated_document(document);
    m_navigable->set_active_document(document);
}

ScopedSVGImageDocument::ScopedSVGImageDocument(ScopedSVGImageDocument&& other)
    : m_page_client(other.m_page_client)
    , m_navigable(other.m_navigable)
    , m_window(other.m_window)
    , m_previous_document(other.m_previous_document)
    , m_previous_current_image_data(move(other.m_previous_current_image_data))
    , m_should_unsuppress_frame_requests(other.m_should_unsuppress_frame_requests)
    , m_is_active(exchange(other.m_is_active, false))
{
}

ScopedSVGImageDocument::~ScopedSVGImageDocument()
{
    if (!m_is_active)
        return;

    m_navigable->set_active_document(m_previous_document);
    m_window->set_associated_document(m_previous_document);

    m_page_client->set_current_svg_image_data(m_previous_current_image_data.ptr());
    if (m_should_unsuppress_frame_requests)
        m_page_client->unsuppress_frame_requests();
}

NonnullRefPtr<SVGImageDecodePromise> decode_svg_image(GC::Ref<Page> host_page, URL::URL const& url, ReadonlyBytes data)
{
    auto encoding = determine_xml_encoding(data);
    auto source = TextCodec::decode_to_utf8(data, *TextCodec::decoder_for(encoding), TextCodec::ErrorMode::Fatal);
    if (source.is_error())
        return SVGImageDecodePromise::rejected(source.release_error());

    auto page_client = shared_svg_page_client_for_page(host_page);
    auto& page = page_client->page();

    auto document = DOM::Document::create<DOM::XMLDocument>(page, page_client->window(), url);
    document->set_content_type("image/svg+xml"_utf16_fly_string);
    document->set_encoding(Utf16String::from_utf8(encoding));
    document->set_origin(URL::Origin::create_opaque());

    ScopedSVGImageDocument scoped_document { *document, ScopedSVGImageDocument::FrameRequests::Suppress };

    auto parse_failed = [&] {
        if (auto error = XMLParser::parse_document(document, source.value(), XMLScriptingSupport::Disabled, PreserveXMLComments::No); error.has_value()) {
            dbgln("SVGDecodedImageData: Failed to parse SVG: {}", *error);
            return true;
        }
        return false;
    }();
    // A parse error fails the image outright, as it does in Blink (SVGImage::DataChanged reports kSizeUnavailable once
    // XMLErrors has replaced the document's root) and Gecko (VectorImage::OnSVGDocumentParsed calls OnSVGDocumentError
    // when no SVG root came out of the parse) — whatever the builder had made of the document before the error isn't
    // shown as if it were the image.
    if (parse_failed)
        return SVGImageDecodePromise::rejected(Error::from_string_literal("SVGDecodedImageData: Failed to parse SVG"));

    auto* svg_root = document->first_child_of_type<SVG::SVGSVGElement>();
    if (!svg_root) {
        dbgln("SVGDecodedImageData: Invalid SVG input (no SVGSVGElement found)");
        return SVGImageDecodePromise::rejected(Error::from_string_literal("SVGDecodedImageData: Invalid SVG input"));
    }
    auto promise = SVGImageDecodePromise::construct();
    auto observer = DOM::DocumentObserver::create(*document);
    // Keep the loading state alive until the document finishes loading its internal resources.
    // NB: The observer's own function cannot keep the observer alive, as what it captures is traced from the observer.
    auto observer_root = make_ref_counted<DocumentObserverRoot>(*observer);
    observer->set_document_completely_loaded(GC::create_function(GC::Heap::the(), GC::captures(page_client, document, GC::Ref { *svg_root }, move(observer_root), promise), [](auto& page_client, auto& document, auto& svg_root, auto& observer_root, auto& promise) {
        observer_root->observer->set_document_completely_loaded(nullptr);
        // NB: Whether the image holds foreign content decides how it is drawn, see web_svg_image_render().
        bool holds_foreign_content = false;
        document->template for_each_in_subtree_of_type<SVGForeignObjectElement>([&](auto&) {
            holds_foreign_content = true;
            return TraversalDecision::Break;
        });
        document->set_decoded_svg_holds_foreign_content(holds_foreign_content);
        GC::Ref svg_image_data = *web_rust_decoded_image_data_create_vector(svg_root);
        page_client->register_svg_image_data(svg_image_data);
        promise->resolve(svg_image_data);
    }));
    return promise;
}

static RefPtr<Gfx::Bitmap const> rasterize_icon(HTML::DecodedImageData const& image, Gfx::IntSize size, CSS::PreferredColorScheme color_scheme)
{
    auto natural = image.natural_size();
    for (auto dimension : { natural.width, natural.height }) {
        if (dimension.has_value() && *dimension <= 0)
            return {};
    }

    auto frame_size = size;
    if (natural.aspect_ratio.has_value()) {
        auto ratio = natural.aspect_ratio->to_double();
        if (ratio > size.aspect_ratio())
            frame_size.set_height(max(1, static_cast<int>(round(size.width() / ratio))));
        else
            frame_size.set_width(max(1, static_cast<int>(round(size.height() * ratio))));
    }
    auto frame = image.vector_frame(frame_size, color_scheme);
    if (!frame.has_value())
        return {};
    auto bitmap = frame->bitmap_sharing_pixels();
    if (frame_size == size)
        return bitmap;

    auto padded = bitmap->cropped({ (frame_size.width() - size.width()) / 2, (frame_size.height() - size.height()) / 2, size.width(), size.height() }, Gfx::Color::Transparent);
    if (padded.is_error())
        return {};
    return padded.release_value();
}

NonnullRefPtr<Core::Promise<RefPtr<Gfx::Bitmap const>>> render_svg_icon(GC::Ref<Page> host_page, ReadonlyBytes data, Gfx::IntSize size, CSS::PreferredColorScheme color_scheme)
{
    auto result = Core::Promise<RefPtr<Gfx::Bitmap const>>::construct();
    decode_svg_image(host_page, URL::about_blank(), data)
        ->when_resolved([result, size, color_scheme](auto& image) {
            result->resolve(rasterize_icon(*image, size, color_scheme));
        })
        .when_rejected([result](Error&) {
            result->resolve(nullptr);
        });
    return result;
}

static SVGPageClient& page_client_of(DOM::Document& document)
{
    return as<SVGPageClient>(document.page().client());
}

// An SVG image inside another SVG image has an SVG page as its host. Walk up to the page that shows the outermost one.
static Compositor::CompositorHost* host_compositor_of(DOM::Document& document)
{
    GC::Ref<Page> page = page_client_of(document).m_host_page;
    while (page->client().is_svg_page_client())
        page = static_cast<SVGPageClient&>(page->client()).m_host_page;
    return page->client().compositor_host();
}

static Painting::VectorImageKey vector_image_key(i32 css_width, i32 css_height, float raster_scale, u8 color_scheme)
{
    return { { CSSPixels::from_raw(css_width), CSSPixels::from_raw(css_height) }, raster_scale, static_cast<CSS::PreferredColorScheme>(color_scheme) };
}

static Layout::RustFFI::DocumentHost const* host_if_created(DOM::Document& document)
{
    return document.layout_node_arena_if_created() ? document.layout_node_arena().host() : nullptr;
}

static Gfx::IntSize raster_size_of(Painting::VectorImageKey const& key)
{
    return {
        max(1, static_cast<int>(lroundf(key.css_size.width().to_float() * key.raster_scale))),
        max(1, static_cast<int>(lroundf(key.css_size.height().to_float() * key.raster_scale))),
    };
}

extern "C" {
void web_svg_image_sizing(SVGSVGElement& root, DOM::RustFFI::VectorSizing* sizing);
Layout::RustFFI::DocumentHost const* web_svg_image_kept_rendering(SVGSVGElement& root, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme);
Layout::RustFFI::DocumentHost const* web_svg_image_render(SVGSVGElement& root, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme, bool color_scheme_changed);
Gfx::DecodedImageFrame* web_svg_image_rasterize(SVGSVGElement& root, Layout::RustFFI::DocumentHost const* host, i32 css_width, i32 css_height, u8 color_scheme, i32 width, i32 height);
void web_svg_image_continue_animations(SVGSVGElement& root);
void web_svg_image_tear_down(SVGSVGElement& root);
void web_svg_decode_image_of_shared_resource_request(GC::ForeignCell& request, DOM::Document& document, URL::FFI::RustUrl const& raw_url, ReadonlyBytes bytes, bool is_cors_cross_origin);
}

extern "C" {

void web_svg_decode_image_of_shared_resource_request(GC::ForeignCell& request, DOM::Document& document, URL::FFI::RustUrl const& raw_url, ReadonlyBytes bytes, bool is_cors_cross_origin)
{
    URL::URL url;
    url.set_from_rust(raw_url);
    // NB: The decode waits for the image's document to load completely, which it may never do, and its promise keeps
    //     both handlers. So they hold the request weakly: its document keeps it alive for as long as it is needed.
    auto finish = [weak_request = GC::Weak<GC::ForeignCell> { request }, is_cors_cross_origin](HTML::DecodedImageData* image_data) {
        if (auto request = weak_request.ptr())
            web_rust_shared_resource_request_svg_decoded(*request, image_data, is_cors_cross_origin);
    };
    decode_svg_image(document.page(), url, bytes)
        ->when_resolved([finish](auto& image_data) { finish(image_data.ptr()); })
        .when_rejected([finish](Error&) { finish(nullptr); });
}

// https://svgwg.org/svg2-draft/coords.html#SizingSVGInCSS
void web_svg_image_sizing(SVGSVGElement& root, DOM::RustFFI::VectorSizing* sizing)
{
    auto& document = root.document();
    {
        ScopedSVGImageDocument scoped_document { document, ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage };
        document.update_style();
        auto const* sizing_values = root.style_group<CSS::ComputedValues::SizingValues>();
        VERIFY(sizing_values);
        auto absolute_length = [](auto const& size, bool& has_value, i32& value) {
            double pixels = 0;
            has_value = CSS::ComputedValuesFFI::rust_computed_size_absolute_length_px(&size, &pixels);
            if (has_value)
                value = CSSPixels::nearest_value_for(pixels).raw_value();
        };
        absolute_length(sizing_values->width, sizing->has_width, sizing->width);
        absolute_length(sizing_values->height, sizing->has_height, sizing->height);
    }
}

Layout::RustFFI::DocumentHost const* web_svg_image_kept_rendering(SVGSVGElement& root, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme)
{
    // NB: The lookup only reads the layout host and its render state, so the image document does not become the active
    //     one for it.
    auto& document = root.document();
    auto ffi_key = Painting::vector_image_key_to_ffi(vector_image_key(css_width, css_height, raster_scale, color_scheme));
    if (auto const* host = host_if_created(document); host && Layout::RustFFI::render_state_has_vector_image(host, &ffi_key))
        return host;
    return nullptr;
}

Layout::RustFFI::DocumentHost const* web_svg_image_render(SVGSVGElement& root, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme, bool color_scheme_changed)
{
    auto& document = root.document();
    auto key = vector_image_key(css_width, css_height, raster_scale, color_scheme);
    auto ffi_key = Painting::vector_image_key_to_ffi(key);
    ScopedSVGImageDocument scoped_document { document, ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage };
    auto& navigable = *document.navigable();
    auto& page_client = page_client_of(document);

    auto previous_viewport_size = navigable.viewport_size();
    ScopeGuard restore_viewport_size = [&] {
        navigable.set_viewport_size(previous_viewport_size);
        document.set_needs_media_query_evaluation();
    };

    auto previous_device_pixels_per_css_pixel = page_client.device_pixels_per_css_pixel();
    page_client.set_device_pixels_per_css_pixel(key.raster_scale);
    ScopeGuard restore_device_pixels_per_css_pixel = [&] {
        page_client.set_device_pixels_per_css_pixel(previous_device_pixels_per_css_pixel);
    };

    if (color_scheme_changed) {
        document.set_svg_image_color_scheme(key.color_scheme);
        document.style_scope().invalidate_style_cache();
        document.record_style_environment_change(DOM::StyleEnvironmentChange::ColorScheme | DOM::StyleEnvironmentChange::MediaFeatures);
    }

    navigable.set_viewport_size(key.css_size);
    // NB: The rendering has a color scheme and a device pixel ratio of its own, beside its size.
    document.set_needs_media_query_evaluation();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::SVGDecodedImageDataRender);
    // NB: No rendering update determines which elements with content-visibility: auto are relevant to the user here.
    if (document.has_boxes_with_auto_content_visibility()) {
        DOM::RustFFI::rust_dom_show_contents_of_auto_content_visibility(&document);
        document.update_layout(DOM::UpdateLayoutReason::SVGDecodedImageDataRender);
    }
    if (!document.record_display_list(read, {}, Painting::PaintCommandCacheMode::ReadWrite))
        return nullptr;

    VERIFY(document.has_committed_viewport_box());
    auto* host = document.layout_node_arena().host();
    if (!document.decoded_svg_holds_foreign_content()) {
        // NB: A document whose style follows the viewport, or that animates, needs more than a layout at another size.
        bool only_host_renders = document.style_follows_viewport(read) || document.has_associated_animations() || document.has_boxes_with_auto_content_visibility();
        Layout::RustFFI::render_state_keep_last_recording_as_vector_image(&document, host, read, &ffi_key, only_host_renders);
        return host;
    }

    // The recording names the document's visual contexts, which the tape of a page that draws the image cannot take
    // in, so the page draws a raster of it instead. Only the compositor reads the bitmap, which it fills before it gets
    // anything that draws it.
    auto* compositor_host = host_compositor_of(document);
    if (!compositor_host)
        return nullptr;
    auto raster_size = raster_size_of(key);
    auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, raster_size);
    if (bitmap.is_error())
        return nullptr;
    if (!compositor_host->rasterize_last_recording(*host, read, bitmap.value()))
        return nullptr;
    auto frame = Gfx::DecodedImageFrame::create(*bitmap.value());
    if (frame.is_error())
        return nullptr;
    Layout::RustFFI::render_state_keep_image_frame_as_vector_image(host, &ffi_key, &frame.value(), raster_size);
    return host;
}

Gfx::DecodedImageFrame* web_svg_image_rasterize(SVGSVGElement& root, Layout::RustFFI::DocumentHost const* host, i32 css_width, i32 css_height, u8 color_scheme, i32 width, i32 height)
{
    auto& document = root.document();
    auto* compositor_host = host_compositor_of(document);
    if (!compositor_host)
        return nullptr;

    Gfx::IntSize size { width, height };
    auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, size);
    if (bitmap.is_error())
        return nullptr;

    auto key = vector_image_key(css_width, css_height, 1, color_scheme);
    Painting::ImagePaint paint { Painting::ImagePaint::VectorImage { .host = host, .key = key, .list_size = size } };
    Painting::ImagePaintRequest request {
        .document = document,
        .dest_rect = { {}, size.to_type<float>() },
        .image_rendering = CSS::ImageRendering::Auto,
        .color_scheme = key.color_scheme,
        .gradient_stop_color_resolution_style = {},
        .accumulated_scale = { 1, 1 },
    };
    if (!Painting::rasterize_image_paint(*compositor_host, paint, request, 1, bitmap.value()))
        return nullptr;
    auto frame = Gfx::DecodedImageFrame::create(*bitmap.value());
    if (frame.is_error())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

void web_svg_image_continue_animations(SVGSVGElement& root)
{
    auto& document = root.document();
    if (document.has_associated_animations())
        page_client_of(document).request_frame_for(document);
}

void web_svg_image_tear_down(SVGSVGElement& root)
{
    root.document().tear_down_layout_tree_for_svg_image_document();
}
}

void SVGPageClient::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_host_page);
    visitor.visit(m_svg_page);
}

void SVGPageClient::record_style_environment_change(DOM::StyleEnvironmentChange changes)
{
    for (auto& svg_image_data : m_svg_image_data)
        svg_image_data.svg_document().record_style_environment_change(changes);
}

void SVGPageClient::register_svg_image_data(HTML::DecodedImageData& svg_image_data)
{
    m_svg_image_data.set(svg_image_data);
}

HTML::Window& SVGPageClient::window() const
{
    auto window = m_svg_page->local_traversable()->active_window();
    VERIFY(window);
    return *window;
}

void SVGPageClient::set_current_svg_image_data(GC::Ptr<HTML::DecodedImageData> svg_image_data)
{
    m_current_svg_image_data = svg_image_data;
}

void SVGPageClient::request_frame()
{
    if (m_frame_request_suppression_count > 0)
        return;

    if (auto svg_image_data = m_current_svg_image_data.ptr()) {
        svg_image_data->did_request_frame();
        return;
    }

    for (auto& svg_image_data : m_svg_image_data)
        svg_image_data.did_request_frame();
}

void SVGPageClient::request_frame_for(DOM::Document const& document)
{
    // NB: Even a suppressed frame request may come from an animation, which the next rendering update of the host page
    //     must update.
    bool has_animations = document.is_decoded_svg() && document.has_associated_animations();
    if (!has_animations && m_frame_request_suppression_count > 0)
        return;

    // Only the image of the document asking for the frame changes. A document that's still being decoded has no image
    // yet, and so nothing to invalidate. Invalidating every image instead would make loading n images take O(n^3)
    // time, since each invalidation prunes the cached resources of every image.
    GC::Ptr<HTML::DecodedImageData> image_data_of_document;
    for (auto& svg_image_data : m_svg_image_data) {
        if (&svg_image_data.svg_document() == &document) {
            image_data_of_document = svg_image_data;
            break;
        }
    }

    // NB: The animations of an image that nothing displays pause until the image gets a client again.
    if (has_animations && (!image_data_of_document || image_data_of_document->has_clients())) {
        HTML::main_thread_event_loop().decoded_svg_document_with_animations_did_request_frame(const_cast<DOM::Document&>(document));
        m_host_page->client().request_frame();
    }

    if (m_frame_request_suppression_count > 0)
        return;

    if (image_data_of_document)
        image_data_of_document->did_request_frame();
}

Audio::PlaybackGroupId SVGPageClient::audio_context_playback_group()
{
    return m_host_page->client().audio_context_playback_group();
}

MediaClient::OwnedRemotePlaybackManager SVGPageClient::create_media_playback_manager(MediaClient::PlaybackMode mode)
{
    return m_host_page->client().create_media_playback_manager(mode);
}

void SVGPageClient::rebind_media_playback_manager(MediaClient::RemotePlaybackManager const& playback_manager)
{
    m_host_page->client().rebind_media_playback_manager(playback_manager);
}

NonnullRefPtr<Audio::RecordStream::CreatePromise> SVGPageClient::create_audio_record_stream(StringView device_id, Audio::RecordStream::RecordCallback callback)
{
    return m_host_page->client().create_audio_record_stream(device_id, move(callback));
}

}
