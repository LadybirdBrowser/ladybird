/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/StreamFormatTracker.h>
#include <LibMediaCodecs/CodedFrame.h>

namespace Media::Codecs {

template<typename Tracker>
static DecoderErrorOr<NonnullOwnPtr<StreamFormatTracker>> create_tracker(ParsedCodec const& configured_codec)
{
    return DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) Tracker(configured_codec)));
}

DecoderErrorOr<NonnullOwnPtr<StreamFormatTracker>> StreamFormatTracker::create(ParsedCodec const& configured_codec, ReadonlyBytes configuration)
{
    auto tracker = TRY([&] {
        switch (configured_codec.codec_id()) {
        case CodecID::H264:
            return create_tracker<H264StreamFormatTracker>(configured_codec);
        case CodecID::H265:
            return create_tracker<H265StreamFormatTracker>(configured_codec);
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

void StreamFormatTracker::follow_high_dynamic_range_metadata()
{
    m_high_dynamic_range_metadata_tracker.emplace(codec_id(), ReadonlyBytes {});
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
    if (m_high_dynamic_range_metadata_tracker.has_value())
        m_high_dynamic_range_metadata_tracker->apply_configuration(configuration);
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
    if (m_high_dynamic_range_metadata_tracker.has_value())
        m_high_dynamic_range_metadata_tracker->begin_frame(coded_frame);
    TRY(apply_frame_headers(coded_frame.data()));
    return exchange(m_format_changed, false);
}

void StreamFormatTracker::set_bitstream_codec(Optional<ParsedCodec> codec)
{
    m_bitstream_codec = move(codec);
    update_parsed_codec();
}

void StreamFormatTracker::apply_frame_data_to_metadata(ReadonlyBytes data)
{
    if (m_high_dynamic_range_metadata_tracker.has_value())
        m_high_dynamic_range_metadata_tracker->apply_frame_data(data);
}

void StreamFormatTracker::apply_nal_unit_to_metadata(ReadonlyBytes nal_unit)
{
    if (m_high_dynamic_range_metadata_tracker.has_value())
        m_high_dynamic_range_metadata_tracker->apply_nal_unit(nal_unit);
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
static DecoderErrorOr<void> apply_nal_units(ReadonlyBytes data, u8 nal_unit_length_size, StringView codec_name, ApplyNALUnit apply_nal_unit)
{
    NALUnitIterator iterator { data, nal_unit_length_size };
    for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next())
        TRY(apply_nal_unit(*nal_unit));
    if (iterator.has_error())
        return DecoderError::format(DecoderErrorCategory::Corrupted, "Invalid {} NAL unit length", codec_name);
    return {};
}

H264StreamFormatTracker::H264StreamFormatTracker(ParsedCodec const& configured_codec)
    : StreamFormatTracker(configured_codec)
{
}

DecoderErrorOr<void> H264StreamFormatTracker::start_from_configuration(ReadonlyBytes configuration)
{
    auto sets = H264::parse_parameter_sets_from_configuration_record(configuration);
    if (!sets.has_value())
        return DecoderError::corrupted("Invalid H.264 configuration record"sv);

    m_parameter_sets = {};
    m_nal_unit_length_size = sets->nal_unit_length_size;
    set_bitstream_codec({});
    for (auto nal_unit : sets->sequence)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets->picture)
        TRY(apply_nal_unit(nal_unit));
    return {};
}

DecoderErrorOr<void> H264StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    return apply_nal_units(data, m_nal_unit_length_size, "H.264"sv, [this](ReadonlyBytes nal_unit) {
        apply_nal_unit_to_metadata(nal_unit);
        return apply_nal_unit(nal_unit);
    });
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

H265StreamFormatTracker::H265StreamFormatTracker(ParsedCodec const& configured_codec)
    : StreamFormatTracker(configured_codec)
{
}

DecoderErrorOr<void> H265StreamFormatTracker::start_from_configuration(ReadonlyBytes configuration)
{
    auto sets = H265::parse_parameter_sets_from_configuration_record(configuration);
    if (!sets.has_value())
        return DecoderError::corrupted("Invalid H.265 configuration record"sv);

    m_parameter_sets = {};
    m_nal_unit_length_size = sets->nal_unit_length_size;
    set_bitstream_codec({});
    for (auto nal_unit : sets->video)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets->sequence)
        TRY(apply_nal_unit(nal_unit));
    for (auto nal_unit : sets->picture)
        TRY(apply_nal_unit(nal_unit));
    return {};
}

DecoderErrorOr<void> H265StreamFormatTracker::apply_frame_headers(ReadonlyBytes data)
{
    m_access_unit = {};
    return apply_nal_units(data, m_nal_unit_length_size, "H.265"sv, [this](ReadonlyBytes nal_unit) {
        apply_nal_unit_to_metadata(nal_unit);
        if (auto header = H265::parse_nal_unit_header(nal_unit); header.has_value() && H265::is_coded_slice(header.value())) {
            m_access_unit.is_random_access_point |= H265::is_random_access_point(header.value());
            m_access_unit.begins_open_gop |= H265::has_random_access_skipped_leading_pictures(header.value());
            m_access_unit.is_open_gop_leading_picture |= H265::is_random_access_skipped_leading(header.value());
        }
        return apply_nal_unit(nal_unit);
    });
}

DecoderErrorOr<void> H265StreamFormatTracker::apply_nal_unit(ReadonlyBytes nal_unit)
{
    if (!TRY(stored_parameter_set(m_parameter_sets.apply_nal_unit(nal_unit))))
        return {};
    note_format_change();
    if (auto set = H265::parse_sequence_parameter_set(nal_unit); set.has_value())
        set_bitstream_codec(ParsedCodec { set->parameters });
    return {};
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
