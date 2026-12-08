/*
 * Copyright (c) 2023-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibAudio/RecordStream.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakHashMap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMediaClient/RemotePlaybackManager.h>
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
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/DocumentPaintState.h>
#include <LibWeb/Painting/PaintableTypes.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGForeignObjectElement.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/XML/XMLDocumentBuilder.h>
#include <LibXML/Parser/Parser.h>

namespace Web::SVG {

struct DocumentObserverRoot : RefCounted<DocumentObserverRoot> {
    GC_HOLDS_NO_CELL_EDGES;

    explicit DocumentObserverRoot(DOM::DocumentObserver& observer)
        : observer(observer)
    {
    }

    GC::Root<DOM::DocumentObserver> observer;
};

GC_DEFINE_ALLOCATOR(SVGDecodedImageData);
GC_DEFINE_ALLOCATOR(SVGDecodedImageData::SVGPageClient);

static GC::Ref<SVGDecodedImageData::SVGPageClient> shared_svg_page_client_for_page(GC::Ref<Page> host_page)
{
    static NeverDestroyed<GC::WeakHashMap<Page, SVGDecodedImageData::SVGPageClient>> page_clients;
    if (auto* page_client = page_clients->get(host_page))
        return *page_client;

    auto page_client = SVGDecodedImageData::SVGPageClient::create(*host_page);
    auto page = Page::create(*page_client);
    page->set_is_scripting_enabled(false);
    page_client->m_svg_page = page.ptr();
    page->set_top_level_traversable(HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {}));
    page_clients->set(host_page, page_client);
    return page_client;
}

Optional<ScopedSVGImageDocument> ScopedSVGImageDocument::create_if_needed(GC::Ptr<DOM::Document const> document, FrameRequests frame_requests)
{
    if (!document || !document->is_decoded_svg())
        return {};

    return ScopedSVGImageDocument { *const_cast<DOM::Document*>(document.ptr()), frame_requests };
}

ScopedSVGImageDocument::ScopedSVGImageDocument(DOM::Document& document, FrameRequests frame_requests)
    : m_page_client(as<SVGDecodedImageData::SVGPageClient>(document.page().client()))
    , m_navigable(m_page_client->page().local_traversable())
    , m_window(m_page_client->window())
    , m_previous_document(m_window->associated_document())
    , m_previous_current_image_data(m_page_client->current_svg_image_data())
    , m_should_unsuppress_frame_requests(frame_requests == FrameRequests::Suppress)
{
    VERIFY(document.is_decoded_svg());

    if (m_should_unsuppress_frame_requests)
        m_page_client->suppress_frame_requests();

    GC::Ptr<SVGDecodedImageData> current_image_data;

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

NonnullRefPtr<SVGDecodedImageData::DecodePromise> SVGDecodedImageData::decode(GC::Ref<Page> host_page, URL::URL const& url, ReadonlyBytes data)
{
    auto encoding = determine_xml_encoding(data, {});
    auto source = TextCodec::decode_to_utf8(data, *TextCodec::decoder_for(encoding), TextCodec::ErrorMode::Fatal);
    if (source.is_error())
        return DecodePromise::rejected(source.release_error());

    auto page_client = shared_svg_page_client_for_page(host_page);
    auto& page = page_client->page();

    auto document = DOM::XMLDocument::create(page, page_client->window(), url);
    document->set_content_type("image/svg+xml"_utf16_fly_string);
    document->set_encoding(Utf16String::from_utf8(encoding));
    document->set_origin(URL::Origin::create_opaque());

    ScopedSVGImageDocument scoped_document { *document, ScopedSVGImageDocument::FrameRequests::Suppress };

    auto parse_failed = [&] {
        document->set_suppresses_attribute_style_invalidation(true);
        ScopeGuard restore_attribute_style_invalidation = [&] {
            document->set_suppresses_attribute_style_invalidation(false);
        };

        XML::Parser parser(source.value(), { .resolve_named_html_entity = resolve_named_html_entity });
        XMLDocumentBuilder builder { document, XMLScriptingSupport::Disabled };
        auto result = parser.parse_with_listener(builder);
        if (result.is_error()) {
            dbgln("SVGDecodedImageData: Failed to parse SVG: {}", result.error());
            return true;
        }
        if (builder.has_error()) {
            dbgln("SVGDecodedImageData: Failed to parse SVG: not namespace-well-formed");
            return true;
        }
        return false;
    }();
    // A parse error fails the image outright, as it does in Blink (SVGImage::DataChanged reports kSizeUnavailable once
    // XMLErrors has replaced the document's root) and Gecko (VectorImage::OnSVGDocumentParsed calls OnSVGDocumentError
    // when no SVG root came out of the parse) — whatever the builder had made of the document before the error isn't
    // shown as if it were the image.
    if (parse_failed)
        return DecodePromise::rejected(Error::from_string_literal("SVGDecodedImageData: Failed to parse SVG"));

    auto* svg_root = document->first_child_of_type<SVG::SVGSVGElement>();
    if (!svg_root) {
        dbgln("SVGDecodedImageData: Invalid SVG input (no SVGSVGElement found)");
        return DecodePromise::rejected(Error::from_string_literal("SVGDecodedImageData: Invalid SVG input"));
    }
    auto promise = DecodePromise::construct();
    auto observer = DOM::DocumentObserver::create(*document);
    // Keep the loading state alive until the document finishes loading its internal resources.
    // NB: The observer's own function cannot keep the observer alive, as what it captures is traced from the observer.
    auto observer_root = make_ref_counted<DocumentObserverRoot>(*observer);
    observer->set_document_completely_loaded(GC::create_function(GC::Heap::the(), GC::captures(page_client, document, GC::Ref { *svg_root }, move(observer_root), promise), [](auto& page_client, auto& document, auto& svg_root, auto& observer_root, auto& promise) {
        observer_root->observer->set_document_completely_loaded(nullptr);
        auto svg_image_data = create(page_client->page(), page_client, document, svg_root);
        page_client->register_svg_image_data(svg_image_data);
        promise->resolve(svg_image_data);
    }));
    return promise;
}

GC::Ref<SVGDecodedImageData> SVGDecodedImageData::create(GC::Ref<Page> page, GC::Ref<SVGPageClient> page_client, GC::Ref<DOM::Document> document, GC::Ref<SVG::SVGSVGElement> root)
{
    return GC::Heap::the().allocate<SVGDecodedImageData>(page, page_client, document, root);
}

SVGDecodedImageData::SVGDecodedImageData(GC::Ref<Page> page, GC::Ref<SVGPageClient> page_client, GC::Ref<DOM::Document> document, GC::Ref<SVG::SVGSVGElement> root_element)
    : m_page(page)
    , m_page_client(page_client)
    , m_document(document)
    , m_root_element(root_element)
    , m_vector_content_identity(next_vector_content_identity())
{
    bool holds_foreign_content = false;
    document->for_each_in_subtree_of_type<SVGForeignObjectElement>([&](auto&) {
        holds_foreign_content = true;
        return TraversalDecision::Break;
    });
    document->set_decoded_svg_holds_foreign_content(holds_foreign_content);
}

u64 SVGDecodedImageData::next_vector_content_identity()
{
    static u64 s_next_vector_content_identity = 1;
    return s_next_vector_content_identity++;
}

SVGDecodedImageData::~SVGDecodedImageData() = default;

void SVGDecodedImageData::finalize()
{
    Base::finalize();
    m_document->tear_down_layout_tree_for_svg_image_document({});
}

void SVGDecodedImageData::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
    visitor.visit(m_document);
    visitor.visit(m_page_client);
    visitor.visit(m_root_element);
}

size_t SVGDecodedImageData::external_memory_size() const
{
    size_t size = Base::external_memory_size();
    size = JS::saturating_add_external_memory_size(size, JS::hash_map_external_memory_size(m_cached_rendered_frames));
    for (auto const& cached_frame : m_cached_rendered_frames)
        size = JS::saturating_add_external_memory_size(size, cached_frame.value.size_in_bytes());

    return size;
}

Layout::RustFFI::DocumentHost const* SVGDecodedImageData::render_at_scale(Painting::VectorImageKey const& key) const
{
    ScopedSVGImageDocument scoped_document { *m_document, ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage };
    auto& navigable = *m_document->navigable();
    auto ffi_key = Painting::vector_image_key_to_ffi(key);
    if (auto const* host = m_document->layout_node_arena_if_created() ? m_document->layout_node_arena().host() : nullptr; host && Layout::RustFFI::render_state_has_vector_image(host, &ffi_key))
        return host;

    m_is_recording_display_list = true;
    ScopeGuard clear_recording_flag = [&] {
        m_is_recording_display_list = false;
    };

    auto previous_viewport_size = navigable.viewport_size();
    ScopeGuard restore_viewport_size = [&] {
        navigable.set_viewport_size(previous_viewport_size);
    };

    auto previous_device_pixels_per_css_pixel = m_page_client->device_pixels_per_css_pixel();
    m_page_client->set_device_pixels_per_css_pixel(key.raster_scale);
    ScopeGuard restore_device_pixels_per_css_pixel = [&] {
        m_page_client->set_device_pixels_per_css_pixel(previous_device_pixels_per_css_pixel);
    };

    // `prefers-color-scheme` inside the image answers with the embedding element's used scheme, so
    // the media query has to be evaluated again whenever that differs from the last recording.
    if (m_color_scheme != key.color_scheme) {
        m_color_scheme = key.color_scheme;
        m_cached_rendered_frames.clear();
        m_natural_size.clear();
        m_document->set_svg_image_color_scheme(key.color_scheme);
        m_document->style_scope().invalidate_style_cache();
        m_document->record_style_environment_change(DOM::StyleEnvironmentChange::ColorScheme | DOM::StyleEnvironmentChange::MediaFeatures);
    }

    navigable.set_viewport_size(key.css_size);
    Layout::ForcedReadScope read { *m_document };
    m_document->update_layout(DOM::UpdateLayoutReason::SVGDecodedImageDataRender);
    if (!m_document->record_display_list(read, {}, Painting::PaintCommandCacheMode::ReadWrite))
        return nullptr;

    VERIFY(m_document->has_committed_viewport_box());
    auto* host = m_document->layout_node_arena().host();
    if (!m_document->decoded_svg_holds_foreign_content()) {
        Layout::RustFFI::render_state_keep_last_recording_as_vector_image(host, read, &ffi_key);
        return host;
    }

    // The recording names the document's visual contexts, which the tape of a page that draws the image cannot take
    // in, so the page draws a raster of it instead.
    auto* compositor_host = host_compositor();
    if (!compositor_host)
        return nullptr;
    Gfx::IntSize raster_size {
        max(1, static_cast<int>(lroundf(key.css_size.width().to_float() * key.raster_scale))),
        max(1, static_cast<int>(lroundf(key.css_size.height().to_float() * key.raster_scale))),
    };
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

// Force dark classifies an SVG image as a whole, from a sample of its authored pixels, as it does a raster image: An
// image that comes out as an icon or line art is inverted as one picture, which keeps the contrast between its parts.
void SVGDecodedImageData::classify_for_force_dark(Painting::VectorImageKey const& key) const
{
    auto* compositor_host = host_compositor();
    auto const* host = m_document->layout_node_arena_if_created() ? m_document->layout_node_arena().host() : nullptr;
    if (!compositor_host || !host)
        return;
    auto ffi_key = Painting::vector_image_key_to_ffi(key);

    auto verdict = m_force_dark_verdicts.first_matching([&](auto const& verdict) {
        return verdict.css_size == key.css_size && verdict.raster_scale == key.raster_scale && verdict.color_scheme == key.color_scheme;
    });
    if (!verdict.has_value()) {
        Gfx::IntSize list_size {
            max(1, static_cast<int>(lroundf(key.css_size.width().to_float() * key.raster_scale))),
            max(1, static_cast<int>(lroundf(key.css_size.height().to_float() * key.raster_scale))),
        };
        // The classifier samples at most about a thousand pixels, so a sample this size shows it all it would see.
        constexpr int maximum_sample_dimension = 64;
        auto scale = min(1.f, static_cast<float>(maximum_sample_dimension) / max(list_size.width(), list_size.height()));
        Gfx::IntSize sample_size { max(1, static_cast<int>(lroundf(list_size.width() * scale))), max(1, static_cast<int>(lroundf(list_size.height() * scale))) };
        auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, sample_size);
        if (bitmap.is_error())
            return;
        Painting::ImagePaint paint { Painting::ImagePaint::VectorImage { .host = host, .key = key, .list_size = list_size } };
        Painting::ImagePaintRequest request {
            .document = *m_document,
            .dest_rect = { {}, sample_size.to_type<float>() },
            .image_rendering = CSS::ImageRendering::Auto,
            .color_scheme = key.color_scheme,
            .gradient_stop_color_resolution_style = {},
            .accumulated_scale = { 1, 1 },
        };
        if (!Painting::rasterize_image_paint(*compositor_host, paint, request, 1, bitmap.value()))
            return;
        auto frame = Gfx::DecodedImageFrame::create(*bitmap.value());
        if (frame.is_error())
            return;
        auto should_invert = Compositing::classify_image_frame_for_force_dark(frame.value());
        // An image resized through many sizes would otherwise keep a verdict for each; a dropped one is worked out again.
        constexpr size_t maximum_force_dark_verdicts = 8;
        if (m_force_dark_verdicts.size() >= maximum_force_dark_verdicts)
            m_force_dark_verdicts.remove(0);
        m_force_dark_verdicts.append({ key.css_size, key.raster_scale, key.color_scheme, should_invert });
        verdict = m_force_dark_verdicts.last();
    }
    Layout::RustFFI::render_state_set_vector_image_force_dark(host, &ffi_key, verdict->should_invert);
}

// An SVG image inside another SVG image has an SVG page as its host. Walk up to the page that shows the outermost one.
Compositor::CompositorHost* SVGDecodedImageData::host_compositor() const
{
    GC::Ref<Page> page = m_page_client->m_host_page;
    while (page->client().is_svg_page_client())
        page = static_cast<SVGPageClient&>(page->client()).m_host_page;
    return page->client().compositor_host();
}

RefPtr<Gfx::Bitmap> SVGDecodedImageData::render_frame(Gfx::IntSize size) const
{
    auto* compositor_host = host_compositor();
    if (!compositor_host)
        return nullptr;

    auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, size);
    if (bitmap.is_error())
        return nullptr;

    Painting::VectorImageKey key { size.to_type<CSSPixels>(), 1, m_color_scheme };
    auto const* host = render_at_scale(key);
    if (!host)
        return nullptr;

    Painting::ImagePaint paint { Painting::ImagePaint::VectorImage { .host = host, .key = key, .list_size = size } };
    Painting::ImagePaintRequest request {
        .document = *m_document,
        .dest_rect = { {}, size.to_type<float>() },
        .image_rendering = CSS::ImageRendering::Auto,
        .color_scheme = m_color_scheme,
        .gradient_stop_color_resolution_style = {},
        .accumulated_scale = { 1, 1 },
    };
    if (!Painting::rasterize_image_paint(*compositor_host, paint, request, 1, bitmap.value()))
        return nullptr;
    return bitmap.release_value();
}

Optional<Gfx::DecodedImageFrame> SVGDecodedImageData::current_frame(Gfx::IntSize size) const
{
    if (size.is_empty())
        return {};

    if (auto it = m_cached_rendered_frames.find(size); it != m_cached_rendered_frames.end())
        return it->value;

    auto bitmap = render_frame(size);
    if (!bitmap)
        return {};

    auto decoded_frame = Gfx::DecodedImageFrame::create(*bitmap);
    if (decoded_frame.is_error())
        return {};

    // Prevent the cache from growing too big.
    // FIXME: Evict least used entries.
    if (m_cached_rendered_frames.size() > 10)
        m_cached_rendered_frames.remove(m_cached_rendered_frames.begin());

    m_cached_rendered_frames.set(size, decoded_frame.value());
    return decoded_frame.release_value();
}

Optional<Gfx::DecodedImageFrame> SVGDecodedImageData::default_frame(Gfx::IntSize size) const
{
    // FIXME: Implement this properly once we support animated SVGs, potentially by creating a temporary internal
    //        document which has animations disabled.
    return current_frame(size);
}

// https://svgwg.org/svg2-draft/coords.html#SizingSVGInCSS
CSS::SizeWithAspectRatio const& SVGDecodedImageData::natural_size() const
{
    if (m_natural_size.has_value())
        return *m_natural_size;

    CSS::SizeWithAspectRatio natural_size;
    {
        ScopedSVGImageDocument scoped_document { *m_document, ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage };
        m_document->update_style();
        auto const* sizing_values = m_root_element->style_group<CSS::ComputedValues::SizingValues>();
        VERIFY(sizing_values);
        auto absolute_length = [](auto const& size) -> Optional<CSSPixels> {
            double pixels = 0;
            if (!CSS::ComputedValuesFFI::rust_computed_size_absolute_length_px(&size, &pixels))
                return {};
            return CSSPixels::nearest_value_for(pixels);
        };
        natural_size.width = absolute_length(sizing_values->width);
        natural_size.height = absolute_length(sizing_values->height);
    }

    if (natural_size.width.has_value() && natural_size.height.has_value() && *natural_size.width > 0 && *natural_size.height > 0) {
        natural_size.aspect_ratio = *natural_size.width / *natural_size.height;
    } else if (auto const& viewbox = m_root_element->view_box(); viewbox.has_value()) {
        auto viewbox_width = CSSPixels::nearest_value_for(viewbox->width);
        auto viewbox_height = CSSPixels::nearest_value_for(viewbox->height);
        if (viewbox_width != 0 && viewbox_height != 0)
            natural_size.aspect_ratio = viewbox_width / viewbox_height;
    }

    // The style flush above may clear this cache through a frame request, so the result is stored only after it.
    m_natural_size = natural_size;
    return *m_natural_size;
}

Optional<CSSPixels> SVGDecodedImageData::intrinsic_width() const
{
    return natural_size().width;
}

Optional<CSSPixels> SVGDecodedImageData::intrinsic_height() const
{
    return natural_size().height;
}

Optional<CSSPixelFraction> SVGDecodedImageData::intrinsic_aspect_ratio() const
{
    return natural_size().aspect_ratio;
}

void SVGDecodedImageData::SVGPageClient::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_host_page);
    visitor.visit(m_svg_page);
}

void SVGDecodedImageData::SVGPageClient::register_svg_image_data(SVGDecodedImageData& svg_image_data)
{
    m_svg_image_data.set(svg_image_data);
}

HTML::Window& SVGDecodedImageData::SVGPageClient::window() const
{
    auto window = m_svg_page->local_traversable()->active_window();
    VERIFY(window);
    return *window;
}

void SVGDecodedImageData::SVGPageClient::set_current_svg_image_data(GC::Ptr<SVGDecodedImageData> svg_image_data)
{
    m_current_svg_image_data = svg_image_data;
}

void SVGDecodedImageData::SVGPageClient::request_frame()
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

void SVGDecodedImageData::SVGPageClient::request_frame_for(DOM::Document const& document)
{
    // NB: Even a suppressed frame request may come from an animation, which the next rendering update of the host page
    //     must update.
    bool has_animations = document.is_decoded_svg() && document.has_associated_animations();
    if (!has_animations && m_frame_request_suppression_count > 0)
        return;

    // Only the image of the document asking for the frame changes. A document that's still being decoded has no image
    // yet, and so nothing to invalidate. Invalidating every image instead would make loading n images take O(n^3)
    // time, since each invalidation prunes the cached resources of every image.
    GC::Ptr<SVGDecodedImageData> image_data_of_document;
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

NonnullRefPtr<Media::AudioOutputFactory> SVGDecodedImageData::SVGPageClient::create_audio_output_factory()
{
    return m_host_page->client().create_audio_output_factory();
}

NonnullOwnPtr<MediaClient::RemotePlaybackManager> SVGDecodedImageData::SVGPageClient::create_media_playback_manager(Media::PlaybackMode mode)
{
    return m_host_page->client().create_media_playback_manager(mode);
}

void SVGDecodedImageData::SVGPageClient::rebind_media_playback_manager(MediaClient::RemotePlaybackManager& playback_manager)
{
    m_host_page->client().rebind_media_playback_manager(playback_manager);
}

NonnullRefPtr<Audio::RecordStream::CreatePromise> SVGDecodedImageData::SVGPageClient::create_audio_record_stream(StringView device_id, Audio::RecordStream::RecordCallback callback)
{
    return m_host_page->client().create_audio_record_stream(device_id, move(callback));
}

void SVGDecodedImageData::on_client_registered()
{
    // NB: Animations pause while the image has no clients, so continue them.
    if (m_document->has_associated_animations())
        m_page_client->request_frame_for(m_document);
}

void SVGDecodedImageData::did_request_frame()
{
    // Recording the SVG image can itself schedule a frame request through the
    // inner document. Ignore those requests so we do not invalidate caches while
    // populating them.
    if (m_is_recording_display_list)
        return;

    invalidate_cached_rendering();

    // NB: Frame requests arrive synchronously from the SVG document, possibly while a client document is in
    //     the middle of layout or paint; for example, a natural size query during intrinsic size measurement
    //     flushes style in the SVG document, and applying the resulting invalidation requests a frame.
    //     Clients respond to the notification by invalidating their own style and layout, which must never
    //     happen during their layout, so defer (and coalesce) notifications until the event loop spins again.
    if (m_has_pending_client_notification)
        return;
    m_has_pending_client_notification = true;
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(heap(), GC::captures(GC::Ref { *this }), [](auto& self) {
        self->m_has_pending_client_notification = false;
        self->notify_clients_did_update();
    }));
}

void SVGDecodedImageData::invalidate_cached_rendering()
{
    m_vector_content_identity = next_vector_content_identity();
    m_natural_size.clear();
    m_cached_rendered_frames.clear();
    m_force_dark_verdicts.clear();
    if (auto* arena = m_document->layout_node_arena_if_created())
        Layout::RustFFI::render_state_forget_vector_images(arena->host());
}

bool SVGDecodedImageData::has_active_view_box() const
{
    return m_root_element->active_view_box().has_value();
}

Optional<Painting::ImagePaint> SVGDecodedImageData::image_paint(Painting::ImagePaintRequest const& request) const
{
    // The destination rect is in the recording's local units, which the visual context chain may
    // magnify arbitrarily (an SVG viewport's user units, a CSS transform); the raster resolution
    // follows the accumulated on-screen scale so the replayed content stays sharp.
    auto dst_rect = request.dest_rect;
    auto accumulated_scale = request.accumulated_scale;
    auto color_scheme = request.color_scheme;
    constexpr int maximum_raster_dimension = 16384;
    auto raster_dimension = [&](float local_size, float scale) {
        if (!(scale > 0))
            scale = 1;
        return clamp(static_cast<int>(lroundf(local_size * scale)), 1, maximum_raster_dimension);
    };
    Gfx::IntSize raster_size {
        raster_dimension(dst_rect.width(), accumulated_scale.width()),
        raster_dimension(dst_rect.height(), accumulated_scale.height()),
    };

    // A document with an active viewBox renders the same proportions at any viewport, so it lays
    // out directly at the raster size and its recorded coordinates land on the raster's pixel
    // grid exactly. Without one, the layout viewport determines the content's proportions, so
    // layout happens at the local size and only the raster resolution follows the scale.
    Painting::VectorImageKey key;
    Gfx::IntSize list_size;
    if (m_root_element->active_view_box().has_value()) {
        key = { raster_size.to_type<CSSPixels>(), 1, color_scheme };
        list_size = raster_size;
    } else {
        auto css_size = CSSPixelSize {
            clamp(CSSPixels::nearest_value_for(dst_rect.width()), CSSPixels::smallest_positive_value(), CSSPixels(maximum_raster_dimension)),
            clamp(CSSPixels::nearest_value_for(dst_rect.height()), CSSPixels::smallest_positive_value(), CSSPixels(maximum_raster_dimension)),
        };
        auto raster_scale = max(accumulated_scale.width(), accumulated_scale.height());
        if (!(raster_scale > 0))
            raster_scale = 1;
        auto maximum_raster_scale = static_cast<float>(maximum_raster_dimension) / max(css_size.width(), css_size.height()).to_float();
        raster_scale = min(raster_scale, maximum_raster_scale);
        key = { css_size, raster_scale, color_scheme };
        list_size = {
            max(1, static_cast<int>(lroundf(css_size.width().to_float() * raster_scale))),
            max(1, static_cast<int>(lroundf(css_size.height().to_float() * raster_scale))),
        };
    }
    auto const* host = render_at_scale(key);
    if (!host)
        return {};

    return Painting::ImagePaint { Painting::ImagePaint::VectorImage { .host = host, .key = key, .list_size = list_size } };
}

}
