/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/MediaError.h>
#include <LibWeb/HTML/MediaStatistics.h>

namespace Web::HTML {

static StringView ready_state_name(HTMLMediaElement::ReadyState ready_state)
{
    switch (ready_state) {
    case HTMLMediaElement::ReadyState::HaveNothing:
        return "HAVE_NOTHING"sv;
    case HTMLMediaElement::ReadyState::HaveMetadata:
        return "HAVE_METADATA"sv;
    case HTMLMediaElement::ReadyState::HaveCurrentData:
        return "HAVE_CURRENT_DATA"sv;
    case HTMLMediaElement::ReadyState::HaveFutureData:
        return "HAVE_FUTURE_DATA"sv;
    case HTMLMediaElement::ReadyState::HaveEnoughData:
        return "HAVE_ENOUGH_DATA"sv;
    }
    VERIFY_NOT_REACHED();
}

static StringView network_state_name(HTMLMediaElement::NetworkState network_state)
{
    switch (network_state) {
    case HTMLMediaElement::NetworkState::Empty:
        return "NETWORK_EMPTY"sv;
    case HTMLMediaElement::NetworkState::Idle:
        return "NETWORK_IDLE"sv;
    case HTMLMediaElement::NetworkState::Loading:
        return "NETWORK_LOADING"sv;
    case HTMLMediaElement::NetworkState::NoSource:
        return "NETWORK_NO_SOURCE"sv;
    }
    VERIFY_NOT_REACHED();
}

template<typename... Parameters>
static String format(CheckedFormatString<Parameters...>&& format_string, Parameters const&... parameters)
{
    return MUST(String::formatted(move(format_string), parameters...));
}

static void add_buffered_ranges(Vector<MediaStatisticsRow>& rows, Media::DemuxerScanState const& scan_state, Media::Track const& track)
{
    for (auto const& ranges : scan_state.track_buffered_ranges) {
        if (ranges.track_identifier != track.identifier())
            continue;
        auto value = format("{}", ranges.time_ranges);
        if (ranges.reached_end_of_stream)
            value = format("{}, at end", value);
        rows.append({ "Buffered"_string, move(value) });
        return;
    }
}

static void add_decoding(Vector<MediaStatisticsRow>& rows, Media::TrackDecodingDebugInfo const& decoding)
{
    if (decoding.codec.has_value())
        rows.append({ "Codec"_string, Media::codec_parameters_string(decoding.codec.value()) });
    auto decoder_name = decoding.is_suspended ? "suspended"_string : "none"_string;
    if (decoding.decoder_name.has_value())
        decoder_name = decoding.decoder_name.value();
    rows.append({ "Decoder"_string, move(decoder_name) });
    for (auto const& fallback : decoding.fallbacks) {
        auto replaced_decoder = ByteString::formatted("{}: {}", fallback.decoder_name, fallback.error);
        rows.append({ "Replaced decoder"_string, String::from_utf8_with_replacement_character(replaced_decoder) });
    }
}

static void add_video_frame(Vector<MediaStatisticsRow>& rows, Media::VideoFrameDebugInfo const& frame)
{
    auto const& metadata = frame.metadata;
    rows.append({ "Frame"_string, format("{}x{}, {}-bit {}", metadata.size.width(), metadata.size.height(), metadata.bit_depth, metadata.subsampling) });

    auto const& cicp = metadata.color_metadata.cicp;
    rows.append({ "Color"_string, format("{} primaries, {} transfer, {} matrix, {} range", cicp.color_primaries(), cicp.transfer_characteristics(), cicp.matrix_coefficients(), cicp.video_full_range_flag()) });
    if (auto const& volume = metadata.color_metadata.mastering_display_color_volume; volume.has_value())
        rows.append({ "Mastering display"_string, format("{}", volume.value()) });
    if (auto const& light_levels = metadata.color_metadata.content_light_level_information; light_levels.has_value())
        rows.append({ "Light levels"_string, format("{}", light_levels.value()) });
    if (auto scene_luminance = metadata.color_metadata.maximum_scene_luminance; scene_luminance.has_value())
        rows.append({ "Scene peak"_string, format("{:.1} cd/m²", scene_luminance.value()) });

    rows.append({ "Output"_string, frame.surface_format.value_or("Shared memory"_string) });
}

Vector<MediaStatisticsSection> describe_media_statistics(HTMLMediaElement const& media_element, Media::PlaybackDebugInfo const& info)
{
    Vector<MediaStatisticsSection> sections;

    MediaStatisticsSection element_section { "Element"_string, {}, {} };
    element_section.rows.append({ "Ready state"_string, MUST(String::from_utf8(ready_state_name(media_element.ready_state()))) });
    element_section.rows.append({ "Network state"_string, MUST(String::from_utf8(network_state_name(media_element.network_state()))) });
    if (auto error = media_element.error(); error != nullptr)
        element_section.rows.append({ "Error"_string, format("{}: {}", to_underlying(error->code()), error->message()) });
    if (auto playback_rate = media_element.playback_rate(); playback_rate != 1.0)
        element_section.rows.append({ "Playback rate"_string, format("{}", playback_rate) });
    if (is<HTMLVideoElement>(media_element)) {
        auto frame_counts = media_element.video_frame_counts_since_last_load();
        element_section.rows.append({ "Frames"_string, format("{} total, {} dropped", frame_counts.presented + frame_counts.dropped, frame_counts.dropped) });
    }
    if (auto const& output = info.audio_output; output.has_value()) {
        if (output->disabled_reason.has_value()) {
            element_section.rows.append({ "Audio output"_string, format("Disabled: {}", output->disabled_reason.value()) });
        } else if (output->stream_name.has_value()) {
            auto value = output->stream_name.value();
            if (output->stream_sample_specification.has_value())
                value = format("{}, {}", value, output->stream_sample_specification.value());
            element_section.rows.append({ "Audio output"_string, move(value) });
        } else {
            element_section.rows.append({ "Audio output"_string, "Opening"_string });
        }
    }
    sections.append(move(element_section));

    for (auto const& demuxer : info.demuxers) {
        MediaStatisticsSection section { demuxer.name, {}, {} };

        for (auto const& video_track : demuxer.video_tracks) {
            MediaStatisticsGroup group { format("Video track {}", video_track.track.identifier()), {} };
            add_decoding(group.rows, video_track.decoding);
            if (video_track.last_frame.has_value())
                add_video_frame(group.rows, video_track.last_frame.value());
            add_buffered_ranges(group.rows, demuxer.scan_state, video_track.track);
            section.groups.append(move(group));
        }
        for (auto const& audio_track : demuxer.audio_tracks) {
            MediaStatisticsGroup group { format("Audio track {}", audio_track.track.identifier()), {} };
            add_decoding(group.rows, audio_track.decoding);
            if (audio_track.decoded_sample_specification.has_value())
                group.rows.append({ "Decoded"_string, format("{}", audio_track.decoded_sample_specification.value()) });
            add_buffered_ranges(group.rows, demuxer.scan_state, audio_track.track);
            section.groups.append(move(group));
        }
        sections.append(move(section));
    }
    return sections;
}

String media_statistics_as_text(ReadonlySpan<MediaStatisticsSection> sections)
{
    StringBuilder builder;
    for (auto const& section : sections) {
        builder.appendff("{}\n", section.title);
        for (auto const& row : section.rows)
            builder.appendff("  {}: {}\n", row.label, row.value);
        for (auto const& group : section.groups) {
            builder.appendff("  {}\n", group.title);
            for (auto const& row : group.rows)
                builder.appendff("    {}: {}\n", row.label, row.value);
        }
    }
    return builder.to_string_without_validation();
}

}
