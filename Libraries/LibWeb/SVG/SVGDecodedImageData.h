/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibCore/Promise.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakHashSet.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/PaintConfig.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/ImagePaint.h>
#include <LibWebCommon/CSS/SizeWithAspectRatio.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/QueuedInputEvent.h>

namespace Web::SVG {

// Decodes an SVG image: parses its document into a page of its own, which the SVG images of the host page share, and
// resolves once the document has loaded completely.
using SVGImageDecodePromise = Core::Promise<GC::Root<HTML::DecodedImageData>>;
WEB_API NonnullRefPtr<SVGImageDecodePromise> decode_svg_image(GC::Ref<Page>, URL::URL const&, ReadonlyBytes encoded_svg);

WEB_API NonnullRefPtr<Core::Promise<RefPtr<Gfx::Bitmap const>>> render_svg_icon(GC::Ref<Page>, ReadonlyBytes, Gfx::IntSize, CSS::PreferredColorScheme);

// The client of the page of the documents of SVG images, see decode_svg_image().
class SVGPageClient final : public PageClient {
    GC_CELL(SVGPageClient, PageClient);
    GC_DECLARE_ALLOCATOR(SVGPageClient);

    friend class ScopedSVGImageDocument;

public:
    static GC::Ref<SVGPageClient> create(Page& page)
    {
        return GC::Heap::the().allocate<SVGPageClient>(page);
    }

    virtual ~SVGPageClient() override = default;

    GC::Ref<Page> m_host_page;
    GC::Ptr<Page> m_svg_page;

    virtual Web::PageId id() const override { return m_host_page->client().id(); }
    virtual HTML::CrossProcessId allocate_cross_process_id() override { return m_host_page->client().allocate_cross_process_id(); }
    virtual HTML::CrossProcessId allocate_navigable_id() override { return m_host_page->client().allocate_navigable_id(); }
    virtual Page& page() override { return *m_svg_page; }
    virtual Page const& page() const override { return *m_svg_page; }
    virtual bool is_connection_open() const override { return false; }
    virtual Gfx::Palette palette() const override { return m_host_page->client().palette(); }
    virtual DevicePixelRect screen_rect() const override { return {}; }
    virtual double zoom_level() const override { return 1.0; }
    virtual double device_pixel_ratio() const override { return 1.0; }
    virtual double device_pixels_per_css_pixel() const override { return m_device_pixels_per_css_pixel; }
    // NB: The document of an image keeps its style between renderings at different scales. So it computes its style for the
    //     page that shows it, as the style of an element is the same under any transform.
    virtual double device_pixels_per_css_pixel_for_style() const override { return m_host_page->client().device_pixels_per_css_pixel_for_style(); }
    void set_device_pixels_per_css_pixel(double value) { m_device_pixels_per_css_pixel = value; }
    virtual CSS::PreferredColorScheme preferred_color_scheme() const override { return m_host_page->client().preferred_color_scheme(); }
    virtual CSS::PreferredContrast preferred_contrast() const override { return m_host_page->client().preferred_contrast(); }
    virtual CSS::PreferredMotion preferred_motion() const override { return m_host_page->client().preferred_motion(); }
    virtual size_t screen_count() const override { return 1; }
    virtual void request_file(FileRequest) override { }
    virtual Queue<QueuedInputEvent>& input_event_queue() override { VERIFY_NOT_REACHED(); }
    virtual void report_finished_handling_input_event([[maybe_unused]] Web::PageId page_id, [[maybe_unused]] u64 event_id, [[maybe_unused]] EventResult event_was_handled) override { }
    virtual void request_frame() override;
    virtual void request_frame_for(DOM::Document const&) override;

    virtual bool is_headless() const override { return m_host_page->client().is_headless(); }
    virtual Audio::PlaybackGroupId audio_context_playback_group() override;
    virtual MediaClient::OwnedRemotePlaybackManager create_media_playback_manager(MediaClient::PlaybackMode) override;
    virtual void rebind_media_playback_manager(MediaClient::RemotePlaybackManager const&) override;
    virtual NonnullRefPtr<Core::Promise<NonnullRefPtr<Audio::RecordStream>>> create_audio_record_stream(StringView device_id, Function<void(ReadonlyBytes, Audio::SampleSpecification const&, MonotonicTime captured_at)>) override;

    void register_svg_image_data(HTML::DecodedImageData&);
    void record_style_environment_change(DOM::StyleEnvironmentChange);
    HTML::Window& window() const;

    GC::Ptr<HTML::DecodedImageData> current_svg_image_data() const { return m_current_svg_image_data.ptr(); }
    void set_current_svg_image_data(GC::Ptr<HTML::DecodedImageData>);
    void suppress_frame_requests() { ++m_frame_request_suppression_count; }
    void unsuppress_frame_requests()
    {
        VERIFY(m_frame_request_suppression_count > 0);
        --m_frame_request_suppression_count;
    }

private:
    explicit SVGPageClient(Page& host_page)
        : m_host_page(host_page)
    {
    }

    virtual bool is_svg_page_client() const override { return true; }

    virtual void visit_edges(Visitor&) override;

    double m_device_pixels_per_css_pixel { 1.0 };
    GC::WeakHashSet<HTML::DecodedImageData> m_svg_image_data;
    GC::Weak<HTML::DecodedImageData> m_current_svg_image_data;
    size_t m_frame_request_suppression_count { 0 };
};

// Has the SVG images of the page draw themselves again, as their style reads what changed of the page's environment.
WEB_API void redraw_svg_images_for_environment_change(Page&, DOM::StyleEnvironmentChange);

class WEB_API ScopedSVGImageDocument {
    AK_MAKE_NONCOPYABLE(ScopedSVGImageDocument);

public:
    enum class FrameRequests : u8 {
        Suppress,
        RouteToCurrentImage
    };

    ScopedSVGImageDocument(DOM::Document&, FrameRequests);
    ScopedSVGImageDocument(ScopedSVGImageDocument&&);
    ~ScopedSVGImageDocument();

    [[nodiscard]] static Optional<ScopedSVGImageDocument> create_if_needed(GC::Ptr<DOM::Document const>, FrameRequests);

private:
    GC::Ref<SVGPageClient> m_page_client;
    GC::Ref<HTML::LocalNavigable> m_navigable;
    GC::Ref<HTML::Window> m_window;
    GC::Ref<DOM::Document> m_previous_document;
    GC::Weak<HTML::DecodedImageData> m_previous_current_image_data;
    bool m_should_unsuppress_frame_requests { false };
    bool m_is_active { true };
};

}

// NB: The promise resolves to a root, and keeps the callbacks of whoever waits for it.
GC_UNTRACED_CAPTURE_WITH_ROOTED_CALLBACKS(Web::SVG::SVGImageDecodePromise);
