/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/StreamFormatTracker.h>
#include <LibMediaCodecs/CodedFrame.h>

namespace Media::Codecs {

template<typename Tracker, typename... Arguments>
static DecoderErrorOr<NonnullOwnPtr<StreamFormatTracker>> create_tracker(ParsedCodec const& configured_codec, Arguments... arguments)
{
    return DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) Tracker(configured_codec, arguments...)));
}

DecoderErrorOr<NonnullOwnPtr<StreamFormatTracker>> StreamFormatTracker::create(ParsedCodec const& configured_codec, ReadonlyBytes configuration, NALUnitFraming nal_unit_framing)
{
    auto tracker = TRY([&] {
        switch (configured_codec.codec_id()) {
        case CodecID::H264:
            return create_tracker<H264StreamFormatTracker>(configured_codec, nal_unit_framing);
        case CodecID::H265:
            return create_tracker<H265StreamFormatTracker>(configured_codec, nal_unit_framing);
        case CodecID::VP8:
            return create_tracker<VP8StreamFormatTracker>(configured_codec);
        case CodecID::VP9:
            return create_tracker<VP9StreamFormatTracker>(configured_codec);
        case CodecID::AV1:
            return create_tracker<AV1StreamFormatTracker>(configured_codec);
        default:
            return create_tracker<StreamFormatTracker>(configured_codec);
        }
    }());
    TRY(tracker->apply_configuration(configuration));
    return tracker;
}

StreamFormatTracker::StreamFormatTracker(ParsedCodec const& configured_codec)
    : m_configured_codec(configured_codec)
    , m_parsed_codec(configured_codec)
{
}

StreamFormatTracker::~StreamFormatTracker() = default;

void StreamFormatTracker::follow_bitstream_metadata()
{
    m_bitstream_metadata_tracker.emplace(codec_id(), ReadonlyBytes {});
}

DecoderErrorOr<bool> StreamFormatTracker::apply_configuration(ReadonlyBytes configuration)
{
    TRY(start_configuration(configuration));
    return exchange(m_format_changed, false);
}

DecoderErrorOr<void> StreamFormatTracker::start_configuration(ReadonlyBytes configuration)
{
    if (configuration.is_empty())
        return {};
    note_format_change();
    TRY(start_from_configuration(configuration));
    if (m_bitstream_metadata_tracker.has_value())
        m_bitstream_metadata_tracker->apply_configuration(configuration);
    if (auto codec = parse_configuration_record(codec_id(), configuration); codec.has_value())
        m_configured_codec = codec.release_value();
    update_parsed_codec();
    return {};
}

DecoderErrorOr<bool> StreamFormatTracker::apply_coded_frame(CodedFrame const& coded_frame)
{
    VERIFY(coded_frame.codec_id() == codec_id());
    if (auto configuration = coded_frame.new_codec_configuration(); configuration.has_value())
        TRY(start_configuration(*configuration));
    if (m_bitstream_metadata_tracker.has_value())
        m_bitstream_metadata_tracker->begin_frame(coded_frame);
    TRY(apply_frame_headers(coded_frame.data()));
    return exchange(m_format_changed, false);
}

DecoderErrorOr<bool> StreamFormatTracker::apply_frame_data(ReadonlyBytes data)
{
    VERIFY(!m_bitstream_metadata_tracker.has_value());
    TRY(apply_frame_headers(data));
    return exchange(m_format_changed, false);
}

void StreamFormatTracker::set_bitstream_codec(Optional<ParsedCodec> codec)
{
    m_bitstream_codec = move(codec);
    update_parsed_codec();
}

void StreamFormatTracker::apply_frame_data_to_metadata(ReadonlyBytes data)
{
    if (m_bitstream_metadata_tracker.has_value())
        m_bitstream_metadata_tracker->apply_frame_data(data);
}

void StreamFormatTracker::apply_nal_unit_to_metadata(ReadonlyBytes nal_unit)
{
    if (m_bitstream_metadata_tracker.has_value())
        m_bitstream_metadata_tracker->apply_nal_unit(nal_unit);
}

void StreamFormatTracker::update_parsed_codec()
{
    m_parsed_codec = m_configured_codec;
    if (m_bitstream_codec.has_value())
        m_parsed_codec.adopt_specified_values(*m_bitstream_codec);
}

static DecoderErrorOr<bool> stored_parameter_set(ErrorOr<bool> result)
{
    if (!result.is_error())
        return result.release_value();
    auto error = result.release_error();
    if (error.is_errno() && error.code() == ENOMEM)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to store a parameter set"sv);
    return DecoderError::corrupted(error.string_literal());
}

template<typename ApplyNALUnit>
static DecoderErrorOr<void> apply_nal_units(ReadonlyBytes data, NALUnitFraming framing, u8 nal_unit_length_size, StringView codec_name, ApplyNALUnit apply_nal_unit)
{
    if (framing == NALUnitFraming::AnnexB) {
        AnnexBNALUnitIterator iterator { data };
        for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next())
            TRY(apply_nal_unit(nal_unit.value()));
        return {};
    }
    NALUnitIterator iterator { data, nal_unit_length_size };
    for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next())
        TRY(apply_nal_unit(*nal_unit));
    if (iterator.has_error())
        return DecoderError::format(DecoderErrorCategory::Corrupted, "Invalid {} NAL unit length", codec_name);
    return {};
}

H264StreamFormatTracker::H264StreamFormatTracker(ParsedCodec const& configured_codec, NALUnitFraming nal_unit_framing)
    : StreamFormatTracker(configured_codec)
    , m_nal_unit_framing(nal_unit_framing)
{
}

DecoderErrorOr<void> H264StreamFormatTracker::start_from_configuration(ReadonlyBytes configuration)
{
    auto sets = H264::parse_parameter_sets_from_configuration_record(configuration);
    if (!sets.has_value())
        return DecoderError::corrupted("Invalid H.264 configuration record"sv);

    m_parameter_sets = {};
    m_nal_unit_framing = NALUnitFraming::LengthPrefixed;
    m_nal_unit_length_size = sets->nal_unit_length_size;
    m_slice_picture_parameter_set_id.clear();
    set_bitstream_codec({});
    for (auto nal_unit : sets->sequence)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets->picture)
        TRY(apply_nal_unit(nal_unit));
    return {};
}

DecoderErrorOr<void> H264StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    auto previous_picture_size = picture_size();
    auto has_found_slice = false;
    TRY(apply_nal_units(data, m_nal_unit_framing, m_nal_unit_length_size, "H.264"sv, [&](ReadonlyBytes nal_unit) {
        apply_nal_unit_to_metadata(nal_unit);
        if (!has_found_slice) {
            if (auto id = H264::picture_parameter_set_id_of_slice(nal_unit); id.has_value()) {
                m_slice_picture_parameter_set_id = id;
                has_found_slice = true;
            }
        }
        return apply_nal_unit(nal_unit);
    }));
    // A slice may switch to parameter sets that were already stored, which changes the size without changing them.
    if (picture_size() != previous_picture_size)
        note_format_change();
    return {};
}

Optional<Gfx::IntSize> H264StreamFormatTracker::picture_size() const
{
    if (!m_slice_picture_parameter_set_id.has_value())
        return {};
    auto const* picture_parameter_set = m_parameter_sets.picture_parameter_set(m_slice_picture_parameter_set_id.value());
    if (!picture_parameter_set)
        return {};
    auto const* sequence_parameter_set = m_parameter_sets.sequence_parameter_set(picture_parameter_set->parameters.seq_parameter_set_id);
    if (!sequence_parameter_set || sequence_parameter_set->parameters.width == 0 || sequence_parameter_set->parameters.height == 0)
        return {};
    auto const& parameters = sequence_parameter_set->parameters;
    return Gfx::IntSize { static_cast<int>(parameters.width), static_cast<int>(parameters.height) };
}

DecoderErrorOr<void> H264StreamFormatTracker::apply_nal_unit(ReadonlyBytes nal_unit)
{
    if (!TRY(stored_parameter_set(m_parameter_sets.apply_nal_unit(nal_unit))))
        return {};
    note_format_change();
    if (auto set = H264::parse_sequence_parameter_set(nal_unit); set.has_value())
        set_bitstream_codec(ParsedCodec { H264::Parameters { set->profile_idc, set->constraint_set_flags, set->level_idc } });
    return {};
}

H265StreamFormatTracker::H265StreamFormatTracker(ParsedCodec const& configured_codec, NALUnitFraming nal_unit_framing)
    : StreamFormatTracker(configured_codec)
    , m_nal_unit_framing(nal_unit_framing)
{
}

DecoderErrorOr<void> H265StreamFormatTracker::start_from_configuration(ReadonlyBytes configuration)
{
    auto sets = H265::parse_parameter_sets_from_configuration_record(configuration);
    if (!sets.has_value())
        return DecoderError::corrupted("Invalid H.265 configuration record"sv);

    m_parameter_sets = {};
    m_nal_unit_framing = NALUnitFraming::LengthPrefixed;
    m_nal_unit_length_size = sets->nal_unit_length_size;
    m_slice_picture_parameter_set_id.clear();
    set_bitstream_codec({});
    for (auto nal_unit : sets->video)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets->sequence)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets->picture)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets.value().enhancement_layer)
        TRY(apply_nal_unit(nal_unit));
    return {};
}

Optional<Gfx::IntSize> H265StreamFormatTracker::picture_size() const
{
    if (!m_slice_picture_parameter_set_id.has_value())
        return {};
    auto const* picture_parameter_set = m_parameter_sets.picture_parameter_set(m_slice_picture_parameter_set_id.value());
    if (!picture_parameter_set)
        return {};
    auto const* sequence_parameter_set = m_parameter_sets.sequence_parameter_set(picture_parameter_set->parameters.pps_seq_parameter_set_id);
    if (!sequence_parameter_set || sequence_parameter_set->parameters.width == 0 || sequence_parameter_set->parameters.height == 0)
        return {};
    auto const& parameters = sequence_parameter_set->parameters;
    return Gfx::IntSize { static_cast<int>(parameters.width), static_cast<int>(parameters.height) };
}

DecoderErrorOr<void> H265StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    m_access_unit = {};
    auto previous_picture_size = picture_size();
    auto has_found_slice = false;
    TRY(apply_nal_units(data, m_nal_unit_framing, m_nal_unit_length_size, "H.265"sv, [&](ReadonlyBytes nal_unit) {
        apply_nal_unit_to_metadata(nal_unit);
        if (auto header = H265::parse_nal_unit_header(nal_unit); header.has_value() && H265::is_coded_slice(header.value())) {
            m_access_unit.is_random_access_point |= H265::is_random_access_point(header.value());
            m_access_unit.begins_open_gop |= H265::has_random_access_skipped_leading_pictures(header.value());
            m_access_unit.is_open_gop_leading_picture |= H265::is_random_access_skipped_leading(header.value());
        }
        if (!has_found_slice) {
            if (auto id = H265::picture_parameter_set_id_of_slice(nal_unit); id.has_value()) {
                m_slice_picture_parameter_set_id = id;
                has_found_slice = true;
            }
        }
        return apply_nal_unit(nal_unit);
    }));
    // A slice may switch to parameter sets that were already stored, which changes the size without changing them.
    if (picture_size() != previous_picture_size)
        note_format_change();
    return {};
}

DecoderErrorOr<void> H265StreamFormatTracker::apply_nal_unit(ReadonlyBytes nal_unit)
{
    if (!TRY(stored_parameter_set(m_parameter_sets.apply_nal_unit(nal_unit))))
        return {};
    note_format_change();
    // An enhancement layer's sets describe pictures that accompany the stream's own, such as their alpha.
    if (auto header = H265::parse_nal_unit_header(nal_unit); !header.has_value() || header.value().nuh_layer_id != 0)
        return {};
    if (auto set = H265::parse_sequence_parameter_set(nal_unit); set.has_value())
        set_bitstream_codec(ParsedCodec { set->parameters });
    return {};
}

VP8StreamFormatTracker::VP8StreamFormatTracker(ParsedCodec const& configured_codec)
    : StreamFormatTracker(configured_codec)
{
}

DecoderErrorOr<void> VP8StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    auto header = VP8::parse_keyframe_header(data);
    if (!header.has_value() || header == m_keyframe_header)
        return {};
    m_keyframe_header = header;
    note_format_change();
    return {};
}

Optional<Gfx::IntSize> VP8StreamFormatTracker::picture_size() const
{
    if (!m_keyframe_header.has_value())
        return {};
    return m_keyframe_header.value().size;
}

Optional<FixedArray<u8>> VP8StreamFormatTracker::configuration_record() const
{
    if (!m_keyframe_header.has_value())
        return {};
    // VP8 is always 8-bit 4:2:0, and its colour space isn't one that CICP describes.
    VP9::Parameters parameters {
        .profile = m_keyframe_header.value().profile,
        .level = {},
        .bit_depth = 8,
        .color_parameters = {
            .subsampling = Subsampling::yuv420(),
            .cicp = { ColorPrimaries::Unspecified, TransferCharacteristics::Unspecified, MatrixCoefficients::Unspecified, VideoFullRangeFlag::Studio },
        },
    };
    return MUST(FixedArray<u8>::create(VP9::configuration_record(parameters).span()));
}

VP9StreamFormatTracker::VP9StreamFormatTracker(ParsedCodec const& configured_codec)
    : StreamFormatTracker(configured_codec)
{
}

// The last frame header is kept, since the frames up to the next keyframe still decode in its format.
DecoderErrorOr<void> VP9StreamFormatTracker::start_from_configuration(ReadonlyBytes)
{
    set_bitstream_codec({});
    return {};
}

DecoderErrorOr<void> VP9StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    auto header = VP9::parse_frame_header(data);
    if (!header.has_value())
        return {};
    if (header == m_frame_header && has_bitstream_codec())
        return {};
    m_frame_header = header;
    set_bitstream_codec(ParsedCodec { header->parameters() });
    note_format_change();
    return {};
}

Optional<Gfx::IntSize> VP9StreamFormatTracker::picture_size() const
{
    if (!m_frame_header.has_value() || m_frame_header.value().size.is_empty())
        return {};
    return m_frame_header.value().size;
}

Optional<FixedArray<u8>> VP9StreamFormatTracker::configuration_record() const
{
    if (!m_frame_header.has_value())
        return {};
    return MUST(FixedArray<u8>::create(VP9::configuration_record(m_frame_header.value().parameters()).span()));
}

AV1StreamFormatTracker::AV1StreamFormatTracker(ParsedCodec const& configured_codec)
    : StreamFormatTracker(configured_codec)
{
}

// https://aomediacodec.github.io/av1-isobmff/#av1codecconfigurationbox-syntax
DecoderErrorOr<void> AV1StreamFormatTracker::start_from_configuration(ReadonlyBytes configuration)
{
    // Without a sequence header of its own, the last one is kept for the frames that follow, which may carry none.
    static constexpr size_t fixed_fields_size = 4;
    set_bitstream_codec({});
    if (configuration.size() > fixed_fields_size)
        apply_sequence_header(configuration.slice(fixed_fields_size));
    return {};
}

DecoderErrorOr<void> AV1StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    apply_frame_data_to_metadata(data);
    apply_sequence_header(data);
    return {};
}

Optional<FixedArray<u8>> AV1StreamFormatTracker::configuration_record() const
{
    if (!m_sequence_header.has_value())
        return {};
    return MUST(FixedArray<u8>::create(AV1::configuration_record(m_sequence_header.value().parameters).span()));
}

void AV1StreamFormatTracker::apply_sequence_header(ReadonlyBytes obus)
{
    auto header = AV1::parse_sequence_header(obus);
    if (!header.has_value())
        return;
    if (header == m_sequence_header && has_bitstream_codec())
        return;
    m_sequence_header = header;
    set_bitstream_codec(ParsedCodec { header->parameters });
    note_format_change();
}

}
