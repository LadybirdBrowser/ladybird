/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGC/Cell.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/SVG/AttributeParsing.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Layout {

// The image a box shows. A provider that registers with its image data passes the changes it hears of on to the
// element that shows the image.
class ImageProvider : public HTML::DecodedImageData::Client {
public:
    virtual ~ImageProvider() { }

    bool is_image_available() const { return decoded_image_data() != nullptr; }

    // Whether image data is expected to become available later, e.g. a fetch is still in progress
    // or a lazy load is deferred.
    virtual bool is_image_pending() const { return false; }

    // https://html.spec.whatwg.org/multipage/rendering.html#images-3
    // The alt text fallback is only for images that are known not to render (they failed, or there
    // is nothing to load); while an image is still expected to arrive, the element renders as
    // blank space, matching other engines.
    bool renders_as_alt_text() const { return !is_image_available() && !is_image_pending(); }

    virtual Optional<CSSPixels> intrinsic_width() const;
    virtual Optional<CSSPixels> intrinsic_height() const;
    Optional<CSSPixelSize> intrinsic_size() const;
    virtual Optional<CSSPixelFraction> intrinsic_aspect_ratio() const;

    // How the image is fitted into the rectangle it's drawn in, which only an SVG image element lets authors change.
    virtual SVG::PreserveAspectRatio preserve_aspect_ratio() const { return {}; }

    Optional<Gfx::DecodedImageFrame> current_image_frame(Optional<Gfx::IntSize> size = {}) const;
    Optional<Gfx::DecodedImageFrame> default_image_frame(Optional<Gfx::IntSize> size = {}) const;

    virtual void layout_node_was_detached() const { }

    // ^HTML::DecodedImageData::Client
    virtual void decoded_image_data_did_update() override;
    virtual bool decoded_image_data_may_be_rendered() const override;

private:
    // The element whose box shows the image, or none for a provider that does not register with its image data.
    virtual DOM::Element const* element_showing_image() const = 0;
};

}
