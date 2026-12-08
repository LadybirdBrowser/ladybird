/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/ConditionVariable.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Vector.h>
#include <LibAudio/AudioClientEndpoint.h>
#include <LibAudio/AudioDevices.h>
#include <LibAudio/AudioServerEndpoint.h>
#include <LibAudio/Export.h>
#include <LibAudio/OutputSession.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibAudio/PlaybackStream.h>
#include <LibAudio/RecordStream.h>
#include <LibAudio/RecordStreamFailure.h>
#include <LibAudio/SharedAudioFrameRing.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibThreading/Thread.h>

namespace Audio {

class RemotePlaybackStream;
class RemoteRecordStream;

// A process's connection to the AudioServer, with the one pump thread that keeps every stream's ring filled.
class AUDIO_API ClientConnection final
    : public IPC::ConnectionToServer<AudioClientEndpoint, AudioServerEndpoint>
    , public AudioClientEndpoint {
    C_OBJECT_ABSTRACT(ClientConnection);

public:
    using TransportCallback = Function<void(ErrorOr<NonnullOwnPtr<IPC::Transport>>)>;
    // The factory reaches the Browser, which brokers the connection. It may answer before it returns, or later on this
    // thread.
    using TransportFactory = Function<void(TransportCallback)>;
    static void set_transport_factory(TransportFactory);
    static bool has_transport_factory();
    // The process's connection, established on first use and replaced after it dies. Every request made while it is
    // being established is answered by that one attempt, in the order the requests were made.
    using AcquisitionCallback = Function<void(ErrorOr<NonnullRefPtr<ClientConnection>>)>;
    static void acquire_asynchronously(AcquisitionCallback);
    // Fails unless the connection exists or the factory answers before it returns.
    static ErrorOr<NonnullRefPtr<ClientConnection>> acquire();
    // Whether a capture waits on the server for its device, which another capture of the same device would join.
    static bool capture_is_pending_for_testing();
    static size_t capture_stream_count_for_testing();

    explicit ClientConnection(NonnullOwnPtr<IPC::Transport>);
    virtual ~ClientConnection() override;

    Core::EventLoop& event_loop() { return m_event_loop; }

    // Resolves once the server reports the device format; rejects if it cannot open a device or dies first. The stream
    // keeps its session, as does its creation until then.
    NonnullRefPtr<PlaybackStream::CreatePromise> create_stream(OutputState, u32 target_latency_ms, NonnullRefPtr<OutputSession>, PlaybackStream::AudioDataRequestCallback);
    void session_rebound(Badge<OutputSession>, u64 session_id, PlaybackGroupId);
    void session_destroyed(Badge<OutputSession>, u64 session_id);

    enum class StreamRequest : u8 {
        Resume,
        Drain,
        Discard,
    };
    // Control thread. on_complete runs here when the server reports the request done or the connection dies, with the
    // stream if it is still alive; it holds no reference to the stream.
    using RequestCompletion = Function<void(RemotePlaybackStream*)>;
    void send_request(Badge<RemotePlaybackStream>, u64 stream_id, StreamRequest, RequestCompletion on_complete);
    void stream_destroyed(Badge<RemotePlaybackStream>, u64 stream_id);
    void register_stream(Badge<RemotePlaybackStream>, RemotePlaybackStream&);
    void unregister_stream(Badge<RemotePlaybackStream>, RemotePlaybackStream&);
    // Any thread.
    void wake_pump();

    // Reports the server's devices now and on every change, and an error once when the connection dies.
    void watch_devices(AudioDeviceListCallback);
    // Has the server report its devices again, as a change.
    void request_device_list();

    // Resolves with a RemoteRecordStream carrying the device's frames in the device's own format. Streams on one
    // device share the server's capture stream and one ring. Rejects if the server cannot open the device or the
    // connection dies first.
    NonnullRefPtr<RecordStream::CreatePromise> create_record_stream(StringView device_id, PlaybackGroupId, RecordStream::RecordCallback);
    void record_stream_unsubscribed(Badge<RemoteRecordStream>, u64 stream_id);
    void register_record_stream(Badge<RemoteRecordStream>, RemoteRecordStream&);
    void unregister_record_stream(Badge<RemoteRecordStream>, RemoteRecordStream&);

private:
    virtual void die() override;

    virtual void stream_created(u64 stream_id, SampleSpecification sample_specification, u32 device_latency_ms) override;
    virtual void stream_creation_failed(u64 stream_id) override;
    virtual void stream_request_completed(u64 stream_id, u64 request_id) override;
    virtual void stream_lost(u64 stream_id) override;
    virtual void devices_changed(Vector<AudioDeviceInfo> inputs, Vector<AudioDeviceInfo> outputs) override;
    virtual void record_stream_created(u64 stream_id, SharedAudioFrameRing ring) override;
    virtual void record_stream_creation_failed(u64 stream_id, RecordStreamFailure) override;
    virtual void record_stream_closed(u64 stream_id) override;

    void pump_thread_main();
    RefPtr<RemotePlaybackStream> find_live_stream(u64 stream_id);
    void forget_capture_source(u64 stream_id);

    struct PendingRequest {
        u64 stream_id { 0 };
        RequestCompletion on_complete;
    };

    struct PendingStream {
        NonnullRefPtr<PlaybackStream::CreatePromise> promise;
        NonnullRefPtr<OutputSession> session;
        PlaybackStream::AudioDataRequestCallback callback;
        OutputState initial_state { OutputState::Suspended };
        u32 target_latency_ms { 0 };
    };

    struct PendingRecordStream {
        NonnullRefPtr<RecordStream::CreatePromise> promise;
        RecordStream::RecordCallback callback;
    };

    // One per device this process records from, under the id of the server-side stream.
    struct CaptureSource {
        ByteString device_id;
        PlaybackGroupId group;
        // Unset until the server hands over the ring.
        Optional<SampleSpecification> specification;
        Vector<PendingRecordStream> pending;
        size_t stream_count { 0 };
    };

    Core::EventLoop& m_event_loop;
    u64 m_next_stream_id { 1 };
    u64 m_next_request_id { 1 };
    HashMap<u64, PendingStream> m_pending_streams;
    HashMap<u64, PendingRequest> m_pending_requests;
    AudioDeviceListCallback m_on_device_list;
    HashMap<u64, CaptureSource> m_capture_sources;
    bool m_is_dead { false };

    // Streams register themselves for their lifetime; the pump takes a reference only if one is still alive.
    Mutex m_pump_mutex;
    ConditionVariable m_pump_condition { m_pump_mutex };
    Vector<RemotePlaybackStream*> m_streams;
    Vector<RemoteRecordStream*> m_record_streams;
    HashMap<u64, SharedAudioFrameRing> m_capture_rings;
    bool m_pump_should_exit { false };
    bool m_pump_woken { false };
    AK::Duration m_pump_period { AK::Duration::from_milliseconds(25) };
    RefPtr<Threading::Thread> m_pump_thread;
};

}
