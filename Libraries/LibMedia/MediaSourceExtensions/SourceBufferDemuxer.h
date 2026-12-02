/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/ConditionVariable.h>
#include <AK/FixedArray.h>
#include <AK/Mutex.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibMedia/ContainerID.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/Export.h>
#include <LibMedia/TimeRanges.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/CodedFrame.h>

namespace Media::MediaSourceExtensions {

// SourceBufferDemuxer stores the coded frames of every track of a SourceBuffer and implements the Demuxer
// interface so that it can be used as a media source for PlaybackManager's data providers. It is shared between
// the SourceBuffer's track buffers (which write frames) and PlaybackManager (which reads them).
class MEDIA_API SourceBufferDemuxer final : public Media::Demuxer {
public:
    struct EarliestEvictableGroup {
        AK::Duration presentation_timestamp;
        size_t bytes_freed_by_evicting_through_this_group { 0 };
    };

    struct LatestEvictableFrame {
        AK::Duration presentation_timestamp;
        AK::Duration decode_timestamp;
        size_t byte_count { 0 };
    };

    struct FrameRun {
        Vector<Media::CodedFrame> frames;
        AK::Duration presentation_start;
        AK::Duration highest_presentation_start;
        AK::Duration presentation_end;
    };

    // The cursor advances one frame at a time until something displaces it, in which case the codec
    // configuration to decode from must be resolved rather than carried over from the previous frame.
    enum class CursorContinuity : u8 {
        Continuous,
        Jumped,
        NeedsReanchoring,
    };

    // Where a track's reads continue from in its runs.
    struct Cursor {
        size_t run { 0 };
        size_t frame { 0 };
        CursorContinuity continuity { CursorContinuity::Continuous };
        Optional<AK::Duration> presentation_timestamp;
    };

    // Defers internal bookkeeping until this goes out of scope to avoid unnecessary work.
    class MEDIA_API ChangeBatch {
        AK_MAKE_NONCOPYABLE(ChangeBatch);
        AK_MAKE_NONMOVABLE(ChangeBatch);

    public:
        explicit ChangeBatch(RefPtr<SourceBufferDemuxer>);
        ~ChangeBatch();

    private:
        RefPtr<SourceBufferDemuxer> m_demuxer;
    };

    explicit SourceBufferDemuxer(Vector<Media::Track> const&);
    virtual ~SourceBufferDemuxer() override;

    Media::TimeRanges track_buffer_ranges(Media::Track const&) const;
    Vector<Media::TrackBufferedRanges> track_buffered_ranges() const;
    static constexpr Media::BufferedRangesPolicy buffered_ranges_policy() { return Media::BufferedRangesPolicy::AllTracks; }

    // Every buffered frame is charged its own storage in addition to its data.
    static constexpr size_t buffered_bytes_per_frame = 128;
    Media::TimeRanges buffered_ranges() const;
    AK::Duration highest_presentation_timestamp(Media::Track const&) const;

    void add_coded_frame(Media::Track const&, Media::CodedFrame);
    void carry_codec_configuration_of_dropped_frame(Media::Track const&, Media::CodedFrame const&);
    void remove_coded_frames_and_dependants_in_range(Media::Track const&, AK::Duration start, AK::Duration end);
    Optional<AK::Duration> remove_coded_frames_and_dependants_in_range_returning_presentation_timestamp_at(Media::Track const&, AK::Duration start, AK::Duration end, Optional<AK::Duration> last_decode_timestamp);

    size_t total_bytes(Media::Track const&) const;

    size_t evictable_bytes_when_taking_all_earliest_frames(Media::Track const&, AK::Duration current_time) const;
    // The groups are listed in the order that eviction takes them, until evicting them would free the wanted bytes.
    Vector<EarliestEvictableGroup> earliest_evictable_groups(Media::Track const&, AK::Duration current_time, size_t wanted_bytes) const;
    size_t take_earliest_groups(Media::Track const&, size_t group_count);

    // The frames are listed in the order that eviction takes them, until evicting them would free the wanted bytes.
    Vector<LatestEvictableFrame> latest_evictable_frames(Media::Track const&, AK::Duration current_time, size_t wanted_bytes) const;
    size_t take_latest_frames(Media::Track const&, size_t frame_count);

    void set_reached_end_of_stream();
    void clear_reached_end_of_stream();

    // The container of the media segments that are appended, which a change of type can change.
    void set_container_id(Media::ContainerID);

    virtual Media::DecoderErrorOr<void> create_context_for_track(Media::Track const&) override;
    virtual Media::DecoderErrorOr<Vector<Media::Track>> get_tracks_for_type(Media::TrackType) override;
    virtual Media::DecoderErrorOr<Optional<Media::Track>> get_preferred_track_for_type(Media::TrackType) override;
    virtual Media::DecoderErrorOr<Media::CodedFrame> get_next_sample_for_track(Media::Track const&) override;
    virtual String name() const override;
    virtual AK::Duration select_fast_seek_target_for_track(Media::Track const&, AK::Duration target, Media::SeekMode) override;
    virtual Media::DecoderErrorOr<Media::DemuxerSeekResult> seek_to_most_recent_keyframe(Media::Track const&, AK::Duration, Media::DemuxerSeekOptions) override;
    virtual Media::DecoderErrorOr<AK::Duration> duration_of_track(Media::Track const&) override;
    virtual Media::DecoderErrorOr<AK::Duration> total_duration() override;

    virtual Media::DemuxerScanState const& scan_state() const LIFETIME_BOUND override;
    virtual void set_scan_state_change_handler(ScanStateChangeHandler) override;

    virtual void set_blocking_reads_aborted_for_track(Media::Track const&) override;
    virtual void reset_blocking_reads_aborted_for_track(Media::Track const&) override;
    virtual void set_read_blocked_change_handler_for_track(Media::Track const&, Media::ReadBlockedChangeHandler) override;

private:
    struct TrackData {
        AK_ALLOC_WITH_KMALLOC;

        explicit TrackData(Media::Track const& track)
            : track(track)
        {
        }

        Media::Track track;

        Vector<FrameRun> runs;
        bool runs_need_reordering { false };
        Cursor cursor;
        // The presentation time that reads have reached in the buffered ranges, which a read may only move past
        // within the range that contains it. Seeking sets it to the seek's target.
        Optional<AK::Duration> read_anchor;
        // What the consumer was given and may still hold since the last seek.
        Optional<AK::Duration> highest_delivered_presentation_end;
        bool delivered_end_of_stream { false };

        Optional<size_t> run_ending_with_last_appended_frame;
        Optional<FixedArray<u8>> last_delivered_codec_configuration;
        Optional<FixedArray<u8>> last_appended_codec_configuration;
        Optional<FixedArray<u8>> codec_configuration_of_dropped_frame;

        Media::TimeRanges track_buffer_ranges;
        AK::Duration track_buffer_ranges_maximum_gap;
        Vector<Media::TimeRanges::Range> frame_intervals_to_add_to_ranges;
        bool track_buffer_ranges_need_rebuild { false };
        AK::Duration maximum_frame_duration;
        size_t frames_at_maximum_duration { 0 };
        size_t total_bytes { 0 };
        Atomic<bool> aborted { false };
        Media::ReadBlockedChangeHandler read_blocked_change_handler;
        Optional<AK::Duration> blocked_seek_target;
        bool read_is_blocked { false };
    };

    enum class ReadProgress : u8 {
        FrameAtCursor,
        Aborted,
        EndOfStream,
        Blocked,
    };

    TrackData& track_data(Media::Track const&);
    TrackData const& track_data(Media::Track const&) const;

    static bool contributes_to_buffered_ranges(TrackData const&);
    static AK::Duration maximum_time_range_gap(TrackData const&);
    static bool is_within_start_gap_allowance(AK::Duration timestamp, AK::Duration first_data_start);
    static void bring_track_buffer_ranges_up_to_date(TrackData&);
    static void count_frame_duration(TrackData&, AK::Duration);
    static void decrement_frames_with_maximum_duration(TrackData&, size_t count);
    static Optional<ReadonlyBytes> codec_configuration_at_position(TrackData const&, size_t run_index, size_t frame_index);
    // The frames that eviction leaves in place, so that playback and any reader, including one that has yet to
    // seek or is about to seek, keep the data they read next.
    struct ProtectedPresentationRange {
        AK::Duration start;
        AK::Duration end;
    };
    ProtectedPresentationRange protected_presentation_range_while_locked(TrackData const&, AK::Duration current_time) const;
    template<typename Callback>
    static void for_each_earliest_evictable_group(TrackData const&, AK::Duration protected_start, Callback);
    static bool run_ends_at_last_appended_frame(TrackData const&, size_t run_index);
    static void note_delivered_frame(TrackData&, Media::CodedFrame const&);
    static void note_cursor_jumped(Cursor&);
    static size_t first_run_starting_at_or_after(TrackData const&, AK::Duration presentation_start);
    static void note_run_start_changed(TrackData&, size_t run_index);
    static void restore_run_order(TrackData&);
    static void verify_runs_are_ordered_around_index(TrackData const&, size_t run_index);
    static void split_run(TrackData&, size_t run_index, size_t split_at, FixedArray<u8> codec_configuration_before_tail);
    static bool removed_frames_overlap_group_of_pictures_being_read(FrameRun const& cursor_run, size_t cursor_frame_index, size_t first_removed_frame_index, size_t removed_frame_count);
    size_t erase_frames_and_dependants(TrackData&, size_t run_index, size_t first_frame, size_t minimum_frame_count);
    Optional<size_t> find_run_to_play_from_while_locked(TrackData const&, AK::Duration) const;
    bool move_cursor_to_presentation_time_while_locked(TrackData const&, Cursor&, AK::Duration) const;
    bool continue_into_next_run_while_locked(TrackData const&, Cursor&) const;
    ReadProgress advance_cursor_to_next_readable_frame_while_locked(TrackData const&, Cursor&);
    static void set_read_is_blocked_while_locked(TrackData&, bool);
    void unblock_reads_that_can_progress_while_locked();

    static void extend_run_bounds_for_frame(FrameRun&, Media::CodedFrame const&);
    static void recalculate_run_bounds(FrameRun&);
    static Optional<ReadonlyBytes> codec_configuration_after_frame_prefix(FrameRun const&, size_t frame_count);

    Vector<Media::TrackBufferedRanges> track_buffered_ranges_while_locked() const;
    Media::DemuxerScanState scan_state_while_locked() const;
    AK::Duration highest_end_time_while_locked() const;
    bool may_read_frame_while_locked(TrackData const&, Media::CodedFrame const&) const;
    void buffered_data_changed_while_locked();
    void publish_buffered_data_changes_while_locked();
    void queue_scan_state_change_dispatch_while_locked();

    Vector<NonnullOwnPtr<TrackData>> m_tracks;

    mutable Mutex m_mutex;
    Optional<Media::ContainerID> m_container_id;
    ConditionVariable m_data_changed { m_mutex };
    bool m_reached_end_of_stream { false };

    // The ranges in which every audio and video track has data, which bound what reads may deliver.
    Media::TimeRanges m_buffered_ranges;

    bool m_in_change_batch { false };
    bool m_has_unpublished_changes { false };

    // Owned by the thread that installed the change handler; mutated only via its event loop.
    Media::DemuxerScanState m_scan_state;
    ScanStateChangeHandler m_scan_state_change_handler;
    // Guarded by m_mutex, so that track buffer mutations may move off the main thread.
    Core::EventLoop* m_scan_state_change_handler_event_loop { nullptr };
    bool m_scan_state_change_dispatch_pending { false };
    // Reported, then reset, by the next scan state change dispatch.
    Media::TimeRanges m_invalidated_ranges;
    Vector<Media::TimeRanges::Range> m_frame_intervals_to_invalidate;
};

}
