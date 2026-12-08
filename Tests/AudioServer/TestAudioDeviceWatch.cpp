/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <AudioServer/CaptureDevices.h>
#include <AudioServer/PlaybackStreamMixer.h>
#include <AudioServer/ServerConnection.h>
#include <LibAudio/AudioDevices.h>
#include <LibAudio/ClientConnection.h>
#include <LibCore/EventLoop.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>
#include <Tests/LibAudio/FakeDeviceStream.h>

static constexpr Audio::PlaybackGroupId AUTHORIZED_GROUP { 1 };

// The event loop of every test here, which lasts as long as a process's main loop does.
static Core::EventLoop& shared_event_loop()
{
    static NeverDestroyed<Core::EventLoop> loop;
    return *loop;
}

// A mixer on a fake device, a server connection serving it, and a client connection on the other end of a paired
// transport, all on one event loop.
struct RemoteFixture {
    static constexpr u32 DEVICE_LATENCY_MS = 40;

    Core::EventLoop& loop { shared_event_loop() };
    RefPtr<FakeDeviceStream> device;
    RefPtr<Audio::PlaybackStreamMixer> mixer;
    RefPtr<Audio::ServerConnection> server;
    WeakPtr<Audio::ServerConnection> server_weak;
    RefPtr<Audio::ClientConnection> client;
    WeakPtr<Audio::ClientConnection> client_weak;
    bool server_died { false };

    RemoteFixture()
    {
        mixer = Audio::PlaybackStreamMixer::create(loop, DEVICE_LATENCY_MS, [this](Audio::OutputState state, u32, Audio::PlaybackStream::AudioDataRequestCallback callback) {
            device = make_ref_counted<FakeDeviceStream>(state, move(callback));
            auto promise = Audio::PlaybackStream::CreatePromise::construct();
            promise->resolve(*device);
            return promise;
        });
        mixer->set_group_authorization(AUTHORIZED_GROUP, Audio::PlaybackGroupAuthorization::Authorized);
        auto paired = MUST(IPC::Transport::create_paired());
        server = Audio::ServerConnection::construct(move(paired.local), 1, *mixer, Audio::CaptureDevices::create([](Audio::SampleSpecification const&, u32, StringView, Audio::RecordStream::RecordCallback) { return Audio::RecordStream::CreatePromise::rejected(Error::from_string_literal("No capture in this test")); }), [](ByteString const&, Audio::PlaybackGroupId, Function<void(bool)> on_decided) { on_decided(false); });
        server->set_capture_permitted(true);
        server->on_death = [this] { server_died = true; };
        server_weak = server->make_weak_ptr<Audio::ServerConnection>();
        client = adopt_ref(*new Audio::ClientConnection(MUST(paired.remote_handle.create_transport())));
        client_weak = client->make_weak_ptr<Audio::ClientConnection>();
    }

    // The client goes first, and the loop runs until both ends are gone for good: the server's deferred shutdown holds
    // a reference to the server.
    ~RemoteFixture()
    {
        client = nullptr;
        EXPECT(pump_until([&] { return client_weak.is_null(); }));
        if (server)
            EXPECT(pump_until([&] { return server_died; }));
        server = nullptr;
        EXPECT(pump_until([&] { return server_weak.is_null(); }));
    }

    template<typename Condition>
    bool pump_until(Condition condition, AK::Duration timeout = AK::Duration::from_seconds(5))
    {
        auto deadline = MonotonicTime::now() + timeout;
        while (!condition()) {
            if (MonotonicTime::now() > deadline)
                return false;
            loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        }
        return true;
    }
};

TEST_CASE(watching_devices_reports_the_servers_list_at_once)
{
    RemoteFixture fixture;
    // The test stands in for the platform's device watch.
    auto& devices = Audio::AudioDevices::the();
    devices.report_device_list(Audio::AudioDeviceEnumeration {});

    Optional<Audio::AudioDeviceEnumeration> enumeration;
    fixture.client->watch_devices([&](ErrorOr<Audio::AudioDeviceEnumeration> result) { enumeration = result.release_value(); });
    EXPECT(fixture.pump_until([&] { return enumeration.has_value(); }));
    EXPECT_EQ(enumeration->inputs.size(), devices.input_devices().size());
    EXPECT_EQ(enumeration->outputs.size(), devices.output_devices().size());
}

TEST_CASE(a_device_change_on_the_server_reaches_a_watching_client)
{
    // The watcher may still be told of a change while the fixture shuts the client down.
    size_t reports = 0;
    Vector<Audio::AudioDeviceInfo> last_inputs;
    RemoteFixture fixture;
    // The test stands in for the platform's device watch.
    auto& devices = Audio::AudioDevices::the();
    devices.report_device_list(Audio::AudioDeviceEnumeration {});
    Audio::AudioDeviceEnumeration original { .inputs = devices.input_devices(), .outputs = devices.output_devices() };

    fixture.client->watch_devices([&](ErrorOr<Audio::AudioDeviceEnumeration> result) {
        reports++;
        last_inputs = result.release_value().inputs;
    });
    EXPECT(fixture.pump_until([&] { return reports == 1; }));

    // The source reports a new device, and the client hears the list again.
    Audio::AudioDeviceInfo microphone { .dom_device_id = "test:input:1", .label = "Test microphone", .group_id = {}, .sample_rate_hz = 48000, .channel_count = 1, .is_default = true };
    devices.report_device_list(Audio::AudioDeviceEnumeration { .inputs = { microphone }, .outputs = {} });
    EXPECT(fixture.pump_until([&] { return reports == 2; }));
    EXPECT_EQ(last_inputs.size(), 1u);
    EXPECT_EQ(last_inputs[0].label, "Test microphone"sv);

    devices.report_device_list(move(original));
}

TEST_CASE(without_the_permission_a_client_learns_only_that_devices_exist)
{
    // The watcher may still be told of a change while the fixture shuts the client down.
    size_t reports = 0;
    Audio::AudioDeviceEnumeration last_report;
    RemoteFixture fixture;
    // The test stands in for the platform's device watch.
    auto& devices = Audio::AudioDevices::the();
    devices.report_device_list(Audio::AudioDeviceEnumeration {});
    Audio::AudioDeviceEnumeration original { .inputs = devices.input_devices(), .outputs = devices.output_devices() };
    Audio::AudioDeviceInfo microphone { .dom_device_id = "test:input:1", .label = "Test microphone", .group_id = "test:group", .sample_rate_hz = 48000, .channel_count = 1, .is_default = true };
    Audio::AudioDeviceInfo speaker { .dom_device_id = "test:output:1", .label = "Test speaker", .group_id = "test:group", .sample_rate_hz = 48000, .channel_count = 2, .is_default = false };
    devices.report_device_list(Audio::AudioDeviceEnumeration { .inputs = { microphone }, .outputs = { speaker, speaker } });

    auto expect_nameless = [&](Vector<Audio::AudioDeviceInfo> const& reported) {
        EXPECT_EQ(reported.size(), 1u);
        EXPECT(reported[0].dom_device_id.is_empty());
        EXPECT(reported[0].label.is_empty());
        EXPECT(reported[0].group_id.is_empty());
        EXPECT(reported[0].is_default);
    };
    fixture.server->set_capture_permitted(false);
    fixture.client->watch_devices([&](ErrorOr<Audio::AudioDeviceEnumeration> result) {
        reports++;
        last_report = result.release_value();
    });
    EXPECT(fixture.pump_until([&] { return reports == 1; }));
    expect_nameless(last_report.inputs);
    expect_nameless(last_report.outputs);

    // The permission brings the names at once, and losing it takes them away again.
    fixture.server->set_capture_permitted(true);
    EXPECT(fixture.pump_until([&] { return reports == 2; }));
    EXPECT_EQ(last_report.inputs.size(), 1u);
    EXPECT_EQ(last_report.inputs[0].label, "Test microphone"sv);
    EXPECT_EQ(last_report.outputs.size(), 2u);
    EXPECT_EQ(last_report.outputs[0].label, "Test speaker"sv);
    fixture.server->set_capture_permitted(false);
    EXPECT(fixture.pump_until([&] { return reports == 3; }));
    expect_nameless(last_report.inputs);
    expect_nameless(last_report.outputs);

    devices.report_device_list(move(original));
}

TEST_CASE(losing_the_connection_reports_an_error_to_the_watcher)
{
    RemoteFixture fixture;
    bool errored = false;
    fixture.client->watch_devices([&](ErrorOr<Audio::AudioDeviceEnumeration> result) {
        if (result.is_error())
            errored = true;
    });

    fixture.server = nullptr;
    EXPECT(fixture.pump_until([&] { return errored; }));
}
