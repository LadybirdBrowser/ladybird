/*
 * Copyright (c) 2023-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGC/Cell.h>
#include <LibGC/CellTypeInfo.h>
#include <LibGC/Weak.h>
#include <LibGfx/Color.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Painting/ImagePaint.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/CSS/SizeWithAspectRatio.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Platform {

struct DecodedImage;

}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/images.html#img-req-data
// The decoded image data is kept in Bindings/Rust/src/html/decoded_image_data.rs, which C++ reads the facts of without a
// call, see Rust/src/html/decoded_image.rs.
class DecodedImageData final : public GC::ForeignCell {
public:
    class Client {
    public:
        virtual GC::Ptr<DecodedImageData> decoded_image_data() const = 0;
        virtual void decoded_image_data_did_update() = 0;
        // Whether the client may paint the image data, so that its pixels may be needed for the next paint.
        virtual bool decoded_image_data_may_be_rendered() const { return true; }

    protected:
        void register_with_decoded_image_data_if_needed();
        void unregister_with_decoded_image_data_if_needed();

    private:
        GC::Weak<DecodedImageData> m_registered_image_data;
    };

    using Kind = DOM::RustFFI::DecodedImageKind;

    Kind kind() const { return facts().kind; }
    bool is_vector() const { return kind() == Kind::Vector; }

    [[nodiscard]] bool is_cors_cross_origin() const { return facts().is_cors_cross_origin; }
    void set_is_cors_cross_origin(bool);

    Optional<Painting::ImagePaint> image_paint(Painting::ImagePaintRequest const&) const;

    Optional<Gfx::DecodedImageFrame> default_frame(Gfx::IntSize = {}) const;
    Optional<Gfx::DecodedImageFrame> current_frame(Gfx::IntSize = {}) const;
    Optional<Gfx::DecodedImageFrame> vector_frame(Gfx::IntSize, CSS::PreferredColorScheme) const;

    void restart_animation();

    // The intrinsic width, height and aspect ratio of the image.
    CSS::SizeWithAspectRatio natural_size() const;

    // Only bitmap-backed data answers this, so asking never rasterizes an SVG image.
    Optional<Gfx::Color> color_if_single_pixel_bitmap() const;

    bool has_clients() const { return facts().has_clients; }
    // The memory that the image data owns outside the heap.
    size_t external_memory_size() const;

    // What only an SVG image has: its document, which renders it, the root element of that document, and what tells its
    // renderings apart.
    SVG::SVGSVGElement& svg_root_element() const;
    DOM::Document& svg_document() const;
    u64 vector_content_identity() const { return facts().vector_content_identity; }
    bool has_active_view_box() const;
    // Has the image's document keep a rendering of the image for `key`, laid out at the key's CSS size and recorded at
    // css × raster_scale resolution, and answers the document's host, which keeps it, or none where the image has
    // nothing to show. Where it classifies for force dark, the host also learns how force dark treats the rendering.
    enum class ClassifiesForForceDark : u8 {
        No,
        Yes,
    };
    Layout::RustFFI::DocumentHost const* render_at_scale(Painting::VectorImageKey const&, ClassifiesForForceDark = ClassifiesForForceDark::No) const;
    // Tells the image that its document asked for a frame, so that what it rendered is out of date.
    void did_request_frame();

private:
    DOM::RustFFI::DecodedImageDataFacts const& facts() const { return *reinterpret_cast<DOM::RustFFI::DecodedImageDataFacts const*>(reinterpret_cast<u8 const*>(this) + DOM::RustFFI::DECODED_IMAGE_DATA_FACTS_OFFSET); }
};

// Makes the image data of the first of frame_count frames that the decoder gave. With the encoded data the image was
// decoded from, the decoded frame may be discarded while it is not in use and decoded again when it is needed. The frame
// of an image that can be decoded at reduced sizes may be smaller than the image's natural size, and is then decoded
// again at its full size when that is needed.
GC::Ref<DecodedImageData> create_bitmap_decoded_image_data(DOM::Document&, Gfx::DecodedImageFrame const&, size_t frame_count, ByteBuffer encoded_data, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes);
// Makes the image data of a multi-frame image that the decoder streams, which the compositor of the document's page moves
// through by itself under the id of the first frame.
GC::Ref<DecodedImageData> create_animated_bitmap_decoded_image_data(DOM::Document&, Platform::DecodedImage&, Gfx::DecodedImageFrame first_frame);

// Has bitmap images wait as long before they decode themselves at a smaller size as they do outside of tests.
WEB_API void reset_delay_before_decoding_images_smaller_for_testing();

}
