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
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/Layout/ForcedReadScope.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGSVGElement.h>

namespace Web::HTML {

extern "C" {
Gfx::DecodedImageFrame const* web_rust_decoded_image_data_animated_first_frame(DecodedImageData const*, bool premultiply_alpha);
Gfx::DecodedImageFrame const* web_rust_decoded_image_data_vector_frame(DecodedImageData const*, i32 width, i32 height, u8 color_scheme);
void web_rust_decoded_image_data_did_request_frame(DecodedImageData*);
bool web_rust_decoded_image_data_has_clients_that_paint(DecodedImageData const*);

void web_html_connect_compositor_to_image_decoder(DOM::Document&);
void web_rust_css_image_resources_image_data_did_update(void* client);
DOM::Document* web_rust_css_image_resources_document(void* client);
}

CSS::SizeWithAspectRatio natural_size_from(Layout::RustFFI::FfiNaturalSize const& natural_size)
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
    if (element.is_connected())
        CSS::StyleEngineFFI::rust_css_update_style_even_if_hidden(&element);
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

CSS::SizeWithAspectRatio DecodedImageData::natural_size() const
{
    Layout::RustFFI::FfiNaturalSize natural_size {};
    Layout::RustFFI::rust_image_data_natural_size(const_cast<DecodedImageData*>(this), 0, &natural_size);
    return natural_size_from(natural_size);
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

void DecodedImageData::did_request_frame()
{
    web_rust_decoded_image_data_did_request_frame(this);
}

bool DecodedImageData::has_clients_that_paint() const
{
    return web_rust_decoded_image_data_has_clients_that_paint(this);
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
        // NB: Any other slot names an element that shows the image data in its image box.
        rust_html_element_shown_image_changed(static_cast<Element*>(slot));
    }
}

static bool client_may_render(void* slot)
{
    // NB: A CSS image resource has clients that may paint its image.
    if (is_css_image_resource_slot(slot))
        return true;
    // NB: An object or embed element whose box is not an image box shows its document or its fallback content
    //     instead of its image.
    auto const& element = *static_cast<DOM::Element const*>(slot);
    return element.has_layout_box() && (!(is<HTML::HTMLObjectElement>(element) || is<HTML::HTMLEmbedElement>(element)) || CSS::StyleEngineFFI::style_engine_element_asks_for_image_box(&element));
}

bool web_html_decoded_image_data_have_clients_that_may_render(void* const* slots, size_t count)
{
    return any_of(ReadonlySpan<void*> { slots, count }, [](auto* slot) { return slot && client_may_render(slot); });
}

bool web_html_decoded_image_data_have_clients_that_paint(void* const* slots, size_t count)
{
    return any_of(ReadonlySpan<void*> { slots, count }, [](auto* slot) {
        if (!slot || !client_may_render(slot))
            return false;
        auto const& document = is_css_image_resource_slot(slot) ? *HTML::web_rust_css_image_resources_document(slot) : static_cast<DOM::Element const*>(slot)->document();
        return !document.is_decoded_svg() || SVG::svg_image_may_be_painted(document);
    });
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
