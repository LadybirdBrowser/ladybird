/*
 * Copyright (c) 2023-2024, Lucas Chollet <lucas.chollet@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/ImageFormats/ImageDecoder.h>

namespace Gfx {

class JPEGXLLoadingContext;

class JPEGXLImageDecoderPlugin : public ImageDecoderPlugin {
public:
    static bool sniff(ReadonlyBytes);
    static ErrorOr<NonnullOwnPtr<ImageDecoderPlugin>> create(ReadonlyBytes);

    virtual ~JPEGXLImageDecoderPlugin() override;

    virtual IntSize size() override;
    virtual bool is_animated() override;
    virtual size_t loop_count() override;
    virtual size_t frame_count() override;
    virtual ErrorOr<Optional<Media::CodingIndependentCodePoints>> cicp() override;
    virtual float maximum_content_light_level() const override;
    virtual ErrorOr<Optional<ReadonlyBytes>> icc_data() override;

    virtual ErrorOr<ImageFrameDescriptor> frame(size_t index, Optional<IntSize> ideal_size = {}) override;
    virtual int frame_duration(size_t index) override;

private:
    JPEGXLImageDecoderPlugin(OwnPtr<JPEGXLLoadingContext>);

    OwnPtr<JPEGXLLoadingContext> m_context;
};

}
