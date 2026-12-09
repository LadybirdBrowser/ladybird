/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibGC/WeakInlines.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/BitmapDecodedImageData.h>
#include <LibWeb/Painting/ImagePaint.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(BitmapDecodedImageData);

GC::Ref<BitmapDecodedImageData> BitmapDecodedImageData::create(Gfx::DecodedImageFrame const& frame, size_t frame_count, ByteBuffer encoded_data, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes)
{
    auto data = GC::Heap::the().allocate<BitmapDecodedImageData>();
    auto created = DOM::RustFFI::rust_bitmap_image_create(data.ptr(), &frame, frame_count, natural_size.width(), natural_size.height(), can_decode_at_reduced_sizes, &encoded_data, encoded_data.size());
    data->m_image = created.image;
    data->m_natural_size = { created.natural_width, created.natural_height };
    return data;
}

void BitmapDecodedImageData::finalize()
{
    Base::finalize();
    DOM::RustFFI::rust_bitmap_image_finalize(exchange(m_image, nullptr));
}

size_t BitmapDecodedImageData::external_memory_size() const
{
    if (!m_image)
        return 0;
    return DOM::RustFFI::rust_bitmap_image_external_memory_size(m_image);
}

static Optional<Gfx::DecodedImageFrame> frame_at(void const* frame)
{
    if (!frame)
        return {};
    return *static_cast<Gfx::DecodedImageFrame const*>(frame);
}

Optional<Gfx::DecodedImageFrame> BitmapDecodedImageData::current_frame(Gfx::IntSize) const
{
    return frame_at(DOM::RustFFI::rust_bitmap_image_current_frame(m_image));
}

Optional<Gfx::DecodedImageFrame> BitmapDecodedImageData::default_frame(Gfx::IntSize) const
{
    return frame_at(DOM::RustFFI::rust_bitmap_image_default_frame(m_image));
}

Optional<CSSPixels> BitmapDecodedImageData::intrinsic_width() const
{
    return m_natural_size.width();
}

Optional<CSSPixels> BitmapDecodedImageData::intrinsic_height() const
{
    return m_natural_size.height();
}

Optional<CSSPixelFraction> BitmapDecodedImageData::intrinsic_aspect_ratio() const
{
    return CSSPixels(m_natural_size.width()) / CSSPixels(m_natural_size.height());
}

Optional<Gfx::Color> BitmapDecodedImageData::color_if_single_pixel_bitmap() const
{
    u32 color = 0;
    if (!DOM::RustFFI::rust_bitmap_image_color_if_single_pixel(m_image, &color))
        return {};
    return Gfx::Color::from_bgra(color);
}

Optional<Painting::ImagePaint> BitmapDecodedImageData::image_paint(Painting::ImagePaintRequest const&) const
{
    // NB: What asks for the image here, e.g. a cursor, rasterizes it into a bitmap of its own right away, which no
    //     recording reports the draw of, so it gets the image at its full size.
    auto frame = default_frame();
    if (!frame.has_value())
        return {};
    return Painting::ImagePaint { Painting::ImagePaint::DecodedFrame { .frame = frame.release_value(), .natural_size = m_natural_size } };
}

size_t BitmapDecodedImageData::discard_all_discardable_frames()
{
    return DOM::RustFFI::rust_bitmap_images_discard_all_discardable_frames();
}

bool BitmapDecodedImageData::has_decodes_at_other_sizes_in_flight()
{
    return DOM::RustFFI::rust_bitmap_images_have_decodes_at_other_sizes_in_flight();
}

void BitmapDecodedImageData::set_delay_before_decoding_smaller_for_testing(Optional<AK::Duration> delay)
{
    DOM::RustFFI::rust_bitmap_images_set_delay_before_decoding_smaller_for_testing(delay.has_value(), delay.has_value() ? delay->to_milliseconds() : 0);
}

}

using Web::HTML::BitmapDecodedImageData;

// Wraps what the decoder made of the encoded data at the given reduction into a frame, unless it is not of the size that
// reduction gives.
static Gfx::DecodedImageFrame* frame_decoded_at(Gfx::IntSize natural_size, u8 reduction_denominator, Gfx::Bitmap const& bitmap, Gfx::ColorSpace color_space, Optional<Gfx::GainMap> gain_map, u64 image_id, Optional<u64> id_to_keep)
{
    // NB: The decoder parses untrusted data, so a bitmap of another size than the one asked for is not trusted.
    auto expected_size = Gfx::reduced_size(natural_size, reduction_denominator);
    if (bitmap.size() != expected_size) {
        dbgln("BitmapDecodedImageData: Frame decoded at 1/{} of its size has size {}, expected {}", reduction_denominator, bitmap.size(), expected_size);
        return nullptr;
    }
    auto frame = id_to_keep.has_value()
        ? Gfx::DecodedImageFrame::create_with_id(*id_to_keep, bitmap, move(color_space), move(gain_map))
        : Gfx::DecodedImageFrame::create(bitmap, move(color_space), move(gain_map));
    if (frame.is_error()) {
        dbgln("BitmapDecodedImageData: Could not hold frame decoded at 1/{} of its size: {}", reduction_denominator, frame.error());
        return nullptr;
    }
    frame.value().set_natural_size(natural_size);
    frame.value().set_image_id(image_id);
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

static Optional<Gfx::IntSize> ideal_size_for_reduction(Gfx::IntSize natural_size, u8 reduction_denominator)
{
    if (reduction_denominator == 1)
        return {};
    return Gfx::reduced_size(natural_size, reduction_denominator);
}

namespace Web::DOM::RustFFI {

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

void web_html_bitmap_image_identify_frame(void const* frame, i32 natural_width, i32 natural_height, u64 image_id)
{
    // NB: The natural size and the image id are those of the identity that the copies of the frame share.
    auto& identified = const_cast<Gfx::DecodedImageFrame&>(*static_cast<Gfx::DecodedImageFrame const*>(frame));
    identified.set_natural_size({ natural_width, natural_height });
    identified.set_image_id(image_id);
}

void* web_html_bitmap_image_decode_synchronously(void const* encoded_data, i32 natural_width, i32 natural_height, u8 reduction_denominator, u64 image_id, bool keeps_id, u64 id)
{
    Gfx::IntSize natural_size { natural_width, natural_height };
    auto decoded = Web::Platform::ImageCodecPlugin::the().decode_first_frame_synchronously(*static_cast<ByteBuffer const*>(encoded_data), ideal_size_for_reduction(natural_size, reduction_denominator));
    if (decoded.is_error()) {
        dbgln("BitmapDecodedImageData: Could not decode frame at 1/{} of its size: {}", reduction_denominator, decoded.error());
        return nullptr;
    }
    return frame_decoded_at(natural_size, reduction_denominator, *decoded.value().bitmap, move(decoded.value().color_space), move(decoded.value().gain_map), image_id, keeps_id ? Optional<u64> { id } : Optional<u64> {});
}

void web_html_bitmap_image_decode_at_other_size(void* cell, void const* encoded_data, i32 natural_width, i32 natural_height, u8 reduction_denominator, u64 image_id)
{
    Gfx::IntSize natural_size { natural_width, natural_height };
    auto weak_cell = GC::Weak { *static_cast<BitmapDecodedImageData*>(cell) };
    auto image_of = [](GC::Weak<BitmapDecodedImageData> const& weak_cell) -> BitmapImage const* {
        auto cell = weak_cell.ptr();
        return cell ? &cell->image() : nullptr;
    };
    (void)Web::Platform::ImageCodecPlugin::the().decode_image(
        *static_cast<ByteBuffer const*>(encoded_data), ideal_size_for_reduction(natural_size, reduction_denominator),
        [weak_cell, image_of, natural_size, reduction_denominator, image_id](Web::Platform::DecodedImage& result) -> ErrorOr<void> {
            // NB: A still image has no animation to decode, but the decoder parses untrusted data, so a session it
            //     opened anyway is closed whether or not the image is still there.
            if (result.session_id != 0)
                Web::Platform::ImageCodecPlugin::the().stop_animation_decode(result.session_id);
            Gfx::DecodedImageFrame* frame = nullptr;
            if (result.session_id == 0 && result.frames.size() == 1)
                frame = frame_decoded_at(natural_size, reduction_denominator, *result.frames.first().bitmap, move(result.color_space), move(result.gain_map), image_id, {});
            rust_bitmap_image_did_decode_at_other_size(image_of(weak_cell), reduction_denominator, frame);
            return {};
        },
        [weak_cell, image_of, reduction_denominator](Error& error) {
            dbgln("BitmapDecodedImageData: Could not decode frame at 1/{} of its size: {}", reduction_denominator, error);
            rust_bitmap_image_did_decode_at_other_size(image_of(weak_cell), reduction_denominator, nullptr);
        });
}

void web_html_bitmap_image_notify_clients(void* cell, bool later)
{
    auto& data = *static_cast<BitmapDecodedImageData*>(cell);
    if (!later) {
        data.notify_clients_did_update();
        return;
    }
    Core::deferred_invoke(GC::weak_callback(data, [](auto& self) {
        self.notify_clients_did_update();
    }));
}

bool web_html_bitmap_image_has_clients_that_may_render(void* cell)
{
    return static_cast<BitmapDecodedImageData const*>(cell)->has_clients_that_may_render();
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
