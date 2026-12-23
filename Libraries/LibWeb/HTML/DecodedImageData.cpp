/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/WeakPtr.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/Compositor/CompositorHost.h>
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
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGSVGElement.h>

namespace Web::HTML {

// The compositor host of an animated image, which the Rust cell of the image owns.
struct AnimatedImageCompositorHost {
    AK_ALLOC_WITH_KMALLOC;

    WeakPtr<Compositor::CompositorHost> host;
};

extern "C" {
void web_rust_decoded_image_data_set_is_cors_cross_origin(DecodedImageData*, bool);
void web_rust_decoded_image_data_restart_animation(DecodedImageData*);
void web_rust_decoded_image_data_document_state_changed(DecodedImageData*, DOM::RustFFI::DocumentStateChange);
Gfx::DecodedImageFrame const* web_rust_decoded_image_data_animated_default_frame(DecodedImageData const*);
Gfx::DecodedImageFrame const* web_rust_decoded_image_data_vector_frame(DecodedImageData const*, i32 width, i32 height);
bool web_rust_decoded_image_data_vector_image_paint(DecodedImageData const*, float dest_width, float dest_height, float accumulated_scale_x, float accumulated_scale_y, u8 color_scheme, DOM::RustFFI::VectorImagePaint*);
Layout::RustFFI::DocumentHost const* web_rust_decoded_image_data_render_at_scale(DecodedImageData const*, i32 css_width, i32 css_height, float raster_scale, u8 color_scheme, bool classifies_for_force_dark);
void web_rust_decoded_image_data_did_request_frame(DecodedImageData*);
Gfx::DecodedImageFrame* web_svg_image_rasterize(SVG::SVGSVGElement& root, Layout::RustFFI::DocumentHost const* host, i32 css_width, i32 css_height, u8 color_scheme, i32 width, i32 height);
DecodedImageData* web_rust_decoded_image_data_create_bitmap(DOM::Document&, Gfx::DecodedImageFrame const*, size_t frame_count, i32 natural_width, i32 natural_height, bool can_decode_at_reduced_sizes, u8 first_reduction_denominator, bool draws_are_reported, ByteBuffer* encoded_data, size_t encoded_data_size);
DecodedImageData* web_rust_decoded_image_data_create_animated_bitmap(DOM::Document&, i64 session_id, u32 frame_count, u32 loop_count, Gfx::DecodedImageFrame* first_frame, Gfx::DecodedImageFrame* default_frame, u64 image_decoder_client_generation, AnimatedImageCompositorHost*);

DOM::DocumentObserver* web_html_decoded_image_data_observe_document(DOM::Document&, DecodedImageData*);
void web_rust_css_image_resources_image_data_did_update(void* client);
bool web_html_decoded_image_data_document_is_fully_active_and_visible(DOM::DocumentObserver&);
void web_html_animated_image_start(AnimatedImageCompositorHost const&, u64 frame_id);
void web_html_animated_image_stop(AnimatedImageCompositorHost const&, u64 frame_id);
void web_html_animated_image_destroy(AnimatedImageCompositorHost*, u64 frame_id, i64 session_id, u64 image_decoder_client_generation);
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

Optional<Gfx::DecodedImageFrame> ShownImage::current_frame(Optional<Gfx::IntSize> size) const
{
    if (!data)
        return {};
    return data->current_frame(size.value_or(natural_frame_size(natural_size)));
}

Optional<Gfx::DecodedImageFrame> ShownImage::default_frame(Optional<Gfx::IntSize> size) const
{
    if (!data)
        return {};
    return data->default_frame(size.value_or(natural_frame_size(natural_size)));
}

GC::Ptr<DecodedImageData> shown_image_data_of(DOM::Element const& element)
{
    return static_cast<DecodedImageData*>(DOM::RustFFI::rust_html_element_shown_image_data(&element));
}

void DecodedImageData::set_is_cors_cross_origin(bool value)
{
    web_rust_decoded_image_data_set_is_cors_cross_origin(this, value);
}

static Optional<Gfx::DecodedImageFrame> frame_at(Gfx::DecodedImageFrame const* frame)
{
    if (!frame)
        return {};
    return *frame;
}

// The frame the image has to show it with, which may be smaller than the image, or none while it has not been decoded.
Optional<Gfx::DecodedImageFrame> DecodedImageData::current_frame(Gfx::IntSize size) const
{
    switch (kind()) {
    case Kind::Bitmap:
        return frame_at(static_cast<Gfx::DecodedImageFrame const*>(DOM::RustFFI::rust_bitmap_image_current_frame(static_cast<DOM::RustFFI::BitmapImage const*>(facts().content))));
    case Kind::AnimatedBitmap:
        return frame_at(static_cast<Gfx::DecodedImageFrame const*>(facts().content));
    case Kind::Vector:
        return frame_at(web_rust_decoded_image_data_vector_frame(this, size.width(), size.height()));
    }
    VERIFY_NOT_REACHED();
}

// The frame at the image's full size, for whatever reads the image's own pixels, e.g. a canvas it is drawn into, or none
// if the image cannot be had at that size.
Optional<Gfx::DecodedImageFrame> DecodedImageData::default_frame(Gfx::IntSize size) const
{
    switch (kind()) {
    case Kind::Bitmap:
        return frame_at(static_cast<Gfx::DecodedImageFrame const*>(DOM::RustFFI::rust_bitmap_image_default_frame(static_cast<DOM::RustFFI::BitmapImage const*>(facts().content))));
    case Kind::AnimatedBitmap:
        return frame_at(web_rust_decoded_image_data_animated_default_frame(this));
    case Kind::Vector:
        // FIXME: Implement this properly once we support animated SVGs, potentially by creating a temporary internal
        //        document which has animations disabled.
        return current_frame(size);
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
    case Kind::Bitmap: {
        // NB: What asks for the image here, e.g. a cursor, rasterizes it into a bitmap of its own right away, which no
        //     recording reports the draw of, so it gets the image at its full size.
        auto frame = default_frame();
        if (!frame.has_value())
            return {};
        return Painting::ImagePaint { Painting::ImagePaint::DecodedFrame { .frame = frame.release_value(), .natural_size = { facts().natural_width, facts().natural_height } } };
    }
    case Kind::AnimatedBitmap: {
        auto const& frame = *static_cast<Gfx::DecodedImageFrame const*>(facts().content);
        return Painting::ImagePaint { Painting::ImagePaint::DecodedFrame { .frame = frame, .natural_size = frame.size() } };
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

size_t DecodedImageData::external_memory_size() const
{
    auto const& info = type_info();
    return info.external_memory_size ? info.external_memory_size(reinterpret_cast<GC::Cell const*>(this)) : 0;
}

void reset_delay_before_decoding_images_smaller_for_testing()
{
    DOM::RustFFI::rust_bitmap_images_set_delay_before_decoding_smaller_for_testing(false, 0);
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

void web_html_animated_image_start(AnimatedImageCompositorHost const& compositor_host, u64 frame_id)
{
    if (compositor_host.host)
        compositor_host.host->start_animated_image(frame_id);
}

void web_html_animated_image_stop(AnimatedImageCompositorHost const& compositor_host, u64 frame_id)
{
    if (compositor_host.host)
        compositor_host.host->stop_animated_image(frame_id);
}

void web_html_animated_image_destroy(AnimatedImageCompositorHost* compositor_host, u64 frame_id, i64 session_id, u64 image_decoder_client_generation)
{
    if (compositor_host && compositor_host->host)
        compositor_host->host->remove_animated_image(frame_id);
    delete compositor_host;
    // NB: Session ids start over with each decoder, so a replacement may have given this id to another image.
    auto& image_codec = Platform::ImageCodecPlugin::the();
    if (image_codec.client_generation() == image_decoder_client_generation)
        image_codec.stop_animation_decode(session_id);
}

GC::Ref<DecodedImageData> create_animated_bitmap_decoded_image_data(DOM::Document& document, Platform::DecodedImage& result, Gfx::DecodedImageFrame first_frame)
{
    auto session_id = result.session_id;
    u32 frame_count = result.all_durations.size();
    auto generation = Platform::ImageCodecPlugin::the().client_generation();
    AnimatedImageCompositorHost* weak_compositor_host = nullptr;
    auto& page = document.page();
    page.ensure_compositor_host();
    if (page.has_compositor_host()) {
        auto& compositor_host = page.compositor_host();
        compositor_host.add_animated_image(first_frame.id(), {
                                                                 .session_id = session_id,
                                                                 .size = first_frame.size(),
                                                                 .color_space = move(result.color_space),
                                                                 .frame_durations_in_milliseconds = move(result.all_durations),
                                                                 .loop_count = result.loop_count,
                                                                 .image_decoder_client_generation = generation,
                                                             });
        weak_compositor_host = new AnimatedImageCompositorHost { compositor_host.make_weak_ptr<Compositor::CompositorHost>() };
    }
    // NB: The compositor replaces the pixels of the first frame under its id, so what wants the default image rather than
    //     the animation, such as feImage, gets the same pixels under an id of their own.
    auto* default_frame = new Gfx::DecodedImageFrame { first_frame.with_new_id() };
    auto* animated_frame = new Gfx::DecodedImageFrame { move(first_frame) };
    return *web_rust_decoded_image_data_create_animated_bitmap(document, session_id, frame_count, result.loop_count, animated_frame, default_frame, generation, weak_compositor_host);
}

GC::Ref<DecodedImageData> create_bitmap_decoded_image_data(DOM::Document& document, Gfx::DecodedImageFrame const& frame, size_t frame_count, ByteBuffer encoded_data, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes)
{
    // NB: Nothing tells the document of an SVG image how large it draws its images, so they are decoded at full size.
    bool draws_are_reported = !document.is_decoded_svg();
    return *web_rust_decoded_image_data_create_bitmap(document, &frame, frame_count, natural_size.width(), natural_size.height(), draws_are_reported && can_decode_at_reduced_sizes, 1, draws_are_reported, &encoded_data, encoded_data.size());
}

GC::Ref<DecodedImageData> create_undecoded_bitmap_image_data(DOM::Document& document, ByteBuffer encoded_data, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes, Optional<Gfx::IntSize> ideal_size)
{
    VERIFY(!document.is_decoded_svg());
    u8 first_reduction_denominator = can_decode_at_reduced_sizes ? Gfx::reduction_denominator_covering(natural_size, ideal_size) : 1;
    return *web_rust_decoded_image_data_create_bitmap(document, nullptr, 1, natural_size.width(), natural_size.height(), can_decode_at_reduced_sizes, first_reduction_denominator, true, &encoded_data, encoded_data.size());
}

}

using Web::HTML::DecodedImageData;

// Wraps what the decoder made of the encoded data at the given reduction into a frame, unless it is not of the size that
// reduction gives.
static Gfx::DecodedImageFrame* frame_decoded_at(Gfx::IntSize natural_size, u8 reduction_denominator, Gfx::Bitmap const& bitmap, Gfx::ColorSpace color_space, Optional<Gfx::GainMap> gain_map, Optional<u64> id_to_keep)
{
    // NB: The decoder parses untrusted data, so a bitmap of another size than the one asked for is not trusted.
    auto expected_size = Gfx::reduced_size(natural_size, reduction_denominator);
    if (bitmap.size() != expected_size) {
        dbgln("DecodedImageData: Frame decoded at 1/{} of its size has size {}, expected {}", reduction_denominator, bitmap.size(), expected_size);
        return nullptr;
    }
    auto frame = id_to_keep.has_value()
        ? Gfx::DecodedImageFrame::create_with_id(*id_to_keep, bitmap, move(color_space), move(gain_map))
        : Gfx::DecodedImageFrame::create(bitmap, move(color_space), move(gain_map));
    if (frame.is_error()) {
        dbgln("DecodedImageData: Could not hold frame decoded at 1/{} of its size: {}", reduction_denominator, frame.error());
        return nullptr;
    }
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

static Optional<Gfx::IntSize> ideal_size_for_reduction(Gfx::IntSize natural_size, u8 reduction_denominator)
{
    if (reduction_denominator == 1)
        return {};
    return Gfx::reduced_size(natural_size, reduction_denominator);
}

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

void* web_html_bitmap_image_take_encoded_data(void* encoded_data, size_t* capacity)
{
    auto* taken = new ByteBuffer(move(*static_cast<ByteBuffer*>(encoded_data)));
    // NB: The encoded data is kept for as long as the image, so it should not keep the room it was received into.
    //     Keeping that room is better than failing to create the image, though.
    if (taken->capacity() > taken->size()) {
        if (auto copy = ByteBuffer::copy(taken->bytes()); !copy.is_error())
            *taken = copy.release_value();
    }
    *capacity = taken->capacity();
    return taken;
}

void web_html_bitmap_image_destroy_encoded_data(void* encoded_data)
{
    delete static_cast<ByteBuffer*>(encoded_data);
}

void* web_html_bitmap_image_decode_synchronously(void const* encoded_data, i32 natural_width, i32 natural_height, u8 reduction_denominator, bool keeps_id, u64 id)
{
    Gfx::IntSize natural_size { natural_width, natural_height };
    auto decoded = Web::Platform::ImageCodecPlugin::the().decode_first_frame_synchronously(*static_cast<ByteBuffer const*>(encoded_data), ideal_size_for_reduction(natural_size, reduction_denominator));
    if (decoded.is_error()) {
        dbgln("DecodedImageData: Could not decode frame at 1/{} of its size: {}", reduction_denominator, decoded.error());
        return nullptr;
    }
    return frame_decoded_at(natural_size, reduction_denominator, *decoded.value().bitmap, move(decoded.value().color_space), move(decoded.value().gain_map), keeps_id ? Optional<u64> { id } : Optional<u64> {});
}

void web_html_bitmap_image_decode(void const* image, void const* encoded_data, i32 natural_width, i32 natural_height, u8 reduction_denominator, bool keeps_id, u64 id, void* cell, void (*steps)(void*))
{
    Gfx::IntSize natural_size { natural_width, natural_height };
    auto run_steps = [cell = GC::Root<GC::Cell>(static_cast<GC::Cell*>(cell)), steps] {
        if (steps)
            steps(cell.ptr());
    };
    auto const* weak_image = static_cast<BitmapImage const*>(image);
    // NB: The decode hands the weak reference to the image back exactly once, however it ends.
    (void)Web::Platform::ImageCodecPlugin::the().decode_image(
        *static_cast<ByteBuffer const*>(encoded_data), ideal_size_for_reduction(natural_size, reduction_denominator),
        [weak_image, natural_size, reduction_denominator, keeps_id, id, run_steps](Web::Platform::DecodedImage& result) -> ErrorOr<void> {
            // NB: A still image has no animation to decode, but the decoder parses untrusted data, so a session it
            //     opened anyway is closed whether or not the image is still there.
            if (result.session_id != 0)
                Web::Platform::ImageCodecPlugin::the().stop_animation_decode(result.session_id);
            Gfx::DecodedImageFrame* frame = nullptr;
            if (result.session_id == 0 && result.frames.size() == 1)
                frame = frame_decoded_at(natural_size, reduction_denominator, *result.frames.first().bitmap, move(result.color_space), move(result.gain_map), keeps_id ? Optional<u64> { id } : Optional<u64> {});
            rust_bitmap_image_did_decode(weak_image, reduction_denominator, frame);
            run_steps();
            return {};
        },
        [weak_image, reduction_denominator, run_steps](Error& error) {
            dbgln("DecodedImageData: Could not decode frame at 1/{} of its size: {}", reduction_denominator, error);
            rust_bitmap_image_did_decode(weak_image, reduction_denominator, nullptr);
            run_steps();
        });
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
void* web_html_decoded_image_data_frame(void* image_data, i32 width, i32 height)
{
    auto frame = static_cast<HTML::DecodedImageData const*>(image_data)->default_frame({ width, height });
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

}
