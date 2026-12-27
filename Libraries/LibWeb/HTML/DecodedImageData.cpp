/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibGfx/Bitmap.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/ImagePaint.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/SVG/SVGSVGElement.h>

namespace Web::HTML {

extern "C" {
void web_rust_decoded_image_data_restart_animation(DecodedImageData*);
void web_rust_decoded_image_data_document_state_changed(DecodedImageData*, DOM::RustFFI::DocumentStateChange);
Gfx::DecodedImageFrame const* web_rust_decoded_image_data_animated_first_frame(DecodedImageData const*, bool premultiply_alpha);
Gfx::DecodedImageFrame const* web_rust_decoded_image_data_vector_frame(DecodedImageData const*, i32 width, i32 height, u8 color_scheme);
bool web_rust_decoded_image_data_vector_image_paint(DecodedImageData const*, float dest_width, float dest_height, float accumulated_scale_x, float accumulated_scale_y, u8 color_scheme, DOM::RustFFI::VectorImagePaint*);
Layout::RustFFI::DocumentHost const* web_rust_decoded_image_data_render_at_scale(DecodedImageData const*, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme, bool classifies_for_force_dark);
void web_rust_decoded_image_data_did_request_frame(DecodedImageData*);
Gfx::DecodedImageFrame* web_svg_image_rasterize(SVG::SVGSVGElement& root, Layout::RustFFI::DocumentHost const* host, i32 css_width, i32 css_height, u8 color_scheme, i32 width, i32 height);

DOM::DocumentObserver* web_html_decoded_image_data_observe_document(DOM::Document&, DecodedImageData*);
void web_html_connect_compositor_to_image_decoder(DOM::Document&);
void web_rust_css_image_resources_image_data_did_update(void* client);
bool web_html_decoded_image_data_document_is_fully_active_and_visible(DOM::DocumentObserver&);
}

static CSS::SizeWithAspectRatio natural_size_from(Layout::RustFFI::FfiNaturalSize const& natural_size)
{
    CSS::SizeWithAspectRatio result { natural_size.width, natural_size.height, {} };
    if (natural_size.has_aspect_ratio)
        result.aspect_ratio = CSSPixelFraction { natural_size.aspect_ratio_numerator, natural_size.aspect_ratio_denominator };
    return result;
}

static Optional<ShownImage> shown_image_from(void* data, Layout::RustFFI::FfiNaturalSize const& natural_size, bool shows_image)
{
    if (!shows_image)
        return {};
    return ShownImage { static_cast<DecodedImageData*>(data), natural_size_from(natural_size) };
}

Optional<ShownImage> shown_image_of(DOM::Element const& element)
{
    Layout::RustFFI::FfiNaturalSize natural_size {};
    bool shows_image = false;
    auto* data = Layout::RustFFI::rust_html_element_shown_image(&element, &natural_size, &shows_image);
    return shown_image_from(data, natural_size, shows_image);
}

Optional<ShownImage> shown_image_of_box(Layout::Node const& image_box)
{
    VERIFY(image_box.kind() == Layout::RustFFI::NodeKind::ImageBox);
    Layout::RustFFI::FfiNaturalSize natural_size {};
    bool shows_image = false;
    auto* data = Layout::RustFFI::rust_layout_box_shown_image(image_box.document_host(), Layout::Node::slot_id(&image_box), as_if<DOM::Element>(image_box.dom_node()), &natural_size, &shows_image);
    return shown_image_from(data, natural_size, shows_image);
}

// The size to draw an image at that its caller does not size: its natural size, or nothing where it has none.
static Gfx::IntSize natural_frame_size(CSS::SizeWithAspectRatio const& natural_size)
{
    if (!natural_size.width.has_value() || !natural_size.height.has_value())
        return {};
    return CSSPixelSize { *natural_size.width, *natural_size.height }.to_type<int>();
}

CSS::PreferredColorScheme vector_image_color_scheme_of(DOM::Element const& element)
{
    auto const& document = element.document();
    auto document_supports_light_or_dark = document.supports_color_scheme("light"_utf16_fly_string) || document.supports_color_scheme("dark"_utf16_fly_string);
    auto fallback = document.svg_image_color_scheme().value_or(document.page().preferred_color_scheme());
    return static_cast<CSS::PreferredColorScheme>(DOM::RustFFI::rust_html_element_vector_image_color_scheme(&element, document_supports_light_or_dark, to_underlying(fallback)));
}

CSS::PreferredColorScheme up_to_date_vector_image_color_scheme_of(DOM::Element const& element)
{
    // OPTIMIZATION: No other image reads the color scheme it is drawn in.
    if (auto image_data = shown_image_data_of(element); !image_data || !image_data->is_vector())
        return CSS::PreferredColorScheme::Auto;
    if (element.is_connected()) {
        auto& document = const_cast<DOM::Document&>(element.document());
        Layout::ForcedReadScope read { document };
        document.update_style_for_element(DOM::AbstractElement { element }, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
        // NB: Style updates leave the style of an element below display:none stale.
        auto const& style = element.installed_style();
        if (!style || has_flag(style.dependency_flags(), CSS::StyleRecordDependencyFlag::InDisplayNoneSubtree))
            document.update_style_for_element(DOM::AbstractElement { element });
    }
    return vector_image_color_scheme_of(element);
}

Optional<Gfx::DecodedImageFrame> ShownImage::current_frame(CSS::PreferredColorScheme color_scheme, Optional<Gfx::IntSize> size) const
{
    if (!data)
        return {};
    return data->current_frame(size.value_or(natural_frame_size(natural_size)), color_scheme);
}

Optional<Gfx::DecodedImageFrame> ShownImage::default_frame(CSS::PreferredColorScheme color_scheme, Optional<Gfx::IntSize> size, bool premultiply_alpha) const
{
    if (!data)
        return {};
    return data->default_frame(size.value_or(natural_frame_size(natural_size)), color_scheme, premultiply_alpha);
}

GC::Ptr<DecodedImageData> shown_image_data_of(DOM::Element const& element)
{
    return static_cast<DecodedImageData*>(DOM::RustFFI::rust_html_element_shown_image_data(&element));
}

static Optional<Gfx::DecodedImageFrame> frame_at(Gfx::DecodedImageFrame const* frame)
{
    if (!frame)
        return {};
    return *frame;
}

// The frame the image has to show it with, which may be smaller than the image, or none while it has not been decoded.
Optional<Gfx::DecodedImageFrame> DecodedImageData::current_frame(Gfx::IntSize size, CSS::PreferredColorScheme color_scheme) const
{
    switch (kind()) {
    case Kind::Bitmap:
        return frame_at(static_cast<Gfx::DecodedImageFrame const*>(DOM::RustFFI::rust_bitmap_image_current_frame(static_cast<DOM::RustFFI::BitmapImage const*>(facts().content))));
    case Kind::AnimatedBitmap:
        return frame_at(web_rust_decoded_image_data_animated_first_frame(this, true));
    case Kind::Vector:
        return frame_at(web_rust_decoded_image_data_vector_frame(this, size.width(), size.height(), to_underlying(color_scheme)));
    }
    VERIFY_NOT_REACHED();
}

// The frame at the image's full size, for whatever reads the image's own pixels, e.g. a canvas it is drawn into, or none
// if the image cannot be had at that size.
Optional<Gfx::DecodedImageFrame> DecodedImageData::default_frame(Gfx::IntSize size, CSS::PreferredColorScheme color_scheme, bool premultiply_alpha) const
{
    switch (kind()) {
    case Kind::Bitmap:
        return frame_at(static_cast<Gfx::DecodedImageFrame const*>(DOM::RustFFI::rust_bitmap_image_default_frame(static_cast<DOM::RustFFI::BitmapImage const*>(facts().content), premultiply_alpha)));
    case Kind::AnimatedBitmap:
        return frame_at(web_rust_decoded_image_data_animated_first_frame(this, premultiply_alpha));
    case Kind::Vector:
        // FIXME: Implement this properly once we support animated SVGs, potentially by creating a temporary internal
        //        document which has animations disabled.
        return current_frame(size, color_scheme);
    }
    VERIFY_NOT_REACHED();
}

// A frame of an SVG image, rendered in the given color scheme instead of the painting color scheme.
Optional<Gfx::DecodedImageFrame> DecodedImageData::vector_frame(Gfx::IntSize size, CSS::PreferredColorScheme color_scheme) const
{
    VERIFY(is_vector());
    Painting::VectorImageKey key { size.to_type<CSSPixels>(), 1, color_scheme };
    auto const* host = render_at_scale(key);
    if (!host)
        return {};
    auto frame = adopt_own_if_nonnull(web_svg_image_rasterize(svg_root_element(), host, key.css_size.width().raw_value(), key.css_size.height().raw_value(), to_underlying(color_scheme), size.width(), size.height()));
    if (!frame)
        return {};
    return *frame;
}

void DecodedImageData::restart_animation()
{
    web_rust_decoded_image_data_restart_animation(this);
}

CSS::SizeWithAspectRatio DecodedImageData::natural_size() const
{
    Layout::RustFFI::FfiNaturalSize natural_size {};
    Layout::RustFFI::rust_image_data_natural_size(const_cast<DecodedImageData*>(this), 0, &natural_size);
    return natural_size_from(natural_size);
}

Optional<Painting::ImagePaint> DecodedImageData::image_paint(Painting::ImagePaintRequest const& request) const
{
    switch (kind()) {
    case Kind::Bitmap:
    case Kind::AnimatedBitmap: {
        // NB: What asks for the image here, e.g. a cursor, rasterizes it into a bitmap of its own right away, which no
        //     recording reports the draw of, so it gets the image at its full size.
        auto frame = default_frame({}, CSS::PreferredColorScheme::Auto);
        if (!frame.has_value())
            return {};
        return Painting::ImagePaint { Painting::ImagePaint::DecodedFrame { .frame = frame.release_value(), .natural_size = { facts().natural_width, facts().natural_height } } };
    }
    case Kind::Vector: {
        DOM::RustFFI::VectorImagePaint paint {};
        if (!web_rust_decoded_image_data_vector_image_paint(this, request.dest_rect.width(), request.dest_rect.height(), request.accumulated_scale.width(), request.accumulated_scale.height(), to_underlying(request.color_scheme), &paint))
            return {};
        Painting::VectorImageKey key { { CSSPixels::from_raw(paint.css_width), CSSPixels::from_raw(paint.css_height) }, paint.raster_scale, static_cast<CSS::PreferredColorScheme>(paint.color_scheme) };
        return Painting::ImagePaint { Painting::ImagePaint::VectorImage { .host = static_cast<Layout::RustFFI::DocumentHost const*>(paint.host), .key = key, .list_size = { paint.list_width, paint.list_height } } };
    }
    }
    VERIFY_NOT_REACHED();
}

SVG::SVGSVGElement& DecodedImageData::svg_root_element() const
{
    VERIFY(is_vector());
    return *const_cast<SVG::SVGSVGElement*>(static_cast<SVG::SVGSVGElement const*>(facts().content));
}

DOM::Document& DecodedImageData::svg_document() const
{
    return svg_root_element().document();
}

Layout::RustFFI::DocumentHost const* DecodedImageData::render_at_scale(Painting::VectorImageKey const& key, ClassifiesForForceDark classifies_for_force_dark) const
{
    return web_rust_decoded_image_data_render_at_scale(this, key.css_size.width().raw_value(), key.css_size.height().raw_value(), key.raster_scale, to_underlying(key.color_scheme), classifies_for_force_dark == ClassifiesForForceDark::Yes);
}

void DecodedImageData::did_request_frame()
{
    web_rust_decoded_image_data_did_request_frame(this);
}

u64 DecodedImageData::still_image_id() const
{
    return kind() == Kind::Bitmap ? DOM::RustFFI::rust_bitmap_image_still_image_id(static_cast<DOM::RustFFI::BitmapImage const*>(facts().content)) : 0;
}

size_t DecodedImageData::external_memory_size() const
{
    auto const& info = type_info();
    return info.external_memory_size ? info.external_memory_size(reinterpret_cast<GC::Cell const*>(this)) : 0;
}

static void tell_of_document_state_change(GC::Weak<DecodedImageData> const& weak_image_data, DOM::RustFFI::DocumentStateChange change)
{
    if (auto image_data = weak_image_data.ptr())
        web_rust_decoded_image_data_document_state_changed(image_data.ptr(), change);
}

DOM::DocumentObserver* web_html_decoded_image_data_observe_document(DOM::Document& document, DecodedImageData* image_data)
{
    using DOM::RustFFI::DocumentStateChange;
    auto observer = GC::Heap::the().allocate<DOM::DocumentObserver>(document);
    auto weak_image_data = GC::Weak { *image_data };
    observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(weak_image_data), [](auto& weak_image_data) {
        tell_of_document_state_change(weak_image_data, DocumentStateChange::BecameInactive);
    }));
    observer->set_document_became_active(GC::create_function(GC::Heap::the(), GC::captures(weak_image_data), [](auto& weak_image_data) {
        tell_of_document_state_change(weak_image_data, DocumentStateChange::BecameActive);
    }));
    observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(weak_image_data), [](auto& weak_image_data, VisibilityState visibility_state) {
        tell_of_document_state_change(weak_image_data, visibility_state == VisibilityState::Hidden ? DocumentStateChange::BecameHidden : DocumentStateChange::BecameVisible);
    }));
    return observer.ptr();
}

bool web_html_decoded_image_data_document_is_fully_active_and_visible(DOM::DocumentObserver& observer)
{
    return observer.document()->is_fully_active() && !observer.document()->hidden();
}

static Compositor::CompositorConnection* ensure_compositor_connection(Page& page)
{
    page.ensure_compositor_host();
    return page.has_compositor_host() ? page.compositor_host().compositor_connection() : nullptr;
}

void web_html_connect_compositor_to_image_decoder(DOM::Document& document)
{
    if (auto* compositor = ensure_compositor_connection(document.page()))
        Compositor::RustFFI::compositor_connection_ensure_image_decoder_channel(compositor);
}

}

using Web::HTML::DecodedImageData;

namespace Web::DOM::RustFFI {

// NB: A slot whose address has the lowest bit set names a CSS image resource of Bindings/Rust/src/css/image_resources.rs
//     rather than a Client.
static bool is_css_image_resource_slot(void* slot)
{
    return bit_cast<size_t>(slot) & 1;
}

void web_html_decoded_image_data_notify_clients(void* const* slots, size_t count)
{
    // NB: A client told before may unregister one after it, which then leaves a null slot.
    for (size_t i = 0; i < count; ++i) {
        auto* slot = slots[i];
        if (!slot)
            continue;
        if (is_css_image_resource_slot(slot)) {
            HTML::web_rust_css_image_resources_image_data_did_update(slot);
            continue;
        }
        // NB: Any other slot names an element that shows the image data in its image box. An SVG image works out its
        //     natural size again after it redraws itself or changes color scheme, while that of a raster image stays.
        auto& element = *static_cast<DOM::Element*>(slot);
        if (auto image_data = HTML::shown_image_data_of(element); !image_data || image_data->is_vector())
            CSS::record_element_replaced_content_input(element);
        Painting::push_replaced_image_paint_facts(element);
    }
}

bool web_html_decoded_image_data_have_clients_that_may_render(void* const* slots, size_t count)
{
    for (size_t i = 0; i < count; ++i) {
        auto* slot = slots[i];
        if (!slot)
            continue;
        // NB: A CSS image resource has clients that may paint its image.
        if (is_css_image_resource_slot(slot))
            return true;
        // NB: An object or embed element whose box is not an image box shows its document or its fallback content
        //     instead of its image.
        auto const& element = *static_cast<DOM::Element const*>(slot);
        if (element.has_layout_box() && (!(is<HTML::HTMLObjectElement>(element) || is<HTML::HTMLEmbedElement>(element)) || static_cast<CSS::ElementBoxKind>(CSS::StyleEngineFFI::style_engine_element_box_kind(&element)) == CSS::ElementBoxKind::Image))
            return true;
    }
    return false;
}

void web_html_decoded_image_data_deferred_invoke(void* context, void (*steps)(void*))
{
    Core::deferred_invoke([context, steps] { steps(context); });
}

void web_html_still_image_decode(void* element, void const* still_image, u8 reduction_denominator, void* decoded, void* failed, void (*steps)(void*))
{
    auto run_steps = [decoded = GC::Root<GC::Cell>(static_cast<GC::Cell*>(decoded)), failed = GC::Root<GC::Cell>(static_cast<GC::Cell*>(failed)), steps](bool is_decoded) {
        steps(is_decoded ? decoded.ptr() : failed.ptr());
    };
    if (auto* compositor = HTML::ensure_compositor_connection(static_cast<DOM::Element*>(element)->document().page()))
        Compositor::RustFFI::compositor_connection_decode_still_image(compositor, still_image, reduction_denominator, Compositor::answer_receiver(move(run_steps)));
    else
        run_steps(true);
}

bool web_html_bitmap_image_frame_pixels_are_held_elsewhere(void const* frame)
{
    return static_cast<Gfx::DecodedImageFrame const*>(frame)->pixels_are_held_elsewhere();
}

void web_html_bitmap_images_start_timer(i64 delay_in_milliseconds)
{
    static auto* timer = &Core::Timer::create_single_shot(AK::Duration::zero(), [] {
        rust_bitmap_images_timer_fired();
    }).leak_ref();
    // NB: Rust only asks for a deadline that is earlier than the one the timer has, and start() leaves an active
    //     timer alone.
    timer->restart(AK::Duration::from_milliseconds(delay_in_milliseconds));
}

}

namespace Web::Layout::RustFFI {

// NB: The filter graph that Rust builds draws the image of an feImage with this, see Rust/src/svg/filter.rs.
void* web_html_decoded_image_data_frame(void* image_data, DOM::Node* element, i32 width, i32 height)
{
    auto color_scheme = HTML::vector_image_color_scheme_of(as<DOM::Element>(*element));
    auto frame = static_cast<HTML::DecodedImageData const*>(image_data)->default_frame({ width, height }, color_scheme);
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

}
