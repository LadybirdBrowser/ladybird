/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/FixedArray.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/kmalloc.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/Codecs/AV1.h>
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/Codecs/H265.h>
#include <LibMediaCodecs/Codecs/HighDynamicRangeMetadataTracker.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/VP8.h>
#include <LibMediaCodecs/Codecs/VP9.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Forward.h>

namespace Media::Codecs {

// Follows the format of a stream through its configurations and the sequence-level headers in its bitstream. The codec
// it describes takes the parameters the bitstream carries over those that the configuration gave.
class MEDIACODECS_API StreamFormatTracker {
    AK_MAKE_NONCOPYABLE(StreamFormatTracker);
    AK_MAKE_NONMOVABLE(StreamFormatTracker);
    AK_ALLOC_WITH_KMALLOC;

public:
    // The framing applies to H.264 and H.265 frames until a configuration record is applied.
    static DecoderErrorOr<NonnullOwnPtr<StreamFormatTracker>> create(ParsedCodec const& configured_codec, ReadonlyBytes configuration, NALUnitFraming = NALUnitFraming::LengthPrefixed);

    explicit StreamFormatTracker(ParsedCodec const& configured_codec);
    virtual ~StreamFormatTracker();

    // Each returns whether the format may have changed. A change made before an error is returned by the next call.
    DecoderErrorOr<bool> apply_configuration(ReadonlyBytes);
    // Takes the frame's new configuration if it has one, then what its headers say about the format.
    DecoderErrorOr<bool> apply_coded_frame(CodedFrame const&);
    // Takes what a frame's headers say about the format, for a stream without HDR metadata to follow.
    DecoderErrorOr<bool> apply_frame_data(ReadonlyBytes);

    CodecID codec_id() const { return m_configured_codec.codec_id(); }
    ParsedCodec const& parsed_codec() const { return m_parsed_codec; }
    // The size of the pictures that the latest frames decode to, once the headers applied have said it.
    virtual Optional<Gfx::IntSize> picture_size() const { return {}; }
    // The configuration record that a container would give for the frames applied, once their headers have said
    // enough to fill one in. H.264 and H.265 records are for frames whose NAL units each follow a four-byte length.
    virtual Optional<FixedArray<u8>> configuration_record() const { return {}; }

    // Also follows the HDR metadata of each frame, in the same pass over its data. Call before anything is applied.
    void follow_high_dynamic_range_metadata();
    HighDynamicRangeMetadataTracker& high_dynamic_range_metadata_tracker() { return m_high_dynamic_range_metadata_tracker.value(); }

protected:
    virtual DecoderErrorOr<void> start_from_configuration(ReadonlyBytes) { return {}; }
    virtual DecoderErrorOr<void> apply_frame_headers(ReadonlyBytes) { return {}; }

    void note_format_change() { m_format_changed = true; }
    void set_bitstream_codec(Optional<ParsedCodec>);
    bool has_bitstream_codec() const { return m_bitstream_codec.has_value(); }
    // A frame whose headers are not split into NAL units is handed to the metadata tracker whole.
    void apply_frame_data_to_metadata(ReadonlyBytes);
    void apply_nal_unit_to_metadata(ReadonlyBytes);

private:
    DecoderErrorOr<void> start_configuration(ReadonlyBytes);
    void update_parsed_codec();

    ParsedCodec m_configured_codec;
    Optional<ParsedCodec> m_bitstream_codec;
    ParsedCodec m_parsed_codec;
    bool m_format_changed { false };
    Optional<HighDynamicRangeMetadataTracker> m_high_dynamic_range_metadata_tracker;
};

class MEDIACODECS_API H264StreamFormatTracker final : public StreamFormatTracker {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit H264StreamFormatTracker(ParsedCodec const&, NALUnitFraming = NALUnitFraming::LengthPrefixed);

    H264::ParameterSetStore const& parameter_sets() const { return m_parameter_sets; }
    u8 nal_unit_length_size() const { return m_nal_unit_length_size; }
    // The size given by the SPS that the latest slice refers to through its PPS.
    virtual Optional<Gfx::IntSize> picture_size() const override;
    virtual Optional<FixedArray<u8>> configuration_record() const override { return H264::configuration_record_from_parameter_sets(m_parameter_sets); }

private:
    virtual DecoderErrorOr<void> start_from_configuration(ReadonlyBytes) override;
    virtual DecoderErrorOr<void> apply_frame_headers(ReadonlyBytes) override;
    DecoderErrorOr<void> apply_nal_unit(ReadonlyBytes);

    H264::ParameterSetStore m_parameter_sets;
    NALUnitFraming m_nal_unit_framing;
    u8 m_nal_unit_length_size { 4 };
    Optional<u8> m_slice_picture_parameter_set_id;
};

class MEDIACODECS_API H265StreamFormatTracker final : public StreamFormatTracker {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit H265StreamFormatTracker(ParsedCodec const&, NALUnitFraming = NALUnitFraming::LengthPrefixed);

    H265::ParameterSetStore const& parameter_sets() const { return m_parameter_sets; }
    u8 nal_unit_length_size() const { return m_nal_unit_length_size; }
    // The size within the conformance window of the SPS that the latest slice refers to through its PPS.
    virtual Optional<Gfx::IntSize> picture_size() const override;
    virtual Optional<FixedArray<u8>> configuration_record() const override { return H265::configuration_record_from_parameter_sets(m_parameter_sets); }

    // What the coded slices of the last frame applied say about how it relates to random access.
    struct AccessUnit {
        bool is_random_access_point { false };
        // The random access point's leading pictures may reference pictures that precede it.
        bool begins_open_gop { false };
        bool is_open_gop_leading_picture { false };
    };
    AccessUnit const& access_unit() const { return m_access_unit; }

private:
    virtual DecoderErrorOr<void> start_from_configuration(ReadonlyBytes) override;
    virtual DecoderErrorOr<void> apply_frame_headers(ReadonlyBytes) override;
    DecoderErrorOr<void> apply_nal_unit(ReadonlyBytes);

    H265::ParameterSetStore m_parameter_sets;
    NALUnitFraming m_nal_unit_framing;
    u8 m_nal_unit_length_size { 4 };
    Optional<u8> m_slice_picture_parameter_set_id;
    AccessUnit m_access_unit;
};

class MEDIACODECS_API VP8StreamFormatTracker final : public StreamFormatTracker {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit VP8StreamFormatTracker(ParsedCodec const&);

    // These are what the last keyframe gave.
    virtual Optional<Gfx::IntSize> picture_size() const override;
    virtual Optional<FixedArray<u8>> configuration_record() const override;

private:
    virtual DecoderErrorOr<void> apply_frame_headers(ReadonlyBytes) override;

    Optional<VP8::KeyframeHeader> m_keyframe_header;
};

class MEDIACODECS_API VP9StreamFormatTracker final : public StreamFormatTracker {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit VP9StreamFormatTracker(ParsedCodec const&);

    // The header of the last key or intra-only frame.
    Optional<VP9::FrameHeader> const& frame_header() const { return m_frame_header; }
    virtual Optional<Gfx::IntSize> picture_size() const override;
    virtual Optional<FixedArray<u8>> configuration_record() const override;

private:
    virtual DecoderErrorOr<void> start_from_configuration(ReadonlyBytes) override;
    virtual DecoderErrorOr<void> apply_frame_headers(ReadonlyBytes) override;

    Optional<VP9::FrameHeader> m_frame_header;
};

class MEDIACODECS_API AV1StreamFormatTracker final : public StreamFormatTracker {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit AV1StreamFormatTracker(ParsedCodec const&);

    Optional<AV1::SequenceHeader> const& sequence_header() const { return m_sequence_header; }
    virtual Optional<FixedArray<u8>> configuration_record() const override;

private:
    virtual DecoderErrorOr<void> start_from_configuration(ReadonlyBytes) override;
    virtual DecoderErrorOr<void> apply_frame_headers(ReadonlyBytes) override;
    void apply_sequence_header(ReadonlyBytes obus);

    Optional<AV1::SequenceHeader> m_sequence_header;
};

}
