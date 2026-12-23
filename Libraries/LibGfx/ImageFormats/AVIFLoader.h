/*
 * Copyright (c) 2023, Nico Weber <thakis@chromium.org>
 * Copyright (c) 2024, doctortheemh <doctortheemh@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/ImageFormats/ImageDecoder.h>

namespace Gfx {

class AVIFLoadingContext;

class AVIFImageDecoderPlugin final : public ImageDecoderPlugin {
public:
    static bool sniff(ReadonlyBytes);
    static ErrorOr<NonnullOwnPtr<ImageDecoderPlugin>> create(ReadonlyBytes);

    virtual ~AVIFImageDecoderPlugin() override;

    virtual IntSize size() override;

    virtual bool is_animated() override;
    virtual size_t loop_count() override;
    virtual size_t frame_count() override;
    virtual size_t first_animated_frame_index() override;
    virtual ErrorOr<ImageFrameDescriptor> frame(size_t index, Optional<IntSize> ideal_size = {}) override;
    virtual bool header_tells_still_image() override;
    virtual int frame_duration(size_t index) override;
    virtual ErrorOr<Optional<Media::CodingIndependentCodePoints>> cicp() override;
    virtual ErrorOr<Optional<ReadonlyBytes>> icc_data() override;

private:
    AVIFImageDecoderPlugin(ReadonlyBytes, OwnPtr<AVIFLoadingContext>);

    OwnPtr<AVIFLoadingContext> m_context;
};

}
