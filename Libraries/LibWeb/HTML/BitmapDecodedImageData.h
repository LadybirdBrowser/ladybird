/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/IntrusiveList.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibGC/CellAllocator.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Forward.h>
#include <LibWeb/HTML/DecodedImageData.h>

namespace Web::Platform {

struct DecodedImage;

}

namespace Web::HTML {

class BitmapDecodedImageData final : public DecodedImageData {
    GC_CELL(BitmapDecodedImageData, DecodedImageData);
    GC_DECLARE_ALLOCATOR(BitmapDecodedImageData);

public:
    struct Frame {
        Gfx::DecodedImageFrame frame;
        int duration { 0 };
    };

    // With the encoded data the image was decoded from, the decoded frame may be discarded while it is not in use and
    // decoded again when it is needed. The frame of an image that can be decoded at reduced sizes may be smaller than
    // the image's natural size, and is then decoded again at its full size when that is needed.
    static ErrorOr<GC::Ref<BitmapDecodedImageData>> create(Vector<Frame>&&, size_t loop_count, bool animated, ByteBuffer encoded_data = {}, Gfx::IntSize natural_size = {}, bool can_decode_at_reduced_sizes = false);
    virtual ~BitmapDecodedImageData() override;

    // The frame at the image's full size, for whatever reads the image's own pixels, e.g. a canvas it is drawn into, or
    // none if the image cannot be had at that size.
    virtual Optional<Gfx::DecodedImageFrame> default_frame(Gfx::IntSize = {}) const override;
    // The frame to show the image with, which may be smaller than the image.
    virtual Optional<Gfx::DecodedImageFrame> current_frame(Gfx::IntSize = {}) const override;

    virtual Optional<CSSPixels> intrinsic_width() const override;
    virtual Optional<CSSPixels> intrinsic_height() const override;
    virtual Optional<CSSPixelFraction> intrinsic_aspect_ratio() const override;

    virtual Optional<Gfx::Color> color_if_single_pixel_bitmap() const override;

    virtual Optional<Painting::ImagePaint> image_paint(Painting::ImagePaintRequest const&) const override;

    // For tests: discards the frame of every image that can be decoded again, in use or not.
    static size_t discard_all_discardable_frames();

    struct ImageDrawScale {
        u64 image_id { 0 };
        // How many device pixels the largest draw of the image spreads each of the image's own pixels over, infinite
        // where a draw needs the image at its full size.
        float device_pixels_per_image_pixel { 0 };
    };
    // Decodes the images that are drawn at another size than their frames hold pixels for again, at the size their
    // draws need, where the device pixels the draws are in are shown at device_pixel_scale times their size.
    static void decode_images_at_sizes_drawn(ReadonlySpan<ImageDrawScale>, double device_pixel_scale);
    // Whether an image is being decoded at another size than its frame has.
    static bool has_decodes_at_other_sizes_in_flight();
    // For tests: how long an image is drawn smaller than its frame before it is decoded smaller, where zero decodes it
    // smaller right away, or the default.
    static WEB_API void set_delay_before_decoding_smaller_for_testing(Optional<AK::Duration>);

private:
    BitmapDecodedImageData(Gfx::DecodedImageFrame&& frame, ByteBuffer encoded_data, Gfx::IntSize natural_size, u8 reduction_denominator, bool can_decode_at_reduced_sizes);

    virtual void finalize() override;

    virtual size_t external_memory_size() const override;

    bool can_be_decoded_at_other_sizes() const { return m_can_decode_at_reduced_sizes && !m_encoded_data.is_empty(); }

    Optional<Gfx::DecodedImageFrame> ensure_frame() const;
    void did_decode_frame() const;
    void discard_frame() const;
    void leave_discardable_frames() const;
    Optional<Gfx::IntSize> ideal_size_for_reduction(u8 reduction_denominator) const;
    // Wraps what the decoder made of the encoded data at the given reduction into a frame, unless it is not of the size
    // that reduction gives.
    Optional<Gfx::DecodedImageFrame> frame_decoded_at(u8 reduction_denominator, Gfx::Bitmap const&, Gfx::ColorSpace, Optional<Gfx::GainMap>, Optional<u64> id_to_keep = {}) const;
    Optional<Gfx::DecodedImageFrame> decode_frame_synchronously_at(u8 reduction_denominator, Optional<u64> id_to_keep = {}) const;
    void replace_frame(Gfx::DecodedImageFrame&&, u8 reduction_denominator) const;
    void was_drawn_at(float device_pixels_per_image_pixel) const;
    void decode_at_wanted_size() const;
    void did_decode_at_other_size(u8 reduction_denominator, Platform::DecodedImage*) const;
    void did_fail_to_decode_again() const;
    void give_up_decoding_again() const;
    bool is_waiting_after_failed_decode() const;

    enum class DecodeAgainTimerPurpose : u8 {
        None,
        BackOffAfterFailedDecode,
        WaitBeforeDecodingSmaller,
    };
    void start_decode_again_timer(DecodeAgainTimerPurpose, AK::Duration delay) const;
    void stop_decode_again_timer() const;

    static void discard_idle_frames();
    static void schedule_discard_of_idle_frames(AK::Duration delay);

    mutable Optional<Gfx::DecodedImageFrame> m_frame;
    Gfx::IntSize m_natural_size;
    // The frame is the image decoded at 1/m_reduction_denominator of its natural size.
    mutable u8 m_reduction_denominator { 1 };
    // The reduction the image's draws and reads last wanted, which it is decoded at while that is not the frame's.
    mutable u8 m_wanted_reduction_denominator { 1 };
    bool m_can_decode_at_reduced_sizes { false };
    mutable bool m_is_decoding_at_other_size { false };
    mutable ByteBuffer m_encoded_data;
    mutable u64 m_frame_id { 0 };
    // The id that the frames of an image that can be decoded at other sizes carry, by which a recording reports how
    // large it draws the image.
    u64 m_image_id { 0 };
    mutable MonotonicTime m_last_used { MonotonicTime::now_coarse() };
    mutable u8 m_failed_attempts_to_decode_again { 0 };
    // Holds a decode off: after one failed, and while an image drawn smaller than its frame waits to be decoded smaller.
    mutable RefPtr<Core::Timer> m_decode_again_timer;
    mutable DecodeAgainTimerPurpose m_decode_again_timer_purpose { DecodeAgainTimerPurpose::None };
    mutable IntrusiveListNode<BitmapDecodedImageData> m_discardable_frame_list_node;

public:
    using DiscardableFrameList = IntrusiveList<&BitmapDecodedImageData::m_discardable_frame_list_node>;
};

}
