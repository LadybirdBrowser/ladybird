/*
 * Copyright (c) 2023-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGC/Cell.h>
#include <LibGC/CellTypeInfo.h>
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

    bool has_clients() const { return facts().has_clients; }
    // The memory that the image data owns outside the heap.
    size_t external_memory_size() const;
    // The id by which display lists name the image where the compositor decodes it, or 0.
    u64 still_image_id() const;

    // What only an SVG image has: its document, which renders it, the root element of that document, and what tells its
    // renderings apart.
    SVG::SVGSVGElement& svg_root_element() const;
    DOM::Document& svg_document() const;
    u64 vector_content_identity() const { return facts().vector_content_identity; }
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

// The image data an element shows in its image box, or none, and the natural size it shows it at, which the current
// pixel density of the current request of an img element corrects. None for an element that shows no image there.
struct ShownImage {
    // The frame to draw the image with at `size`, or at its natural size, if it has one, without a size.
    Optional<Gfx::DecodedImageFrame> current_frame(Optional<Gfx::IntSize> size = {}) const;
    Optional<Gfx::DecodedImageFrame> default_frame(Optional<Gfx::IntSize> size = {}) const;

    GC::Ptr<DecodedImageData> data;
    CSS::SizeWithAspectRatio natural_size;
};
WEB_API Optional<ShownImage> shown_image_of(DOM::Element const&);
// The image an image box shows: that of the generated content it owns once it is handed it, else its element's, which
// a box that owns an image it has yet to be handed may not have.
WEB_API Optional<ShownImage> shown_image_of_box(Layout::Node const&);
// Only the image data, whose natural size can take a style update of the document of an SVG image to find.
WEB_API GC::Ptr<DecodedImageData> shown_image_data_of(DOM::Element const&);

// Registers an element as a client of the image data it shows, which it remembers in `registered`, and unregisters it
// from what it remembers there. Defined in Bindings/Rust/src/html/decoded_image_data.rs.
extern "C" void web_rust_image_client_register(DOM::Element const*, size_t* registered, DecodedImageData*);
extern "C" void web_rust_image_client_unregister(DOM::Element const*, size_t* registered);

// https://w3c.github.io/paint-timing/#process-an-image-that-finished-loading
// The request's natural size is that of the image data where that is not null, or else the one given. Defined in
// Bindings/Rust/src/paint_timing/paint_timing.rs.
extern "C" void web_rust_paint_timing_process_an_image_that_finished_loading(DOM::Element const&, FlatPtr url, DecodedImageData const*, bool has_natural_size, double natural_width, double natural_height);

// Makes the image data of the first of frame_count frames that the decoder gave. With the encoded data the image was
// decoded from, the decoded frame may be discarded while it is not in use and decoded again when it is needed. The frame
// of an image that can be decoded at reduced sizes may be smaller than the image's natural size, and is then decoded
// again at its full size when that is needed.
GC::Ref<DecodedImageData> create_bitmap_decoded_image_data(DOM::Document&, Gfx::DecodedImageFrame const&, size_t frame_count, Core::AnonymousBuffer const& encoded_data, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes);
// Makes the image data of a still image from what its header says. The compositor decodes it once a display list draws it,
// at the size its draws need, or, at the smallest size that still covers ideal_size, once script asks for that. It is
// decoded in this process once its pixels are read.
GC::Ref<DecodedImageData> create_undecoded_bitmap_image_data(DOM::Document&, Core::AnonymousBuffer const& encoded_data, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes, Optional<Gfx::IntSize> ideal_size);
// Makes the image data of a multi-frame image, which the compositor moves through by itself, having its frames decoded from
// the encoded data.
GC::Ref<DecodedImageData> create_animated_bitmap_decoded_image_data(DOM::Document&, Platform::DecodedImage&, Gfx::DecodedImageFrame const& first_frame, Core::AnonymousBuffer const& encoded_data);

}
