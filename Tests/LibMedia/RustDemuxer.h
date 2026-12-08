/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/SharedMemoryValue.h>
#include <AK/Vector.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCore/File.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/TrackType.h>

// Tests/LibMedia/RustDemuxer/src/lib.rs defines these functions.
extern "C" {
struct LadybirdMediaTestDemuxer;

// What the tests read of a track. Only a video track has color metadata, and only an audio track has a sample
// specification.
struct LadybirdMediaTestTrack {
    u8 type;
    size_t identifier;
    LadybirdMediaColorMetadata color_metadata;
    Audio::SampleSpecification sample_specification;
};

static_assert(sizeof(LadybirdMediaTestTrack) == 104);
static_assert(alignof(LadybirdMediaTestTrack) == 8);
static_assert(offsetof(LadybirdMediaTestTrack, type) == 0);
static_assert(offsetof(LadybirdMediaTestTrack, identifier) == 8);
static_assert(offsetof(LadybirdMediaTestTrack, color_metadata) == 16);
static_assert(offsetof(LadybirdMediaTestTrack, sample_specification) == 72);

using LadybirdMediaTestWriteError = void (*)(void* context, u8 category, u8 const* description, size_t size);
using LadybirdMediaTestReceiveTrack = void (*)(void* context, LadybirdMediaTestTrack const*);
using LadybirdMediaTestReceiveFrame = void (*)(void* context, LadybirdMediaCodedFrame const*);

LadybirdMediaTestDemuxer* ladybird_media_test_demuxer_create(u8 const* data, size_t size, void* error_context, LadybirdMediaTestWriteError);
void ladybird_media_test_demuxer_destroy(LadybirdMediaTestDemuxer*);
bool ladybird_media_test_demuxer_get_tracks_for_type(LadybirdMediaTestDemuxer const*, u8 track_type, void* track_context, LadybirdMediaTestReceiveTrack receive_track, void* error_context, LadybirdMediaTestWriteError);
bool ladybird_media_test_demuxer_get_preferred_track_for_type(LadybirdMediaTestDemuxer const*, u8 track_type, void* track_context, LadybirdMediaTestReceiveTrack receive_track, void* error_context, LadybirdMediaTestWriteError);
bool ladybird_media_test_demuxer_create_context_for_track(LadybirdMediaTestDemuxer*, u8 track_type, size_t identifier, void* error_context, LadybirdMediaTestWriteError);
bool ladybird_media_test_demuxer_get_next_sample_for_track(LadybirdMediaTestDemuxer*, u8 track_type, size_t identifier, void* frame_context, LadybirdMediaTestReceiveFrame, void* error_context, LadybirdMediaTestWriteError);
bool ladybird_media_test_demuxer_seek_to_most_recent_keyframe(LadybirdMediaTestDemuxer*, u8 track_type, size_t identifier, LadybirdMediaDuration timestamp, bool* moved_position, void* error_context, LadybirdMediaTestWriteError);
}

// A track of a RustDemuxer.
class TestTrack {
public:
    struct VideoData {
        Media::ColorMetadata color_metadata;
    };

    struct AudioData {
        Audio::SampleSpecification sample_specification;
    };

    TestTrack() = default;

    explicit TestTrack(LadybirdMediaTestTrack const& track)
        : m_type(static_cast<Media::TrackType>(track.type))
        , m_identifier(track.identifier)
        , m_video_data { Media::color_metadata_from_ffi(track.color_metadata) }
        , m_audio_data { track.sample_specification }
    {
    }

    Media::TrackType type() const { return m_type; }
    size_t identifier() const { return m_identifier; }

    VideoData const& video_data() const
    {
        VERIFY(m_type == Media::TrackType::Video);
        return m_video_data;
    }

    AudioData const& audio_data() const
    {
        VERIFY(m_type == Media::TrackType::Audio);
        return m_audio_data;
    }

private:
    Media::TrackType m_type { Media::TrackType::Unknown };
    size_t m_identifier { 0 };
    VideoData m_video_data;
    AudioData m_audio_data;
};

// The demuxers of MediaServer, which read the media that the tests of the decoders decode.
class RustDemuxer final : public RefCounted<RustDemuxer> {
public:
    enum class SeekResult : u8 {
        MovedPosition,
        KeptCurrentPosition,
    };

    static Media::DecoderErrorOr<NonnullRefPtr<RustDemuxer>> create_from_bytes(ReadonlyBytes data)
    {
        Optional<Media::DecoderError> error;
        auto* demuxer = ladybird_media_test_demuxer_create(data.data(), data.size(), &error, write_error);
        if (demuxer == nullptr)
            return error.release_value();
        return adopt_ref(*new RustDemuxer(demuxer));
    }

    static Media::DecoderErrorOr<NonnullRefPtr<RustDemuxer>> create_from_file(StringView path)
    {
        auto file = TRY(file_result(Core::File::open(path, Core::File::OpenMode::Read)));
        auto data = TRY(file_result(file->read_until_eof()));
        return create_from_bytes(data);
    }

    ~RustDemuxer()
    {
        ladybird_media_test_demuxer_destroy(m_demuxer);
    }

    Media::DecoderErrorOr<Vector<TestTrack>> get_tracks_for_type(Media::TrackType type)
    {
        Vector<TestTrack> tracks;
        Optional<Media::DecoderError> error;
        if (!ladybird_media_test_demuxer_get_tracks_for_type(m_demuxer, to_underlying(type), &tracks, append_track, &error, write_error))
            return error.release_value();
        return tracks;
    }

    Media::DecoderErrorOr<Optional<TestTrack>> get_preferred_track_for_type(Media::TrackType type)
    {
        Vector<TestTrack> tracks;
        Optional<Media::DecoderError> error;
        if (!ladybird_media_test_demuxer_get_preferred_track_for_type(m_demuxer, to_underlying(type), &tracks, append_track, &error, write_error))
            return error.release_value();
        if (tracks.is_empty())
            return Optional<TestTrack> {};
        return tracks.take_first();
    }

    Media::DecoderErrorOr<void> create_context_for_track(TestTrack const& track)
    {
        Optional<Media::DecoderError> error;
        if (!ladybird_media_test_demuxer_create_context_for_track(m_demuxer, to_underlying(track.type()), track.identifier(), &error, write_error))
            return error.release_value();
        return {};
    }

    Media::DecoderErrorOr<Media::CodedFrame> get_next_sample_for_track(TestTrack const& track)
    {
        Optional<Media::CodedFrame> frame;
        Optional<Media::DecoderError> error;
        if (!ladybird_media_test_demuxer_get_next_sample_for_track(m_demuxer, to_underlying(track.type()), track.identifier(), &frame, copy_frame, &error, write_error))
            return error.release_value();
        return frame.release_value();
    }

    Media::DecoderErrorOr<SeekResult> seek_to_most_recent_keyframe(TestTrack const& track, AK::Duration timestamp)
    {
        bool moved_position = false;
        Optional<Media::DecoderError> error;
        if (!ladybird_media_test_demuxer_seek_to_most_recent_keyframe(m_demuxer, to_underlying(track.type()), track.identifier(), AK::SharedMemoryCodec<AK::Duration>::encode(timestamp), &moved_position, &error, write_error))
            return error.release_value();
        return moved_position ? SeekResult::MovedPosition : SeekResult::KeptCurrentPosition;
    }

private:
    explicit RustDemuxer(LadybirdMediaTestDemuxer* demuxer)
        : m_demuxer(demuxer)
    {
    }

    template<typename T>
    static Media::DecoderErrorOr<T> file_result(ErrorOr<T> result)
    {
        if (result.is_error())
            return Media::DecoderError::format(Media::DecoderErrorCategory::IO, "{}", result.error());
        return result.release_value();
    }

    static void write_error(void* context, u8 category, u8 const* description, size_t size)
    {
        auto& error = *static_cast<Optional<Media::DecoderError>*>(context);
        error = Media::DecoderError::with_description(static_cast<Media::DecoderErrorCategory>(category), ByteString { ReadonlyBytes { description, size } });
    }

    static void append_track(void* context, LadybirdMediaTestTrack const* track)
    {
        auto& tracks = *static_cast<Vector<TestTrack>*>(context);
        tracks.append(TestTrack { *track });
    }

    static void copy_frame(void* context, LadybirdMediaCodedFrame const* ffi_frame)
    {
        auto to_bytes = [](LadybirdMediaBytes bytes) { return ReadonlyBytes { bytes.data, bytes.size }; };
        auto to_duration = [](LadybirdMediaDuration duration) { return AK::SharedMemoryCodec<AK::Duration>::decode(duration).value(); };

        Media::CodedFrame::BorrowedData data { .data = to_bytes(ffi_frame->data), .new_codec_configuration = {}, .alpha_data = to_bytes(ffi_frame->alpha_data) };
        if (ffi_frame->has_new_codec_configuration)
            data.new_codec_configuration = to_bytes(ffi_frame->new_codec_configuration);
        auto borrowed_frame = Media::CodedFrame::borrowing(ffi_frame->codec_id, to_duration(ffi_frame->presentation_timestamp), to_duration(ffi_frame->decode_timestamp), to_duration(ffi_frame->duration), ffi_frame->flags, data);
        borrowed_frame.set_leading_discard(to_duration(ffi_frame->leading_discard));
        borrowed_frame.set_trailing_discard(to_duration(ffi_frame->trailing_discard));
        if (ffi_frame->maximum_scene_luminance > 0)
            borrowed_frame.set_maximum_scene_luminance(ffi_frame->maximum_scene_luminance);

        auto& frame = *static_cast<Optional<Media::CodedFrame>*>(context);
        frame = borrowed_frame;
    }

    LadybirdMediaTestDemuxer* m_demuxer;
};
