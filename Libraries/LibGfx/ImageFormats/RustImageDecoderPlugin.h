/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibImageDecoders/RustFFI.h>

namespace Gfx {

// An image that one of the decoders in Libraries/LibImageDecoders/Rust decodes.
class RustImageDecoderPlugin final : public ImageDecoderPlugin {
public:
    // Gives no plugin for an image of a format that none of them takes.
    static ErrorOr<OwnPtr<ImageDecoderPlugin>> try_create(ReadonlyBytes);

    virtual ~RustImageDecoderPlugin() override;

    virtual IntSize size() override { return { m_description.size.width, m_description.size.height }; }
    virtual ErrorOr<ImageFrameDescriptor> frame(size_t index, Optional<IntSize> ideal_size = {}) override;
    virtual bool can_decode_at_reduced_sizes() override { return m_description.can_decode_at_reduced_sizes; }
    virtual bool header_tells_still_image() override { return m_description.header_tells_still_image; }
    virtual ErrorOr<Optional<GainMap>> gain_map() override;
    virtual ErrorOr<Optional<ReadonlyBytes>> icc_data() override;

private:
    RustImageDecoderPlugin(ImageDecoders::FFI::OpenImage& image, ImageDecoders::FFI::ImageDescription description)
        : m_image(image)
        , m_description(description)
    {
    }

    ImageDecoders::FFI::OpenImage& m_image;
    ImageDecoders::FFI::ImageDescription m_description;
    // What the last frame was decoded for, which its gain map goes along with.
    Optional<ImageDecoders::FFI::IntSize> m_ideal_size;
};

}
