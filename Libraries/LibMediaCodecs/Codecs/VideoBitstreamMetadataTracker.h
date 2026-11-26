/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibGfx/Color.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Forward.h>

namespace Media::Codecs {

// Follows the metadata a video bitstream carries alongside its pictures. The scene peak is each frame's own, while
// the rest carries over to the frames that follow until the bitstream changes it or a new configuration starts over.
class MEDIACODECS_API VideoBitstreamMetadataTracker {
public:
    VideoBitstreamMetadataTracker(CodecID, ReadonlyBytes configuration);

    // Takes the frame's new configuration if it has one, then gives back the metadata of the frame.
    ColorMetadata const& apply_coded_frame(CodedFrame const&);

    // Forgets what the bitstream has said, as a seek calls for, but not what the configuration said.
    void forget_stream();

    ColorMetadata const& metadata() const { return m_metadata; }

    // ITU-T H.265 (07/2024), F.14.3.8: what the latest frame says of how alpha relates to colour, which holds in output
    // order until a later frame says otherwise. Empty for a frame that says nothing.
    Optional<Gfx::AlphaType> alpha_type_declared_by_frame() const { return m_frame_alpha_type; }
    // What holds for the latest frame if no frame that comes out before it has said anything.
    Gfx::AlphaType alpha_type_of_configuration() const { return m_configuration_alpha_type; }

private:
    // A format tracker that follows this metadata feeds it from its own walk of each frame.
    friend class StreamFormatTracker;

    void apply_configuration(ReadonlyBytes);
    void apply_frame_data(ReadonlyBytes);
    // The frame starts from the scene peak its container gave it, which the bitstream may replace.
    void begin_frame(CodedFrame const&);
    void apply_nal_unit(ReadonlyBytes);
    void take_bitstream_metadata(ColorMetadata const&);

    CodecID m_codec_id;
    u8 m_nal_unit_length_size { 4 };
    ColorMetadata m_metadata;
    Gfx::AlphaType m_configuration_alpha_type { Gfx::AlphaType::Unpremultiplied };
    Optional<Gfx::AlphaType> m_frame_alpha_type;
    // A frame that starts a coded video sequence keeps only the values its own SEI messages gave.
    bool m_frame_gave_mastering_display_color_volume { false };
    bool m_frame_gave_content_light_level_information { false };
    bool m_next_picture_begins_coded_video_sequence { false };
    bool m_next_frame_begins_configuration { false };
};

}
