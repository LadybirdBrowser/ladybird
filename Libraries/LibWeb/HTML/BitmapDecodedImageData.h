/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Time.h>
#include <LibGC/CellAllocator.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/HTML/DecodedImageData.h>

namespace Web::DOM::RustFFI {

struct BitmapImage;

}

namespace Web::HTML {

// The cell of a raster image whose frame the main thread keeps. When its frame is discarded and decoded again, and at
// which size, is up to its BitmapImage in Rust (Libraries/LibWeb/Rust/src/html/bitmap_image.rs).
class BitmapDecodedImageData final : public DecodedImageData {
    GC_CELL(BitmapDecodedImageData, DecodedImageData);
    GC_DECLARE_ALLOCATOR(BitmapDecodedImageData);

public:
    // Makes the image data of the first of frame_count frames that the decoder gave. With the encoded data the image was
    // decoded from, the decoded frame may be discarded while it is not in use and decoded again when it is needed. The
    // frame of an image that can be decoded at reduced sizes may be smaller than the image's natural size, and is then
    // decoded again at its full size when that is needed.
    static GC::Ref<BitmapDecodedImageData> create(Gfx::DecodedImageFrame const&, size_t frame_count, ByteBuffer encoded_data = {}, Gfx::IntSize natural_size = {}, bool can_decode_at_reduced_sizes = false);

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
    // Whether an image is being decoded at another size than its frame has.
    static bool has_decodes_at_other_sizes_in_flight();
    // For tests: how long an image is drawn smaller than its frame before it is decoded smaller, where zero decodes it
    // smaller right away, or the default.
    static WEB_API void set_delay_before_decoding_smaller_for_testing(Optional<AK::Duration>);

    DOM::RustFFI::BitmapImage const& image() const { return *m_image; }

private:
    BitmapDecodedImageData() = default;

    virtual void finalize() override;
    virtual size_t external_memory_size() const override;

    DOM::RustFFI::BitmapImage const* m_image { nullptr };
    Gfx::IntSize m_natural_size;
};

}
