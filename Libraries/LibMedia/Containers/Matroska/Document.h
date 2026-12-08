/*
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/FixedArray.h>
#include <AK/GenericShorthands.h>
#include <AK/HashMap.h>
#include <AK/Math.h>
#include <AK/OwnPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibMedia/Track.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/Codecs/AAC.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>

namespace Media::Matroska {

struct EBMLHeader {
    String doc_type;
    u32 doc_type_version { 0 };
};

class SegmentInformation {
public:
    u64 timestamp_scale() const { return m_timestamp_scale; }
    void set_timestamp_scale(u64 timestamp_scale) { m_timestamp_scale = timestamp_scale; }
    StringView muxing_app() const LIFETIME_BOUND { return m_muxing_app; }
    void set_muxing_app(String muxing_app) { m_muxing_app = move(muxing_app); }
    StringView writing_app() const LIFETIME_BOUND { return m_writing_app; }
    void set_writing_app(String writing_app) { m_writing_app = move(writing_app); }
    Optional<double> duration_unscaled() const { return m_duration_unscaled; }
    void set_duration_unscaled(double duration) { m_duration_unscaled.emplace(duration); }
    Optional<AK::Duration> duration() const
    {
        if (!duration_unscaled().has_value())
            return {};
        auto nanoseconds = static_cast<double>(timestamp_scale()) * duration_unscaled().value();
        if (isnan(nanoseconds))
            return {};
        return AK::Duration::from_nanoseconds(AK::clamp_to<i64>(trunc(nanoseconds)));
    }

private:
    u64 m_timestamp_scale { 1'000'000 };
    String m_muxing_app;
    String m_writing_app;
    Optional<double> m_duration_unscaled;
};

class TrackEntry : public RefCounted<TrackEntry> {
public:
    enum TrackType : u8 {
        Invalid = 0,
        Video = 1,
        Audio = 2,
        Complex = 3,
        Logo = 16,
        Subtitle = 17,
        Buttons = 18,
        Control = 32,
        Metadata = 33,
    };

    static TrackType track_type_from_element_value(u64 value)
    {
        switch (value) {
        case Video:
        case Audio:
        case Complex:
        case Logo:
        case Subtitle:
        case Buttons:
        case Control:
        case Metadata:
            return static_cast<TrackType>(value);
        default:
            return Invalid;
        }
    }

    enum class ColorRange : u8 {
        Unspecified = 0,
        Broadcast = 1,
        Full = 2,
        UseCICP = 3, // defined by MatrixCoefficients / TransferCharacteristics
    };

    struct ColorFormat {
        ColorPrimaries color_primaries = ColorPrimaries::Unspecified;
        TransferCharacteristics transfer_characteristics = TransferCharacteristics::Unspecified;
        MatrixCoefficients matrix_coefficients = MatrixCoefficients::Unspecified;
        u64 bits_per_channel = 0;
        ColorRange range = ColorRange::Unspecified;
        Optional<MasteringDisplayColorVolume> mastering_display_color_volume;
        Optional<ContentLightLevelInformation> content_light_level_information;

        CodingIndependentCodePoints to_cicp() const
        {
            VideoFullRangeFlag video_full_range_flag;
            switch (range) {
            case ColorRange::Full:
                video_full_range_flag = VideoFullRangeFlag::Full;
                break;
            case ColorRange::Broadcast:
                video_full_range_flag = VideoFullRangeFlag::Studio;
                break;
            case ColorRange::Unspecified:
            case ColorRange::UseCICP:
                // FIXME: Figure out what UseCICP should do here. Matroska specification did not
                //        seem to explain in the 'colour' section. When this is fixed, change
                //        replace_code_points_if_specified to match.
                video_full_range_flag = VideoFullRangeFlag::Unspecified;
                break;
            }

            return { color_primaries, transfer_characteristics, matrix_coefficients, video_full_range_flag };
        }

        ColorMetadata to_color_metadata() const
        {
            return {
                .cicp = to_cicp(),
                .mastering_display_color_volume = mastering_display_color_volume,
                .content_light_level_information = content_light_level_information,
                .maximum_scene_luminance = {},
            };
        }
    };

    struct VideoTrack {
        u64 pixel_width { 0 };
        u64 pixel_height { 0 };
        // AlphaMode. Whether blocks hold alpha is answered by track_has_alpha_in_block_additions().
        bool says_block_additions_hold_alpha { false };

        ColorFormat color_format;
    };

    struct AudioTrack {
        u64 channels { 1 };
        double sampling_frequency { 8000.0 };
        Optional<double> output_sampling_frequency { OptionalNone() };
        u64 bit_depth { 0 };
    };

    u64 track_number() const { return m_track_number; }
    void set_track_number(u64 track_number) { m_track_number = track_number; }
    u64 track_uid() const { return m_track_uid; }
    void set_track_uid(u64 track_uid) { m_track_uid = track_uid; }
    TrackType track_type() const { return m_track_type; }
    void set_track_type(TrackType track_type) { m_track_type = track_type; }
    String name() const { return m_name; }
    void set_name(String const& name) { m_name = name; }
    String language() const { return m_language; }
    void set_language(String const& language) { m_language = language; }
    Optional<String> const& language_bcp_47() const { return m_language_bcp_47; }
    void set_language_bcp_47(String const& language_bcp_47) { m_language_bcp_47 = language_bcp_47; }
    String codec_id() const { return m_codec_id; }
    void set_codec_id(String const& codec_id) { m_codec_id = codec_id; }
    ReadonlyBytes codec_private_data() const LIFETIME_BOUND { return m_codec_private_data.span(); }
    void set_codec_private_data(FixedArray<u8>&& codec_private_data) { m_codec_private_data = move(codec_private_data); }
    Optional<ParsedCodec> const& parsed_codec() const { return m_parsed_codec; }
    void set_parsed_codec(ParsedCodec parsed_codec) { m_parsed_codec = parsed_codec; }
    double timestamp_scale() const { return m_timestamp_scale; }
    void set_timestamp_scale(double timestamp_scale) { m_timestamp_scale = timestamp_scale; }
    u64 codec_delay() const { return m_codec_delay; }
    void set_codec_delay(u64 codec_delay) { m_codec_delay = codec_delay; }
    u64 seek_pre_roll() const { return m_seek_pre_roll; }
    void set_seek_pre_roll(u64 seek_pre_roll) { m_seek_pre_roll = seek_pre_roll; }
    i64 timestamp_offset() const { return m_timestamp_offset; }
    void set_timestamp_offset(i64 timestamp_offset) { m_timestamp_offset = timestamp_offset; }
    u64 default_duration() const { return m_default_duration; }
    void set_default_duration(u64 default_duration) { m_default_duration = default_duration; }
    Optional<VideoTrack> video_track() const { return m_video_track; }
    void set_video_track(VideoTrack video_track) { m_video_track = video_track; }
    bool flag_default() const { return m_flag_default; }
    void set_flag_default(bool flag_default) { m_flag_default = flag_default; }
    Optional<AudioTrack> audio_track() const { return m_audio_track; }
    void set_audio_track(AudioTrack audio_track) { m_audio_track = audio_track; }

private:
    u64 m_track_number { 0 };
    u64 m_track_uid { 0 };
    TrackType m_track_type { Invalid };
    String m_name;
    String m_language = "eng"_string;
    Optional<String> m_language_bcp_47;
    String m_codec_id;
    FixedArray<u8> m_codec_private_data;
    Optional<ParsedCodec> m_parsed_codec;
    double m_timestamp_scale { 1 };
    u64 m_codec_delay { 0 };
    u64 m_seek_pre_roll { 0 };
    i64 m_timestamp_offset { 0 };
    u64 m_default_duration { 0 };
    bool m_flag_default { true };
    Optional<VideoTrack> m_video_track;
    Optional<AudioTrack> m_audio_track;
};

inline TrackType track_type_from_matroska_track_type(TrackEntry::TrackType type)
{
    switch (type) {
    case TrackEntry::TrackType::Video:
        return TrackType::Video;
    case TrackEntry::TrackType::Audio:
        return TrackType::Audio;
    case TrackEntry::TrackType::Subtitle:
    case TrackEntry::TrackType::Metadata:
        return TrackType::Subtitles;
    case TrackEntry::TrackType::Invalid:
    case TrackEntry::TrackType::Complex:
    case TrackEntry::TrackType::Logo:
    case TrackEntry::TrackType::Buttons:
    case TrackEntry::TrackType::Control:
        return TrackType::Unknown;
    }
    return TrackType::Unknown;
}

struct AACCodecIdentifier {
    StringView codec_id;
    u32 audio_object_type { 0 };
    bool spectral_band_replication { false };
};

// https://www.matroska.org/technical/codec_specs.html
// These identifiers name the profile in place of the CodecPrivate that supersedes them. A_AAC itself is defined to
// carry an AudioSpecificConfig, so its profile only matters when a file leaves that out, and Low Complexity is the
// only one its name could stand for.
static constexpr Array AAC_CODEC_IDENTIFIERS {
    AACCodecIdentifier { "A_AAC"sv, Codecs::AAC::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG2/LC"sv, Codecs::AAC::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG2/LC/SBR"sv, Codecs::AAC::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE, true },
    AACCodecIdentifier { "A_AAC/MPEG2/MAIN"sv, Codecs::AAC::MAIN_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG2/SSR"sv, Codecs::AAC::SCALABLE_SAMPLING_RATE_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG4/LC"sv, Codecs::AAC::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG4/LC/SBR"sv, Codecs::AAC::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE, true },
    AACCodecIdentifier { "A_AAC/MPEG4/LTP"sv, Codecs::AAC::LONG_TERM_PREDICTION_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG4/MAIN"sv, Codecs::AAC::MAIN_AUDIO_OBJECT_TYPE },
    AACCodecIdentifier { "A_AAC/MPEG4/SSR"sv, Codecs::AAC::SCALABLE_SAMPLING_RATE_AUDIO_OBJECT_TYPE },
};

inline Optional<AACCodecIdentifier const&> aac_codec_identifier(StringView codec_id)
{
    return AAC_CODEC_IDENTIFIERS.span().first_matching([&](auto const& candidate) { return candidate.codec_id == codec_id; });
}

inline CodecID codec_id_from_matroska_track_entry(TrackEntry const& track)
{
    auto codec_id = track.codec_id();
    if (codec_id == "V_VP8")
        return CodecID::VP8;
    if (codec_id == "V_VP9")
        return CodecID::VP9;
    if (codec_id == "V_MPEG4/ISO/AVC")
        return CodecID::H264;
    if (codec_id == "V_MPEGH/ISO/HEVC")
        return CodecID::H265;
    if (codec_id == "A_MPEG/L3")
        return CodecID::MP3;
    if (aac_codec_identifier(codec_id.bytes_as_string_view()).has_value())
        return CodecID::AAC;
    if (codec_id == "V_AV1")
        return CodecID::AV1;
    if (codec_id == "V_THEORA")
        return CodecID::Theora;
    if (codec_id == "A_VORBIS")
        return CodecID::Vorbis;
    if (codec_id == "A_OPUS")
        return CodecID::Opus;
    if (codec_id == "A_FLAC")
        return CodecID::FLAC;

    auto audio_track = track.audio_track();
    if (!audio_track.has_value())
        return CodecID::Unknown;

    auto bit_depth = audio_track->bit_depth;
    if (codec_id == "A_PCM/FLOAT/IEEE")
        return bit_depth == 32 ? CodecID::F32LE : CodecID::Unknown;

    if (codec_id == "A_PCM/INT/BIG")
        return bit_depth == 8 ? CodecID::U8 : CodecID::Unknown;

    if (codec_id == "A_PCM/INT/LIT") {
        switch (bit_depth) {
        case 8:
            return CodecID::U8;
        case 16:
            return CodecID::S16LE;
        case 24:
            return CodecID::S24LE;
        case 32:
            return CodecID::S32LE;
        default:
            return CodecID::Unknown;
        }
    }

    return CodecID::Unknown;
}

// https://www.matroska.org/technical/codec_specs.html
inline bool track_has_alpha_in_block_additions(TrackEntry const& track)
{
    auto video_track = track.video_track();
    if (!video_track.has_value() || !video_track.value().says_block_additions_hold_alpha)
        return false;
    return first_is_one_of(codec_id_from_matroska_track_entry(track), CodecID::VP8, CodecID::VP9);
}

inline Track track_from_track_entry(TrackEntry const& track_entry, bool is_first_of_type)
{
    // https://dev.w3.org/html5/html-sourcing-inband-tracks/#webm
    auto kind = [&] {
        if (first_is_one_of(track_entry.track_type(), TrackEntry::TrackType::Subtitle, TrackEntry::TrackType::Metadata)) {
            auto codec_id = track_entry.codec_id();
            // "captions": TrackType is "0x11" and CodecId is "D_WEBVTT/captions"
            if (codec_id == "D_WEBVTT/captions"sv)
                return Track::Kind::Captions;
            // "subtitles": TrackType is "0x11" and CodecId is "D_WEBVTT/subtitles"
            if (codec_id == "D_WEBVTT/subtitles"sv)
                return Track::Kind::Subtitles;
            // "descriptions": TrackType is "0x11" and CodecId is "D_WEBVTT/descriptions"
            if (codec_id == "D_WEBVTT/descriptions"sv)
                return Track::Kind::Descriptions;
            // "metadata": otherwise
            if (codec_id.starts_with_bytes("D_WEBVTT/"sv))
                return Track::Kind::Metadata;

            // The Matroska container format, which is the basis for WebM, has specifications for other text tracks, in
            // particular SRT, SSA/ASS, and VOBSUB. The described attribute mappings can be applied to these, too,
            // except that the kind field will always be "subtitles".
            return Track::Kind::Subtitles;
        }
        // "main": the FlagDefault element is set on the track
        if (track_entry.flag_default())
            return Track::Kind::Main;
        // "translation": not first audio (video) track
        if (!is_first_of_type)
            return Track::Kind::Translation;
        // "": otherwise
        return Track::Kind::None;
    }();

    auto name = Utf16String::from_utf8(track_entry.name());
    auto language = [&] {
        // LanguageBCP47 - The language of the track, in the BCP47 form; see basics on language codes. If this Element is used,
        // then any Language Elements used in the same TrackEntry MUST be ignored.
        if (track_entry.language_bcp_47().has_value())
            return Utf16String::from_utf8(track_entry.language_bcp_47().value());
        return Utf16String::from_utf8(track_entry.language());
    }();
    Track track(track_type_from_matroska_track_type(track_entry.track_type()), track_entry.track_number(), kind, name, language);
    track.set_parsed_codec(track_entry.parsed_codec().value_or(ParsedCodec { codec_id_from_matroska_track_entry(track_entry) }));

    if (track.type() == TrackType::Video) {
        auto video_track = track_entry.video_track();
        if (video_track.has_value()) {
            auto color_metadata = ColorMetadata {};
            if (track_entry.parsed_codec().has_value())
                color_metadata.cicp = track_entry.parsed_codec()->color_information().value_or({});
            color_metadata.adopt_specified_values(video_track->color_format.to_color_metadata());

            track.set_video_data({
                .pixel_width = video_track->pixel_width,
                .pixel_height = video_track->pixel_height,
                .color_metadata = color_metadata,
            });
        }
    }

    return track;
}

class Block {
public:
    enum Lacing : u8 {
        None = 0b00,
        XIPH = 0b01,
        FixedSize = 0b10,
        EBML = 0b11,
    };

    u64 track_number() const { return m_track_number; }
    void set_track_number(u64 track_number) { m_track_number = track_number; }
    Optional<AK::Duration> timestamp() const { return m_timestamp; }
    void set_timestamp(AK::Duration timestamp) { m_timestamp = timestamp; }
    Optional<AK::Duration> duration() const { return m_duration; }
    void set_duration(AK::Duration duration) { m_duration = duration; }
    bool only_keyframes() const { return m_only_keyframes; }
    void set_only_keyframes(bool only_keyframes) { m_only_keyframes = only_keyframes; }
    bool invisible() const { return m_invisible; }
    void set_invisible(bool invisible) { m_invisible = invisible; }
    Lacing lacing() const { return m_lacing; }
    void set_lacing(Lacing lacing) { m_lacing = lacing; }
    bool discardable() const { return m_discardable; }
    void set_discardable(bool discardable) { m_discardable = discardable; }
    // The brightest light in the scene in cd/m², from HDR10+ carried alongside the block.
    Optional<float> maximum_scene_luminance() const { return m_maximum_scene_luminance; }
    void set_maximum_scene_luminance(Optional<float> luminance) { m_maximum_scene_luminance = luminance; }
    size_t data_position() const { return m_data_position; }
    size_t data_size() const { return m_data_size; }
    void set_data(size_t position, size_t size)
    {
        m_data_position = position;
        m_data_size = size;
    }
    // The BlockAdditional of BlockAddID 1, which is alpha only where track_has_alpha_in_block_additions() is true.
    struct DataExtent {
        size_t position { 0 };
        size_t size { 0 };
    };
    Optional<DataExtent> alpha_extent() const { return m_alpha_extent; }
    void set_alpha_extent(Optional<DataExtent> extent) { m_alpha_extent = extent; }

private:
    u64 m_track_number { 0 };
    Optional<AK::Duration> m_timestamp;
    Optional<AK::Duration> m_duration;
    bool m_only_keyframes { false };
    bool m_invisible { false };
    Lacing m_lacing { None };
    bool m_discardable { true };
    Optional<float> m_maximum_scene_luminance;
    size_t m_data_position { 0 };
    size_t m_data_size { 0 };
    Optional<DataExtent> m_alpha_extent;
};

class Cluster {
public:
    AK::Duration timestamp() const { return m_timestamp; }
    void set_timestamp(AK::Duration timestamp) { m_timestamp = timestamp; }

private:
    AK::Duration m_timestamp { AK::Duration::zero() };
};

class CueTrackPosition {
public:
    u64 track_number() const { return m_track_number; }
    void set_track_number(u64 track_number) { m_track_number = track_number; }
    size_t cluster_position() const { return m_cluster_position; }
    void set_cluster_position(size_t cluster_position) { m_cluster_position = cluster_position; }
    size_t block_offset() const { return m_block_offset; }
    void set_block_offset(size_t block_offset) { m_block_offset = block_offset; }

private:
    u64 m_track_number { 0 };
    size_t m_cluster_position { 0 };
    size_t m_block_offset { 0 };
};

class CuePoint {
public:
    AK::Duration timestamp() const { return m_timestamp; }
    void set_timestamp(AK::Duration timestamp) { m_timestamp = timestamp; }
    OrderedHashMap<u64, CueTrackPosition>& track_positions() { return m_track_positions; }
    OrderedHashMap<u64, CueTrackPosition> const& track_positions() const { return m_track_positions; }

private:
    AK::Duration m_timestamp = AK::Duration::min();
    OrderedHashMap<u64, CueTrackPosition> m_track_positions;
};

}
