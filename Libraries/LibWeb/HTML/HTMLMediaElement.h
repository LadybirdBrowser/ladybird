/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16View.h>
#include <AK/Variant.h>
#include <LibCompositing/Video/VideoFrameHold.h>
#include <LibCore/Forward.h>
#include <LibGC/Function.h>
#include <LibGC/RootVector.h>
#include <LibGfx/Rect.h>
#include <LibJS/Forward.h>
#include <LibMedia/Forward.h>
#include <LibMedia/SeekMode.h>
#include <LibMedia/VideoSinkHandle.h>
#include <LibMediaClient/Forward.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/MediaControls.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/Page/ScreenWakeLockHandle.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Bindings {

enum class CanPlayTypeResult : u8;

}

namespace Web::Internals {

class Internals;

}

namespace Web::HTML {

using MediaProvider = Variant<Empty, GC::Ref<MediaCapture::MediaStream>, GC::Ref<MediaSourceExtensions::MediaSource>, GC::Ref<FileAPI::Blob>>;

class HTMLMediaElement : public HTMLElement {
    WEB_WRAPPABLE(HTMLMediaElement, HTMLElement);

    // NB: This is the first member, so that it starts right after the HTMLElement base, where libweb_rust finds it, see
    //     Rust/src/html/media.rs. The getter of currentTime sets the official playback position, so it is mutable.
    mutable DOM::RustFFI::MediaCore m_media_core {
        .current_src = {},
        .official_playback_position = 0,
        .official_playback_position_task_generation = 0,
        .default_playback_start_position = 0,
        .duration = NAN,
        .default_playback_rate = 1.0,
        .playback_rate = 1.0,
        .volume = 1.0,
        .flags = DOM::RustFFI::MEDIA_INITIAL_FLAGS,
        .source_selection_wait_count = 0,
        .source_candidate = {},
        .node_before_pointer = {},
        .source_selection = 0,
        .network_state = DOM::RustFFI::NETWORK_EMPTY,
        .ready_state = DOM::RustFFI::HAVE_NOTHING,
        .error_code = DOM::RustFFI::MEDIA_ERROR_NONE,
    };

public:
    static bool rust_media_step(DOM::Node*, DOM::RustFFI::MediaStep, double argument);
    static double rust_media_position(DOM::Node*, DOM::RustFFI::MediaPosition);
    static void rust_queue_media_element_task(DOM::Node*, DOM::RustFFI::MediaTask, u64 argument);

    // NB: A move runs no children changed steps, so the move algorithm reports these instead.
    void child_moved_out(DOM::Node const& child, GC::Ptr<DOM::Node> old_previous_sibling);
    void child_moved_in();

    virtual ~HTMLMediaElement() override;

    virtual bool is_focusable() const override
    {
        return meets_focusable_area_rendering_requirements();
    }

    void queue_a_media_element_task(GC::Ref<GC::Function<void(HTMLMediaElement&)>>);
    Task::Source media_element_event_task_source() const { return m_media_element_event_task_source.source; }

    void cancel_the_fetching_process();
    bool is_fetching() const;

    GC::Ptr<MediaError> error() const { return m_error; }
    static constexpr size_t error_offset() { return offsetof(HTMLMediaElement, m_error); }
    void set_decoder_error(Utf16String error_message);

    Utf16String const& current_src() const { return m_media_core.current_src; }

    MediaProvider src_object() const;
    WebIDL::ExceptionOr<void> set_src_object(MediaProvider);

    enum class NetworkState : u8 {
        Empty,
        Idle,
        Loading,
        NoSource,
    };
    NetworkState network_state() const { return static_cast<NetworkState>(m_media_core.network_state); }

    [[nodiscard]] GC::Ref<TimeRanges> buffered() const;
    [[nodiscard]] GC::Ref<TimeRanges> played() const;
    [[nodiscard]] GC::Ref<TimeRanges> seekable() const;

    Bindings::CanPlayTypeResult can_play_type(Utf16View type) const;

    enum class ReadyState : u8 {
        HaveNothing,
        HaveMetadata,
        HaveCurrentData,
        HaveFutureData,
        HaveEnoughData,
    };
    ReadyState ready_state() const { return static_cast<ReadyState>(m_media_core.ready_state); }
    // https://html.spec.whatwg.org/multipage/media.html#blocked-media-element
    bool blocked() const { return ready_state() <= ReadyState::HaveCurrentData; }
    bool stalled() const;

    bool seeking() const { return has_media_flag(DOM::RustFFI::MEDIA_SEEKING); }

    WebIDL::ExceptionOr<void> load();

    double current_time() const;
    void set_current_time(double);
    void fast_seek(double);
    void seek_from_media_controls(double);

    double current_playback_position() const;
    void set_official_playback_position(double);
    double earliest_possible_position() const;

    // FIXME: Handle unbounded media resources.
    double duration() const { return m_media_core.duration; }
    JS::Object* get_start_date(JS::Object& relevant_global_object) const;
    bool show_poster() const { return has_media_flag(DOM::RustFFI::MEDIA_SHOW_POSTER); }
    bool paused() const { return has_media_flag(DOM::RustFFI::MEDIA_PAUSED); }
    bool ended() const { return has_media_flag(DOM::RustFFI::MEDIA_ENDED); }
    // https://html.spec.whatwg.org/multipage/media.html#potentially-playing
    bool potentially_playing() const { return !paused() && !ended() && !error() && !blocked(); }
    void play(GC::Ref<WebIDL::Promise>);
    void play_from_user_interaction();
    void pause();

    double volume() const { return m_media_core.volume; }
    WebIDL::ExceptionOr<void> set_volume(double);

    // NB: A MediaStream is not seekable, so both rates are 1.0 while one plays.
    //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    double default_playback_rate() const { return has_media_stream_provider() ? 1.0 : m_media_core.default_playback_rate; }
    void set_default_playback_rate(double);

    double playback_rate() const { return has_media_stream_provider() ? 1.0 : m_media_core.playback_rate; }
    WebIDL::ExceptionOr<void> set_playback_rate(double);

    bool muted() const { return has_media_flag(DOM::RustFFI::MEDIA_MUTED); }
    void set_muted(bool);

    void toggle_fullscreen();

    double effective_media_volume() const;
    bool is_playing_audio() const { return has_media_flag(DOM::RustFFI::MEDIA_IS_PLAYING_AUDIO); }

    GC::Ref<AudioTrackList> audio_tracks() const { return *m_audio_tracks; }
    GC::Ref<VideoTrackList> video_tracks() const { return *m_video_tracks; }

    GC::Ptr<MediaSourceExtensions::MediaSource> attached_media_source() const { return m_attached_media_source; }
    GC::Ref<TextTrackList> text_tracks() const { return *m_text_tracks; }
    enum class TimeMarchesOnReason : u8 {
        NormalPlayback,
        Other,
    };
    void time_marches_on(TimeMarchesOnReason = TimeMarchesOnReason::NormalPlayback);
    void queue_time_update_event_if_due();

    void text_track_cue_or_text_track_removed();

    void set_audio_track_enabled(AudioTrack&, bool);

    void set_selected_video_track(GC::Ptr<HTML::VideoTrack> video_track);

    // Playback follows the state of the tracks in the element's lists. Callers fire the lists' events.
    void add_audio_track(AudioTrack&);
    void remove_audio_track(AudioTrack&);
    void add_video_track(VideoTrack&);
    void remove_video_track(VideoTrack&);

    void add_current_video_sink();
    enum class DocumentWasLaidOut {
        No,
        Yes,
    };
    void sync_video_sink_ticking(DocumentWasLaidOut = DocumentWasLaidOut::Yes) const;
    void video_sink_ticking_inputs_changed();
    void detach_video_sink_edge();

    GC::Ref<TextTrack> add_text_track(Bindings::TextTrackKind kind, Utf16String const& label, Utf16String const& language);

    void update_ready_state();

    void set_duration(Badge<MediaSourceExtensions::MediaSource>, double duration, double playback_position_before_the_change) { set_duration(duration, playback_position_before_the_change); }
    void media_source_metadata_available(Badge<MediaSourceExtensions::SourceBuffer>) { on_metadata_parsed(SourceType::Local); }

    MediaClient::RemotePlaybackManager& playback_manager()
    {
        VERIFY(m_playback_manager);
        return *m_playback_manager;
    }

    bool should_expose_user_interface() const;
    void update_controls();
    void update_screen_wake_lock();
    void media_element_for_controls_changed();
    void set_picture_in_picture_window_controls_in_use(bool);

    // The statistics overlay describes how the media is decoded and played, for people diagnosing playback.
    bool is_showing_statistics() const { return m_is_showing_statistics; }
    void set_showing_statistics(bool);
    // The playback describes itself at an interval to the controls that listen, for their statistics. These may be a
    // Picture-in-Picture player's controls rather than this element's own.
    void add_playback_debug_info_listener(MediaControls&);
    void remove_playback_debug_info_listener(MediaControls&);

    CORSSettingAttribute crossorigin() const { return m_crossorigin; }

    Optional<Media::VideoSinkHandle> video_sink_handle() const;
    Optional<Compositing::CapturedVideoFrame> capture_current_video_frame() const;
    bool media_data_is_cors_cross_origin() const;

    struct VideoFrameCounts {
        u64 presented { 0 };
        u64 dropped { 0 };

        VideoFrameCounts operator+(VideoFrameCounts const& other) const { return { presented + other.presented, dropped + other.dropped }; }
        VideoFrameCounts operator-(VideoFrameCounts const& other) const { return { presented - other.presented, dropped - other.dropped }; }
        VideoFrameCounts& operator+=(VideoFrameCounts const& other) { return *this = *this + other; }
    };
    VideoFrameCounts video_frame_counts() const;
    VideoFrameCounts video_frame_counts_since_last_load() const { return video_frame_counts() - m_video_frame_counts_at_last_load; }

    struct PresentedVideoFrame {
        u64 presented_frames { 0 };
        AK::Duration media_time;
        MonotonicTime presentation_time;
        u32 width { 0 };
        u32 height { 0 };
    };
    Optional<PresentedVideoFrame> hold_presented_video_frame_for_callbacks();
    void release_presented_video_frame_held_for_callbacks();
    virtual void request_rendering_update_for_video_frame_callbacks() { }

    virtual void update_representation() { }

protected:
    explicit HTMLMediaElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void finalize() override;
    virtual void visit_edges(Cell::Visitor&) override;

    virtual WebIDL::ExceptionOr<void> cloned(DOM::Node&, bool) const override;
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void removed_from(IsSubtreeRoot, DOM::Node* old_ancestor, DOM::Node& old_root) override;
    virtual void adopted_from(DOM::Document&) override;
    virtual void children_changed(ChildrenChangedMetadata const& metadata) override;

private:
    bool has_playback_debug_info_listener() const;
    void install_playback_debug_info_reporter();

    bool has_media_flag(u32 flag) const { return m_media_core.flags & flag; }
    void set_media_flag(u32 flag, bool value) const
    {
        if (value)
            m_media_core.flags |= flag;
        else
            m_media_core.flags &= ~flag;
    }
    void set_error(GC::Ptr<MediaError>);

    friend class Web::Internals::Internals;

    class ActiveVideoSink;
    struct RemoteFetchData;

    struct EntireResource { };
    struct UntilEnd {
        u64 first;
    };
    using ByteRange = Variant<EntireResource, UntilEnd>;

    WebIDL::ExceptionOr<void> load_element();
    void load_assigned_media_provider_object();
    void load_src_attribute();
    bool fetch_source_candidate();
    void end_source_selection();
    void promote_current_resource_selection_to_explicit();

    void load_url_resource(URL::URL const&, GC::Ref<GC::Function<void(Utf16String)>> failure_callback);
    void load_remote_resource(ByteRange const&);
    void load_local_resource(MediaProvider const&, GC::Ref<GC::Function<void(Utf16String)>> failure_callback);
    bool preload_attribute_is_in_none_state() const;
    bool preload_attribute_is_in_automatic_state() const;
    bool should_suspend_the_download() const;
    void update_download_suspension();
    void stop_suspending_the_download_after_first_frame();
    void stop_suspending_the_download_after_a_track_change();
    bool should_wait_for_an_implementation_defined_event_before_fetching_the_resource() const;
    void wait_for_an_implementation_defined_event_before_fetching_the_resource(u32 fetch_generation);
    void continue_fetching_the_resource_after_an_implementation_defined_event();
    void run_remote_mode_resource_fetch_steps(ByteRange, u32 fetch_generation);

    void add_current_video_sink(Media::VideoSinkHandle);
    void release_active_video_sink();

    Optional<Utf16String> verify_response_or_get_failure_reason(GC::Ref<Fetch::Infrastructure::ResponseView>, ByteRange const&);
    bool should_hold_screen_wake_lock() const;

    void handle_data_request(Optional<u64> offset);

    void set_up_playback_manager_for_remote();
    void set_up_playback_manager_for_local(GC::Ref<GC::Function<void(Utf16String)>> failure_callback);
    void listen_for_playback_manager_errors();
    void handle_playback_manager_error(Media::DecoderError&&);
    enum class FetchingStatus : u8 {
        Ongoing,
        Complete,
        Interrupted,
    };
    void process_media_data(FetchingStatus);
    void maybe_complete_remote_fetch();
    void queue_interrupted_fetch_steps();

    enum class SourceType : u8 {
        Remote,
        Local,
    };

    void handle_media_source_failure(Span<GC::Ref<WebIDL::Promise>> promises, Utf16String error_message);
    void forget_media_resource_specific_tracks();
    void detach_attached_media_source();
    void set_ready_state(ReadyState);

    void on_audio_track_added(Media::Track const&);
    void on_video_track_added(Media::Track const&);
    void on_media_stream_track_added(Media::Track const&, Utf16String const& media_stream_track_id);
    void on_media_stream_track_removed(u64 track_identifier);
    void on_media_stream_active_change(bool active);
    void on_metadata_parsed(SourceType);
    void on_playback_manager_state_change();
    void on_playback_manager_seek_decided(Media::SeekDecision);
    void upon_current_playback_position_possibly_changed();
    void start_or_stop_playback_position_update_timer();
    void play_element();
    void pause_element();
    void seek_element(double playback_position);
    void finish_seeking_element();
    void update_audio_play_state();
    void set_show_poster(bool);
    void set_paused(bool);
    void set_seeking(bool);
    void set_duration(double, Optional<double> playback_position_before_the_change = {});
    void update_ended_attribute();

    void update_volume();
    void attach_selected_video_track_sink(Media::Track const&);
    void update_playback_of_audio_track(AudioTrack const&, bool enabled);
    void select_video_track(GC::Ptr<VideoTrack>);

    bool video_sink_should_tick(DocumentWasLaidOut) const;
    virtual bool is_shown_elsewhere() const { return false; }
    virtual HTMLMediaElement& media_element_for_controls() { return *this; }

    // Mirrors what PlaybackManager was last told. A freshly reserved sink is undecided, and leaves its input unstarted
    // until the first decision.
    mutable Optional<bool> m_video_sink_is_ticking;
    void note_frame_captured() const;

    bool is_eligible_for_autoplay() const;
    bool is_allowed_to_play() const;

    void set_network_state(NetworkState);
    void set_delaying_the_load_event(bool);
    bool should_be_kept_alive() const;
    void update_pending_activity();

    void upon_has_ended_playback_possibly_changed();
    void reached_end_of_media_playback();

    void dispatch_time_update_event();

    GC::RootVector<GC::Ref<WebIDL::Promise>> take_pending_play_promises();
    void resolve_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises);
    void reject_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises, GC::Ref<WebIDL::DOMException> error);

    // https://html.spec.whatwg.org/multipage/media.html#reject-pending-play-promises
    template<typename ErrorType>
    void reject_pending_play_promises(ReadonlySpan<GC::Ref<WebIDL::Promise>> promises, Utf16String message)
    {
        auto& realm = document().relevant_settings_object().realm();

        auto error = ErrorType::create(realm, move(message));
        reject_pending_play_promises(promises, error);
    }

    // https://html.spec.whatwg.org/multipage/media.html#media-element-event-task-source
    UniqueTaskSource m_media_element_event_task_source;

    // NB: The media element tasks that haven't run yet, in the order they were queued, so that they can follow the
    //     element when it's adopted into another document.
    struct PendingMediaElementTask {
        u64 key { 0 };
        TaskID task_id;
        GC::Ref<GC::Function<void(HTMLMediaElement&)>> steps;
    };
    void queue_pending_media_element_task(PendingMediaElementTask&);
    void requeue_pending_media_element_tasks();
    Vector<PendingMediaElementTask> m_pending_media_element_tasks;
    u64 m_next_media_element_task_key { 0 };

    // https://html.spec.whatwg.org/multipage/media.html#dom-media-error
    GC::Ptr<MediaError> m_error;

    // https://html.spec.whatwg.org/multipage/media.html#dom-media-crossorigin
    CORSSettingAttribute m_crossorigin { CORSSettingAttribute::NoCORS };

    // https://html.spec.whatwg.org/multipage/media.html#assigned-media-provider-object
    MediaProvider m_assigned_media_provider_object;
    // NB: What the element's attributes do while a MediaStream is its provider applies from when it is assigned, before
    //     the resource selection algorithm gets to it. https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    bool has_media_stream_provider() const { return has_media_flag(DOM::RustFFI::MEDIA_HAS_MEDIA_STREAM_PROVIDER); }

    // https://w3c.github.io/media-source/#mediasource-attach
    // NB: Unlike the assigned media provider object, this is also set when a MediaSource is attached through a blob
    //     URL — so that the media element load algorithm can detach it.
    GC::Ptr<MediaSourceExtensions::MediaSource> m_attached_media_source;

    // The current playback position as of the last possible-change check; empty until the first check
    // for each media resource.
    Optional<double> m_last_known_current_playback_position;

    // https://html.spec.whatwg.org/multipage/media.html#timeline-offset
    Optional<AK::UnixDateTime> m_timeline_offset;

    // https://html.spec.whatwg.org/multipage/media.html#list-of-pending-play-promises
    Vector<GC::Ref<WebIDL::Promise>> m_pending_play_promises;

    // https://html.spec.whatwg.org/multipage/media.html#dom-media-audiotracks
    GC::Ptr<AudioTrackList> m_audio_tracks;

    // https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
    GC::Ptr<VideoTrackList> m_video_tracks;

    // https://html.spec.whatwg.org/multipage/media.html#dom-media-texttracks
    GC::Ptr<TextTrackList> m_text_tracks;

    // https://html.spec.whatwg.org/multipage/media.html#delaying-the-load-event-flag
    Optional<DOM::DocumentLoadEventDelayer> m_delaying_the_load_event;

    Optional<MonotonicTime> m_last_time_update_event_time;

    Optional<MonotonicTime> m_last_progress_event_time;

    GC::Ptr<DOM::DocumentObserver> m_document_observer;

    OwnPtr<RemoteFetchData> m_remote_fetch_data;
    u32 m_current_fetch_generation { 0 };
    mutable bool m_video_frame_was_recently_captured { false };

    bool m_is_showing_statistics { false };

    OwnPtr<MediaClient::RemotePlaybackManager> m_playback_manager;
    OwnPtr<MediaStreamPlayback> m_media_stream_playback;
    GC::Ptr<GC::Function<void(Utf16String)>> m_playback_manager_failure_callback;

    RefPtr<Core::Timer> m_playback_position_update_timer;
    GC::Ptr<VideoTrack> m_selected_video_track;
    OwnPtr<ActiveVideoSink> m_active_video_sink;
    VideoFrameCounts m_frame_counts_of_released_video_sinks;
    VideoFrameCounts m_video_frame_counts_at_last_load;
    mutable RefPtr<Core::Timer> m_video_frame_capture_keepalive_timer;
    Optional<ScreenWakeLockHandle> m_screen_wake_lock;

    OwnPtr<MediaControls> m_controls;
};

}

GC_UNTRACED_CAPTURE(Web::HTML::HTMLMediaElement::EntireResource);

GC_UNTRACED_CAPTURE(Web::HTML::HTMLMediaElement::UntilEnd);
