/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/GenericLexer.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Subsampling.h>

namespace Media::Codecs {

class VP9 {
public:
    // The chroma subsampling field of a codecs parameter or a configuration record, which also says where 4:2:0 chroma
    // is sited.
    enum class ChromaSubsampling : u8 {
        Vertical420 = 0,
        Colocated420 = 1,
        Subsampled422 = 2,
        NotSubsampled444 = 3,
    };
    static MEDIACODECS_API Subsampling subsampling_of(ChromaSubsampling);
    // 4:4:0 has no value in the field.
    static MEDIACODECS_API Optional<ChromaSubsampling> chroma_subsampling_of(Subsampling);

    struct ColorParameters {
        Subsampling subsampling { Subsampling::yuv420() };
        CodingIndependentCodePoints cicp {
            ColorPrimaries::BT709,
            TransferCharacteristics::BT709,
            MatrixCoefficients::BT709,
            VideoFullRangeFlag::Studio,
        };

        bool operator==(ColorParameters const&) const = default;
    };

    struct Parameters {
        u8 profile { 0 };
        // The bitstream has no level, so only a configuration record or a codecs parameter gives one.
        Optional<u8> level;
        u8 bit_depth { 0 };
        ColorParameters color_parameters;

        bool operator==(Parameters const&) const = default;
    };

    // What a frame's own header says about its format, which is authoritative over the configuration record and
    // may change from one frame to the next.
    struct FrameHeader {
        u8 profile { 0 };
        u8 bit_depth { 8 };
        Gfx::IntSize size;
        ColorParameters color_parameters;

        Parameters parameters() const { return { .profile = profile, .level = {}, .bit_depth = bit_depth, .color_parameters = color_parameters }; }

        bool operator==(FrameHeader const&) const = default;
    };

    static Optional<Parameters> parse_codec_parameters(GenericLexer&);
    static MEDIACODECS_API Optional<Parameters> parse_configuration_record(ReadonlyBytes);
    // The record of the VP codec ISO media file format, which VP8 also uses, without its box's version and flags.
    static MEDIACODECS_API Array<u8, 8> configuration_record(Parameters const&);

    // Reads the format of the last frame in a coded frame that describes one. A coded frame may pack several VP9
    // frames behind a superframe index, and only key and intra-only frames carry a full description.
    static MEDIACODECS_API Optional<FrameHeader> parse_frame_header(ReadonlyBytes coded_frame);
    static MEDIACODECS_API bool starts_with_keyframe(ReadonlyBytes coded_frame);
};

}
