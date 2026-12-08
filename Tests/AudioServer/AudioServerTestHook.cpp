/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AudioServer/CaptureDevices.h>
#include <AudioServer/PlaybackStreamMixer.h>
#include <AudioServer/ServerConnection.h>
#include <LibAudio/SharedAudioFrameRing.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandleFFI.h>
#include <unistd.h>

// The AudioServer that the unit tests of the Rust client of LibAudio play through, hosted on the event loop of the
// calling thread as TestRemotePlaybackStream.cpp hosts it. Libraries/LibAudio/Rust/src/test_support.rs declares these
// functions.

#define TEST_HOOK __attribute__((visibility("default")))

struct LadybirdAudioTestFixture;
struct LadybirdAudioTestServer;
struct LadybirdAudioTestRing;

extern "C" {
TEST_HOOK LadybirdAudioTestFixture* ladybird_audio_test_fixture_create(u32 device_latency_ms);
TEST_HOOK void ladybird_audio_test_fixture_destroy(LadybirdAudioTestFixture*);
TEST_HOOK void ladybird_audio_test_fixture_set_group_authorization(LadybirdAudioTestFixture*, u64 group, bool authorized);
TEST_HOOK bool ladybird_audio_test_fixture_has_clients(LadybirdAudioTestFixture*);
TEST_HOOK size_t ladybird_audio_test_fixture_active_client_count(LadybirdAudioTestFixture*);
TEST_HOOK void ladybird_audio_test_fixture_forward_device_loss_to_servers(LadybirdAudioTestFixture*);
TEST_HOOK u64 ladybird_audio_test_device_generation(LadybirdAudioTestFixture*);
TEST_HOOK bool ladybird_audio_test_device_is_playing(LadybirdAudioTestFixture*);
TEST_HOOK size_t ladybird_audio_test_device_render(LadybirdAudioTestFixture*, size_t frame_count, float* samples);
TEST_HOOK void ladybird_audio_test_device_lose_output(LadybirdAudioTestFixture*);

TEST_HOOK LadybirdAudioTestServer* ladybird_audio_test_server_connect(LadybirdAudioTestFixture*, LadybirdIPCTransportHandle, int client_id);
TEST_HOOK bool ladybird_audio_test_server_has_died(LadybirdAudioTestServer*);
TEST_HOOK void ladybird_audio_test_server_close(LadybirdAudioTestServer*);
TEST_HOOK bool ladybird_audio_test_server_is_destroyed(LadybirdAudioTestServer*);
TEST_HOOK void ladybird_audio_test_server_destroy(LadybirdAudioTestServer*);

TEST_HOOK LadybirdAudioTestRing* ladybird_audio_test_ring_map(int fd, u64 size);
TEST_HOOK void ladybird_audio_test_ring_destroy(LadybirdAudioTestRing*);
TEST_HOOK u32 ladybird_audio_test_ring_sample_rate(LadybirdAudioTestRing*);
TEST_HOOK u32 ladybird_audio_test_ring_channel_count(LadybirdAudioTestRing*);
TEST_HOOK size_t ladybird_audio_test_ring_frame_capacity(LadybirdAudioTestRing*);
TEST_HOOK size_t ladybird_audio_test_ring_frames_available(LadybirdAudioTestRing*);
TEST_HOOK size_t ladybird_audio_test_ring_try_pop(LadybirdAudioTestRing*, float* samples, size_t sample_count);
TEST_HOOK void ladybird_audio_test_ring_discard_all(LadybirdAudioTestRing*);
TEST_HOOK void ladybird_audio_test_ring_publish_consumption(LadybirdAudioTestRing*, i64 played_at_ns, bool playing);
}

namespace {

// A device stream the test drives by hand, as Tests/LibAudio/FakeDeviceStream.h is.
class FakeDeviceStream final : public Audio::PlaybackStream {
public:
    static constexpr u32 SAMPLE_RATE = 48000;
    static constexpr u32 CHANNEL_COUNT = 2;

    FakeDeviceStream(Audio::OutputState initial_state, AudioDataRequestCallback callback)
        : m_playing(initial_state == Audio::OutputState::Playing)
        , m_callback(move(callback))
    {
    }

    Audio::SampleSpecification sample_specification() const override { return { SAMPLE_RATE, Audio::ChannelMap::stereo() }; }
    StringView name() const override { return "Fake device"sv; }

    NonnullRefPtr<Core::ThreadedPromise<void>> resume() override
    {
        m_playing = true;
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    NonnullRefPtr<Core::ThreadedPromise<void>> drain_buffer_and_suspend() override
    {
        m_playing = false;
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    NonnullRefPtr<Core::ThreadedPromise<void>> discard_buffer_and_suspend() override
    {
        m_playing = false;
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    void notify_data_available() override { }

    void set_on_output_lost(Function<void()> on_output_lost) override { m_on_output_lost = move(on_output_lost); }

    NonnullRefPtr<Core::ThreadedPromise<void>> set_volume(double) override
    {
        auto promise = Core::ThreadedPromise<void>::create();
        promise->resolve();
        return promise;
    }

    bool is_playing() const { return m_playing; }

    void lose_output()
    {
        if (auto lost = move(m_on_output_lost))
            lost();
    }

    // One device callback worth of output, of which it returns how many samples the callback wrote.
    size_t render(Span<float> buffer)
    {
        return m_callback(buffer, MonotonicTime::now()).size();
    }

private:
    bool m_playing { false };
    AudioDataRequestCallback m_callback;
    Function<void()> m_on_output_lost;
};

NonnullRefPtr<Audio::CaptureDevices> create_capture_devices_that_refuse()
{
    return Audio::CaptureDevices::create([](Audio::SampleSpecification const&, u32, StringView, Audio::RecordStream::RecordCallback) {
        return Audio::RecordStream::CreatePromise::rejected(Error::from_string_literal("No capture in this test"));
    });
}

}

struct LadybirdAudioTestServer {
    AK_ALLOC_WITH_KMALLOC;

    LadybirdAudioTestFixture* fixture { nullptr };
    RefPtr<Audio::ServerConnection> server;
    WeakPtr<Audio::ServerConnection> server_weak;
    bool died { false };
};

struct LadybirdAudioTestFixture {
    AK_ALLOC_WITH_KMALLOC;

    RefPtr<FakeDeviceStream> device;
    u64 device_generation { 0 };
    RefPtr<Audio::PlaybackStreamMixer> mixer;
    Vector<LadybirdAudioTestServer*> servers;
};

struct LadybirdAudioTestRing {
    AK_ALLOC_WITH_KMALLOC;

    Audio::SharedAudioFrameRing ring;
};

// A mixer on a fake device, which plays the authorized group 1, on the event loop of the calling thread.
LadybirdAudioTestFixture* ladybird_audio_test_fixture_create(u32 device_latency_ms)
{
    auto* fixture = new LadybirdAudioTestFixture;
    fixture->mixer = Audio::PlaybackStreamMixer::create(Core::EventLoop::current(), device_latency_ms, [fixture](Audio::OutputState state, u32, Audio::PlaybackStream::AudioDataRequestCallback callback) {
        fixture->device = make_ref_counted<FakeDeviceStream>(state, move(callback));
        fixture->device_generation++;
        auto promise = Audio::PlaybackStream::CreatePromise::construct();
        promise->resolve(*fixture->device);
        return promise;
    });
    fixture->mixer->set_group_authorization(Audio::PlaybackGroupId { 1 }, Audio::PlaybackGroupAuthorization::Authorized);
    return fixture;
}

void ladybird_audio_test_fixture_destroy(LadybirdAudioTestFixture* fixture)
{
    fixture->mixer->on_device_lost = nullptr;
    delete fixture;
}

void ladybird_audio_test_fixture_set_group_authorization(LadybirdAudioTestFixture* fixture, u64 group, bool authorized)
{
    fixture->mixer->set_group_authorization(Audio::PlaybackGroupId { group }, authorized ? Audio::PlaybackGroupAuthorization::Authorized : Audio::PlaybackGroupAuthorization::Unauthorized);
}

bool ladybird_audio_test_fixture_has_clients(LadybirdAudioTestFixture* fixture)
{
    return fixture->mixer->has_clients();
}

size_t ladybird_audio_test_fixture_active_client_count(LadybirdAudioTestFixture* fixture)
{
    return fixture->mixer->active_client_count();
}

// Each server that the fixture still holds hears that the mixer lost its device.
void ladybird_audio_test_fixture_forward_device_loss_to_servers(LadybirdAudioTestFixture* fixture)
{
    fixture->mixer->on_device_lost = [fixture] {
        for (auto* server : fixture->servers) {
            if (server->server)
                server->server->device_lost();
        }
    };
}

// Counts the devices the mixer has opened, so that a test can tell a new device from the one it had.
u64 ladybird_audio_test_device_generation(LadybirdAudioTestFixture* fixture)
{
    return fixture->device_generation;
}

bool ladybird_audio_test_device_is_playing(LadybirdAudioTestFixture* fixture)
{
    return fixture->device && fixture->device->is_playing();
}

// The samples must have room for the frames on two channels.
size_t ladybird_audio_test_device_render(LadybirdAudioTestFixture* fixture, size_t frame_count, float* samples)
{
    return fixture->device->render({ samples, frame_count * FakeDeviceStream::CHANNEL_COUNT });
}

void ladybird_audio_test_device_lose_output(LadybirdAudioTestFixture* fixture)
{
    fixture->device->lose_output();
}

// Serves the client on the other end of the handle. Returns null if the transport could not be made.
LadybirdAudioTestServer* ladybird_audio_test_server_connect(LadybirdAudioTestFixture* fixture, LadybirdIPCTransportHandle handle, int client_id)
{
    auto transport = IPC::transport_handle_from_ffi(handle).create_transport();
    if (transport.is_error())
        return nullptr;
    auto* server = new LadybirdAudioTestServer;
    server->fixture = fixture;
    server->server = Audio::ServerConnection::construct(transport.release_value(), client_id, *fixture->mixer, create_capture_devices_that_refuse(), [](ByteString const&, Audio::PlaybackGroupId, Function<void(bool)> on_decided) { on_decided(false); });
    server->server->set_capture_permitted(true);
    server->server->on_death = [server] { server->died = true; };
    server->server_weak = server->server->make_weak_ptr<Audio::ServerConnection>();
    fixture->servers.append(server);
    return server;
}

bool ladybird_audio_test_server_has_died(LadybirdAudioTestServer* server)
{
    return server->died;
}

// Lets go of the server, which closes the connection once nothing else holds the server.
void ladybird_audio_test_server_close(LadybirdAudioTestServer* server)
{
    server->server = nullptr;
}

bool ladybird_audio_test_server_is_destroyed(LadybirdAudioTestServer* server)
{
    return server->server_weak.is_null();
}

// Lets go of the server and forgets it. The fixture must outlive the call.
void ladybird_audio_test_server_destroy(LadybirdAudioTestServer* server)
{
    if (auto strong_server = server->server_weak.strong_ref())
        strong_server->on_death = nullptr;
    server->server = nullptr;
    server->fixture->servers.remove_first_matching([&](auto* candidate) { return candidate == server; });
    delete server;
}

// A consumer's mapping of a ring that a producer made, the way the AudioServer receives it. The descriptor is
// duplicated, not taken over. Returns null if the ring does not map.
LadybirdAudioTestRing* ladybird_audio_test_ring_map(int fd, u64 size)
{
    auto duplicate = dup(fd);
    if (duplicate < 0)
        return nullptr;
    auto buffer = Core::AnonymousBuffer::create_from_anon_fd(duplicate, size);
    if (buffer.is_error())
        return nullptr;
    auto ring = Audio::SharedAudioFrameRing::create(buffer.release_value());
    if (ring.is_error())
        return nullptr;
    return new LadybirdAudioTestRing { ring.release_value() };
}

void ladybird_audio_test_ring_destroy(LadybirdAudioTestRing* ring)
{
    delete ring;
}

u32 ladybird_audio_test_ring_sample_rate(LadybirdAudioTestRing* ring)
{
    return ring->ring.sample_rate();
}

u32 ladybird_audio_test_ring_channel_count(LadybirdAudioTestRing* ring)
{
    return ring->ring.channel_count();
}

size_t ladybird_audio_test_ring_frame_capacity(LadybirdAudioTestRing* ring)
{
    return ring->ring.frame_capacity();
}

size_t ladybird_audio_test_ring_frames_available(LadybirdAudioTestRing* ring)
{
    return ring->ring.frames_available();
}

size_t ladybird_audio_test_ring_try_pop(LadybirdAudioTestRing* ring, float* samples, size_t sample_count)
{
    return ring->ring.try_pop({ samples, sample_count });
}

void ladybird_audio_test_ring_discard_all(LadybirdAudioTestRing* ring)
{
    ring->ring.discard_all();
}

void ladybird_audio_test_ring_publish_consumption(LadybirdAudioTestRing* ring, i64 played_at_ns, bool playing)
{
    ring->ring.publish_consumption(played_at_ns, playing);
}
