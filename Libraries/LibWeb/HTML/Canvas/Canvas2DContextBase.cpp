/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2023-2026, Callum Law <callumlaw1709@outlook.com>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2024, Lucien Fiorini <lucienfiorini@gmail.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCompositing/CanvasColorSpace.h>
#include <LibCompositing/Video/VideoFrameHold.h>
#include <LibGfx/AffineTransform.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/FontResolution.h>
#include <LibWeb/CSS/StyleComputeFFI.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Canvas/Canvas2DContextBase.h>
#include <LibWeb/HTML/Canvas/PredefinedColorSpace.h>
#include <LibWeb/HTML/CanvasRenderingContext2D.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/ImageBitmap.h>
#include <LibWeb/HTML/ImageBitmapRenderingContext.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/SvgPaintResources.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/SVG/FragmentIdentifier.h>
#include <LibWeb/SVG/SVGAnimatedLength.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGFEImageElement.h>
#include <LibWeb/SVG/SVGFilterElement.h>
#include <LibWeb/SVG/SVGImageElement.h>
#include <LibWebCommon/Bindings/PredefinedColorSpace.h>

namespace Web::HTML {

namespace {

// `CanvasFontMetrics` of Rust/src/css/canvas_values.rs.
struct CanvasFontMetrics {
    double font_size { 0 };
    float x_height { 0 };
    float cap_height { 0 };
    float zero_advance { 0 };
};

// `CanvasFontEnvironment` of Rust/src/css/canvas_values.rs: what the font of a context resolves against.
struct CanvasFontEnvironment {
    CSS::FontFaceSnapshot const* font_face_snapshot { nullptr };
    CSS::FontCascadeMemo const* font_cascade_memo { nullptr };
    u64 environment_generation { 0 };
    CanvasFontMetrics default_font;
    i32 inherited_font_size_raw { 0 };
    i32 inherited_math_depth { 0 };
    i32 computed_math_depth { 0 };
    double inherited_font_weight { 0 };
    i32 default_user_font_size_raw { 0 };
};

// `CanvasFontSteps` of Bindings/Rust/src/canvas_2d/canvas.rs.
using CanvasFontSteps = void (*)(void* steps_context, CanvasFontEnvironment const&, CSS::ComputedValuesFFI::FfiLengthResolutionContext const*, CSS::StyleValueFFI::FfiElementFacts const*);

// `ImageSourceFactsWanted` of Bindings/Rust/src/canvas_2d/canvas.rs: which facts of an image source
// web_canvas_2d_image_source_facts() finds.
enum class ImageSourceFactsWanted : u8 {
    All,
    // Only those that tell whether the image is origin-clean.
    OriginCleanliness,
};

// `CanvasImageSourceKind` of Bindings/Rust/src/canvas_2d/canvas.rs: the sources of images that are implemented in C++.
enum class CanvasImageSourceKind : u8 {
    HTMLImageElement,
    SVGImageElement,
    HTMLVideoElement,
    HTMLCanvasElement,
};

// `ImageSourceFacts` of Bindings/Rust/src/canvas_2d/canvas.rs: what the checks and the sizing of an image source read.
struct ImageSourceFacts {
    // The natural dimensions and aspect ratio of the image of an image element, as raw CSSPixels.
    bool has_natural_width { false };
    i32 natural_width { 0 };
    bool has_natural_height { false };
    i32 natural_height { 0 };
    bool has_natural_aspect_ratio { false };
    i32 natural_aspect_ratio_numerator { 0 };
    i32 natural_aspect_ratio_denominator { 0 };
    // Whether an image element has image data.
    bool has_image_data { false };
    // Whether the image data of an image element, or the media data of a video, is CORS-cross-origin.
    bool is_cors_cross_origin { false };
    // Whether the bitmap of a canvas element is origin-clean.
    bool origin_clean { true };
    // The state of the current request of an img element.
    u8 current_request_state { 0 };
    // The readyState of a video.
    u8 ready_state { 0 };
    // The width and the height of a video, or of a canvas element.
    i32 width { 0 };
    i32 height { 0 };
    // Whether a canvas element has an ImageBitmapRenderingContext with a valid output bitmap, which has the size of
    // the bitmap of the canvas.
    bool has_valid_bitmap_renderer_output { false };
    i32 bitmap_width { 0 };
    i32 bitmap_height { 0 };
};

// `CapturedVideoFrameAbi` of Bindings/Rust/src/canvas_2d/canvas.rs.
struct CapturedVideoFrame {
    // A Compositing::VideoFrameHold with a reference that Rust takes over.
    Compositing::VideoFrameHold* hold { nullptr };
    u64 sink_handle { 0 };
    u64 generation { 0 };
};

}

// NB: The color space crosses the bridge as its underlying value, which canvas_2d/exports.rs reads in this order.
static_assert(sizeof(Bindings::PredefinedColorSpace) == sizeof(u8));
static_assert(to_underlying(Bindings::PredefinedColorSpace::Srgb) == 0);
static_assert(to_underlying(Bindings::PredefinedColorSpace::DisplayP3Linear) == 3);
static_assert(sizeof(Gfx::AffineTransform) == 6 * sizeof(float));
static_assert(sizeof(Gfx::IntRect) == 4 * sizeof(int));

extern "C" {

// Defined in Bindings/Rust/src/canvas_2d/exports.rs. A context is the cell of a context of either kind.
void* web_canvas_2d_context_canvas_host(void const* context);
bool web_canvas_2d_context_origin_clean(void const* context);
void web_canvas_2d_context_set_size(void* context, i32 width, i32 height);
void web_canvas_2d_context_reset_to_default_state(void* context);
void web_canvas_2d_context_ensure_backing_storage(void* context);
void web_canvas_2d_context_discard_backing_storage(void* context);
void web_canvas_2d_context_prepare_for_compositing(void* context);
bool web_canvas_2d_context_canvas_id(void const* context, u64* out_canvas_id);
u8 web_canvas_2d_context_color_space(void const* context);
void* web_canvas_2d_context_read_pixels(void* context, Gfx::IntRect rect, u8 alpha_type, u8 color_space);
bool web_canvas_2d_context_draw_image_bitmap(void* context, void* image_bitmap, float x, float y);

// What the Rust implementation asks of LibWeb, declared in Bindings/Rust/src/canvas_2d/canvas.rs.
void web_canvas_2d_canvas_did_change_content(void* canvas_host);
void web_canvas_2d_canvas_did_create_backing_storage(void* canvas_host);
bool web_canvas_2d_create_transport(EnvironmentSettingsObject&, Compositor::CompositorHost::Canvas2DTransport* out_transport);
EnvironmentSettingsObject* web_canvas_2d_canvas_relevant_settings_object(void* canvas_host);
u64 web_canvas_2d_canvas_font_environment_generation(void* canvas_host, EnvironmentSettingsObject* offscreen_settings_object);
void web_canvas_2d_canvas_update_style_for_font(void* canvas);
bool web_canvas_2d_canvas_directionality_is_rtl(void* canvas);
void web_canvas_2d_canvas_with_font_environment(void* canvas, EnvironmentSettingsObject* offscreen_settings_object, CanvasFontSteps, void* steps_context);
void web_canvas_2d_canvas_environment(void* canvas_host, bool with_color_style, double* out_viewport_width, double* out_viewport_height, CSS::StyleValueFFI::FfiColorResolutionStyle* out_color_style);
void web_canvas_2d_default_font_metrics(float* out_metrics);
bool web_canvas_2d_canvas_resolve_filter_reference(void* canvas_host, FlatPtr url, void* sink, bool* origin_clean, size_t* primitives_used);
Gfx::DecodedImageFrame* web_canvas_2d_image_frame_from_pixels(u8 const* first_row, size_t pitch, i32 width, i32 height, u8 color_space);
void web_canvas_2d_image_source_facts(void* source, CanvasImageSourceKind, ImageSourceFactsWanted, ImageSourceFacts* out_facts);
bool web_canvas_2d_image_source_canvas_id(void* source, CanvasImageSourceKind, u64* out_canvas_id, bool* out_source_is_2d);
Gfx::DecodedImageFrame* web_canvas_2d_image_source_frame(void* source, CanvasImageSourceKind, i32 raster_width, i32 raster_height, bool* out_rasterized);
bool web_canvas_2d_capture_video_frame(void* source, CapturedVideoFrame* out_frame);
bool web_canvas_2d_video_transport(void* source, Compositor::CompositorHost::Canvas2DTransport* out_transport);
}

static void* cell_of(Canvas2DContextBase const& context)
{
    return const_cast<Canvas2DContextBase*>(&context);
}

CanvasHost& Canvas2DContextBase::canvas_host() const
{
    return *static_cast<CanvasHost*>(web_canvas_2d_context_canvas_host(cell_of(*this)));
}

bool Canvas2DContextBase::origin_clean() const
{
    return web_canvas_2d_context_origin_clean(cell_of(*this));
}

void Canvas2DContextBase::set_size(Gfx::IntSize const& size)
{
    web_canvas_2d_context_set_size(this, size.width(), size.height());
}

void Canvas2DContextBase::reset_to_default_state()
{
    web_canvas_2d_context_reset_to_default_state(this);
}

void Canvas2DContextBase::prepare_for_compositing()
{
    web_canvas_2d_context_prepare_for_compositing(this);
}

void Canvas2DContextBase::ensure_backing_storage()
{
    web_canvas_2d_context_ensure_backing_storage(this);
}

void Canvas2DContextBase::discard_backing_storage()
{
    web_canvas_2d_context_discard_backing_storage(this);
}

Optional<Compositing::CanvasId> Canvas2DContextBase::canvas_id() const
{
    u64 canvas_id = 0;
    if (!web_canvas_2d_context_canvas_id(cell_of(*this), &canvas_id))
        return {};
    return Compositing::CanvasId { canvas_id };
}

Bindings::PredefinedColorSpace Canvas2DContextBase::color_space() const
{
    return predefined_color_space_from_underlying(web_canvas_2d_context_color_space(cell_of(*this)));
}

Optional<Gfx::DecodedImageFrame> Canvas2DContextBase::read_pixels(Gfx::IntRect const& rect, Gfx::AlphaType alpha_type, Bindings::PredefinedColorSpace color_space)
{
    auto frame = adopt_own_if_nonnull(static_cast<Gfx::DecodedImageFrame*>(web_canvas_2d_context_read_pixels(this, rect, to_underlying(alpha_type), to_underlying(color_space))));
    if (!frame)
        return {};
    return move(*frame);
}

bool Canvas2DContextBase::draw_image(ImageBitmap& image_bitmap, float x, float y)
{
    return web_canvas_2d_context_draw_image_bitmap(this, &image_bitmap, x, y);
}

static CanvasHost& host_from(void* canvas_host)
{
    return *static_cast<CanvasHost*>(canvas_host);
}

void web_canvas_2d_canvas_did_change_content(void* canvas_host)
{
    host_from(canvas_host).did_change_canvas_content();
}

void web_canvas_2d_canvas_did_create_backing_storage(void* canvas_host)
{
    host_from(canvas_host).did_create_canvas_backing_storage();
}

static bool transport_for(Page& page, Compositor::CompositorHost::Canvas2DTransport* out_transport)
{
    if (!page.has_compositor_host())
        return false;
    auto transport = page.compositor_host().create_canvas_2d_transport();
    if (!transport.has_value())
        return false;
    *out_transport = *transport;
    return true;
}

bool web_canvas_2d_create_transport(EnvironmentSettingsObject& settings_object, Compositor::CompositorHost::Canvas2DTransport* out_transport)
{
    return transport_for(settings_object.page(), out_transport);
}

EnvironmentSettingsObject* web_canvas_2d_canvas_relevant_settings_object(void* canvas_host)
{
    return &host_from(canvas_host).canvas_relevant_settings_object();
}

// https://drafts.csswg.org/css-font-loading/#font-source
// The font source of an OffscreenCanvas, given its relevant settings object.
// NB: The settings object only finds the global object and the fonts of the realm, which every world shares.
static CSS::FontComputer& offscreen_canvas_font_computer(EnvironmentSettingsObject& settings_object)
{
    // 2. Otherwise, object's font style source object is an OffscreenCanvas object:
    // 1. Let global be object's relevant global object.
    auto& global_object = global_window_or_worker_global_scope(settings_object).this_impl();

    // 2. If global is a Window object, then return global's associated Document.
    if (auto* window = as_if<Window>(global_object))
        return window->associated_document().font_computer();

    // 3. Assert: global implements WorkerGlobalScope.
    // 4. Return global.
    return as<WorkerGlobalScope>(global_object).font_computer();
}

u64 web_canvas_2d_canvas_font_environment_generation(void* canvas_host, EnvironmentSettingsObject* offscreen_settings_object)
{
    if (!canvas_host)
        return offscreen_canvas_font_computer(*offscreen_settings_object).environment_generation();
    return host_from(canvas_host).canvas_font_computer().environment_generation();
}

// NB: A style sheet loads and unloads its fonts when it is added, removed, enabled or disabled, but a change of what
//     its media queries match waits for the next style update. An @font-face rule inside an @media rule can come or go
//     there, so the font environment generation of a canvas element is current only after that update.
void web_canvas_2d_canvas_update_style_for_font(void* canvas)
{
    auto& canvas_element = *static_cast<HTMLCanvasElement*>(static_cast<GC::Cell*>(canvas));
    auto& document = canvas_element.document();
    if (!document.needs_media_rule_evaluation())
        return;
    Layout::ForcedReadScope read { document };
    document.update_style_for_element(DOM::AbstractElement { canvas_element }, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
}

bool web_canvas_2d_canvas_directionality_is_rtl(void* canvas)
{
    auto& canvas_element = *static_cast<HTMLCanvasElement*>(static_cast<GC::Cell*>(canvas));
    return canvas_element.directionality() == DOM::Element::Directionality::Rtl;
}

// Runs the steps with what the font of a context resolves against: the font source of its canvas, what the font
// inherits, and for a canvas element, what its lengths resolve against.
// NB: The canvas is null for an OffscreenCanvas, which passes its relevant settings object instead.
void web_canvas_2d_canvas_with_font_environment(void* canvas, EnvironmentSettingsObject* offscreen_settings_object, CanvasFontSteps steps, void* steps_context)
{
    CanvasFontEnvironment environment;
    // NB: The default font for a canvas is 10px sans-serif so we use a point size of 8 here.
    auto default_metrics = Platform::FontPlugin::the().default_font(8)->pixel_metrics();
    environment.default_font = { 10, default_metrics.x_height, default_metrics.cap_height, default_metrics.advance_of_ascii_zero };
    environment.inherited_font_size_raw = CSSPixels { 10 }.raw_value();
    environment.inherited_math_depth = CSS::InitialValues::math_depth();
    environment.computed_math_depth = CSS::InitialValues::math_depth();
    environment.inherited_font_weight = CSS::InitialValues::font_weight();
    environment.default_user_font_size_raw = CSS::StyleComputer::default_user_font_size().raw_value();
    auto set_font_source = [&](CSS::FontComputer& font_computer) {
        // NB: The snapshot and the memo stay live while the steps run, as the font computer holds them.
        environment.font_face_snapshot = font_computer.font_face_snapshot().ptr();
        environment.font_cascade_memo = &font_computer.font_cascade_memo();
        environment.environment_generation = font_computer.environment_generation();
    };

    if (!canvas) {
        set_font_source(offscreen_canvas_font_computer(*offscreen_settings_object));
        steps(steps_context, environment, nullptr, nullptr);
        return;
    }

    auto& canvas_element = *static_cast<HTMLCanvasElement*>(static_cast<GC::Cell*>(canvas));
    // NB: Once pending style work is settled, the canvas's installed style is current, unless it is below
    //     display:none, where style updates leave it stale. Only then is its style computed again.
    auto& document = canvas_element.document();
    Layout::ForcedReadScope read { document };
    document.update_style_for_element(DOM::AbstractElement { canvas_element }, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
    auto const& style = canvas_element.installed_style();
    if (!style || has_flag(style.dependency_flags(), CSS::StyleRecordDependencyFlag::InDisplayNoneSubtree))
        document.update_style_for_element(DOM::AbstractElement { canvas_element });

    if (canvas_element.navigable() && canvas_element.is_connected()) {
        // NOTE: Since we can't set a math depth directly here we always use the inherited value for the computed value
        environment.computed_math_depth = canvas_element.style_group<CSS::ComputedValues::FontValues>()->math_depth;

        // NOTE: The canvas itself is considered the inheritance parent
        DOM::AbstractElement inheritance_parent { canvas_element };
        if (inheritance_parent.has_style()) {
            auto const& computed_style = inheritance_parent.computed_style();
            environment.inherited_font_size_raw = computed_style->font_size().raw_value();
            environment.inherited_math_depth = computed_style->math_depth();
            environment.inherited_font_weight = computed_style->font_weight();
        }
    }
    set_font_source(canvas_element.canvas_font_computer());

    auto computation_context = canvas_element.canvas_font_computation_context();
    auto length = CSS::to_ffi_length_resolution_context(computation_context.length_resolution_context);
    CSS::ElementFactsForRust element_facts { &computation_context.length_resolution_context, computation_context.abstract_element };
    auto ffi_element_facts = element_facts.to_ffi();
    steps(steps_context, environment, &length, &ffi_element_facts);
}

// The viewport of the canvas element, and if asked, the computed style that its colors resolve against.
void web_canvas_2d_canvas_environment(void* canvas_host, bool with_color_style, double* out_viewport_width, double* out_viewport_height, CSS::StyleValueFFI::FfiColorResolutionStyle* out_color_style)
{
    auto& host = host_from(canvas_host);
    auto viewport_rect = host.canvas_viewport_rect();
    *out_viewport_width = viewport_rect.width().to_double();
    *out_viewport_height = viewport_rect.height().to_double();
    if (with_color_style)
        *out_color_style = host.canvas_color_resolution_style().to_ffi();
}

// The x-height, the cap height and the advance of the digit zero of the default font, which the font of a context
// starts out as.
void web_canvas_2d_default_font_metrics(float* out_metrics)
{
    // NB: The default font for a canvas is 10px sans-serif so we use a point size of 8 here.
    auto const& metrics = Platform::FontPlugin::the().default_font(8)->pixel_metrics();
    out_metrics[0] = metrics.x_height;
    out_metrics[1] = metrics.cap_height;
    out_metrics[2] = metrics.advance_of_ascii_zero;
}

bool web_canvas_2d_canvas_resolve_filter_reference(void* canvas_host, FlatPtr url_string, void* sink, bool* origin_clean, size_t* primitives_used)
{
    auto& host = host_from(canvas_host);
    auto* canvas = as_if<HTMLCanvasElement>(host.canvas_event_target());
    if (!canvas)
        return false;

    auto& document = canvas->document();
    auto const url = Utf16String::from_raw(url_string);
    Utf16String fragment;
    if (url.utf16_view().starts_with('#')) {
        fragment = SVG::decode_fragment_identifier(url.utf16_view().substring_view(1));
    } else {
        auto parsed_url = document.encoding_parse_url(url);
        if (!parsed_url.has_value() || !parsed_url->fragment().has_value()
            || !parsed_url->equals(document.url(), URL::ExcludeFragment::Yes))
            return false;
        fragment = SVG::decode_fragment_identifier(*parsed_url->fragment());
    }
    if (fragment.is_empty())
        return false;

    document.update_style();
    auto element = document.get_element_by_id(fragment);
    auto* filter = element ? as_if<SVG::SVGFilterElement>(*element) : nullptr;
    if (!filter)
        return false;

    // A filter inside a display:none subtree isn't rendered, and leaves the draw unfiltered.
    for (DOM::Element const* ancestor = filter; ancestor; ancestor = ancestor->parent_element().ptr()) {
        auto display_none_state = ancestor->display_none_state();
        if (!display_none_state.has_value() || display_none_state->display_is_none)
            return false;
    }

    // NB: Every filter a list refers to counts toward one budget, as a CSS filter's one resolved filter does.
    if (!Painting::svg_filter_fits_primitive_budget(*filter, *primitives_used))
        return false;

    for (auto const* child = filter->first_child(); child; child = child->next_sibling()) {
        if (auto const* image = as_if<SVG::SVGFEImageElement>(*child)) {
            // NB: An image that hasn't loaded yet draws nothing, since only the frames available now go to the compositor.
            auto data = image->image_data();
            if (data && data->is_cors_cross_origin())
                *origin_clean = false;
        }
    }
    auto bitmap_size = host.bitmap_size_for_canvas();
    Layout::RustFFI::rust_svg_filter_push_primitives(filter, sink, bitmap_size.width(), bitmap_size.height());
    return true;
}

Gfx::DecodedImageFrame* web_canvas_2d_image_frame_from_pixels(u8 const* first_row, size_t pitch, i32 width, i32 height, u8 color_space)
{
    // NB: The bitmap is shareable, so that the frame shares its memory instead of copying the pixels again.
    auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied, { width, height });
    if (bitmap.is_error())
        return nullptr;
    auto row_size = static_cast<size_t>(width) * sizeof(Gfx::RawPixel);
    for (int y = 0; y < height; ++y)
        __builtin_memcpy(bitmap.value()->scanline(y), first_row + static_cast<size_t>(y) * pitch, row_size);
    auto frame = Gfx::DecodedImageFrame::create(*bitmap.release_value(), Compositing::gfx_color_space_for(predefined_color_space_from_underlying(color_space)));
    if (frame.is_error())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

// The image element that is the source, as the provider of its image.
static Layout::ImageProvider const& image_provider_from(void* source, CanvasImageSourceKind kind)
{
    auto& cell = *static_cast<GC::Cell*>(source);
    if (kind == CanvasImageSourceKind::HTMLImageElement)
        return as<HTMLImageElement>(cell);
    VERIFY(kind == CanvasImageSourceKind::SVGImageElement);
    return as<SVG::SVGImageElement>(cell);
}

void web_canvas_2d_image_source_facts(void* source, CanvasImageSourceKind kind, ImageSourceFactsWanted wanted, ImageSourceFacts* out_facts)
{
    auto& facts = *out_facts;
    auto& cell = *static_cast<GC::Cell*>(source);
    switch (kind) {
    case CanvasImageSourceKind::HTMLImageElement:
    case CanvasImageSourceKind::SVGImageElement: {
        auto const& image = image_provider_from(source, kind);
        auto image_data = image.decoded_image_data();
        facts.is_cors_cross_origin = image_data && image_data->is_cors_cross_origin();
        // NB: The natural size of an SVG image can take a style update of its document to find.
        if (wanted == ImageSourceFactsWanted::OriginCleanliness)
            return;
        if (auto width = image.intrinsic_width(); width.has_value()) {
            facts.has_natural_width = true;
            facts.natural_width = width->raw_value();
        }
        if (auto height = image.intrinsic_height(); height.has_value()) {
            facts.has_natural_height = true;
            facts.natural_height = height->raw_value();
        }
        if (auto aspect_ratio = image.intrinsic_aspect_ratio(); aspect_ratio.has_value()) {
            facts.has_natural_aspect_ratio = true;
            facts.natural_aspect_ratio_numerator = aspect_ratio->numerator().raw_value();
            facts.natural_aspect_ratio_denominator = aspect_ratio->denominator().raw_value();
        }
        facts.has_image_data = image_data != nullptr;
        if (auto* image_element = as_if<HTMLImageElement>(cell))
            facts.current_request_state = image_element->current_request_state();
        return;
    }
    case CanvasImageSourceKind::HTMLVideoElement: {
        auto& video = as<HTMLVideoElement>(cell);
        facts.ready_state = to_underlying(video.ready_state());
        facts.is_cors_cross_origin = video.media_data_is_cors_cross_origin();
        facts.width = video.video_width();
        facts.height = video.video_height();
        return;
    }
    case CanvasImageSourceKind::HTMLCanvasElement: {
        auto& canvas = as<HTMLCanvasElement>(cell);
        facts.origin_clean = canvas.is_origin_clean();
        facts.width = static_cast<i32>(canvas.width());
        facts.height = static_cast<i32>(canvas.height());
        auto const* bitmap_renderer = canvas.canvas_bitmap_renderer_context();
        facts.has_valid_bitmap_renderer_output = bitmap_renderer && !bitmap_renderer->is_blank();
        if (facts.has_valid_bitmap_renderer_output) {
            auto size = canvas.bitmap_size_for_canvas();
            facts.bitmap_width = size.width();
            facts.bitmap_height = size.height();
        }
        return;
    }
    }
    VERIFY_NOT_REACHED();
}

// The id of the canvas that a canvas draws into, readied to be drawn, if it is drawn by its id.
bool web_canvas_2d_image_source_canvas_id(void* source, CanvasImageSourceKind kind, u64* out_canvas_id, bool* out_source_is_2d)
{
    VERIFY(kind == CanvasImageSourceKind::HTMLCanvasElement);
    auto& source_canvas = as<HTMLCanvasElement>(*static_cast<GC::Cell*>(source));
    if (source_canvas.is_placeholder())
        return false;
    bool const source_is_2d = source_canvas.canvas_rendering_context_2d() != nullptr;
    source_canvas.ensure_backing_storage();
    if (!source_is_2d)
        source_canvas.prepare_for_compositing();
    auto source_canvas_id = source_canvas.canvas_id();
    *out_source_is_2d = source_is_2d;
    if (!source_canvas_id.has_value())
        return false;
    *out_canvas_id = source_canvas_id->value();
    return true;
}

// The frame of an image or a canvas. A vector image is rasterized at the raster size instead of its natural size, if
// that size is not empty and the raster can be made, and out_rasterized says whether it was.
Gfx::DecodedImageFrame* web_canvas_2d_image_source_frame(void* source, CanvasImageSourceKind kind, i32 raster_width, i32 raster_height, bool* out_rasterized)
{
    *out_rasterized = false;
    auto frame = [&] -> Optional<Gfx::DecodedImageFrame> {
        if (kind == CanvasImageSourceKind::HTMLCanvasElement) {
            auto& canvas = as<HTMLCanvasElement>(*static_cast<GC::Cell*>(source));
            canvas.prepare_for_compositing();
            return canvas.get_frame_from_surface();
        }
        auto const& image = image_provider_from(source, kind);
        auto image_data = image.decoded_image_data();
        if (!image_data)
            return {};

        Gfx::IntSize raster_size { raster_width, raster_height };
        if (!raster_size.is_empty() && image_data->is_vector()) {
            if (auto raster_frame = image_data->default_frame(raster_size); raster_frame.has_value()) {
                *out_rasterized = true;
                return raster_frame;
            }
        }

        Gfx::IntSize size;
        auto intrinsic_width = image.intrinsic_width();
        auto intrinsic_height = image.intrinsic_height();
        if (intrinsic_width.has_value() && intrinsic_height.has_value())
            size = { intrinsic_width->to_int(), intrinsic_height->to_int() };

        return image_data->default_frame(size);
    }();
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

bool web_canvas_2d_capture_video_frame(void* source, CapturedVideoFrame* out_frame)
{
    auto& video = as<HTMLVideoElement>(*static_cast<GC::Cell*>(source));
    auto captured_frame = video.capture_current_video_frame();
    if (!captured_frame.has_value())
        return false;
    VERIFY(captured_frame->hold);
    *out_frame = {
        .hold = &captured_frame->hold.release_nonnull().leak_ref(),
        .sink_handle = captured_frame->sink_handle.value(),
        .generation = captured_frame->generation,
    };
    return true;
}

bool web_canvas_2d_video_transport(void* source, Compositor::CompositorHost::Canvas2DTransport* out_transport)
{
    auto& video = as<HTMLVideoElement>(*static_cast<GC::Cell*>(source));
    return transport_for(video.document().page(), out_transport);
}

}
