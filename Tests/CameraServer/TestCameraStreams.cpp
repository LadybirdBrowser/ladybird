/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <CameraServer/CameraBackend.h>
#include <CameraServer/PictureFeedClientEndpoint.h>
#include <CameraServer/PictureFeedServerEndpoint.h>
#include <CameraServer/ServerConnection.h>
#include <LibCamera/CameraClientEndpoint.h>
#include <LibCamera/CameraServerEndpoint.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/Transport.h>
#include <LibTest/TestCase.h>

using namespace CameraServer;

namespace {

constexpr u32 WIDTH = 4;
constexpr u32 HEIGHT = 2;
constexpr u64 PAGE_LABEL = 7;
constexpr i64 MILLISECOND = 1'000'000;

MonotonicTime at(i64 nanoseconds)
{
    return MonotonicTime {} + AK::Duration::from_nanoseconds(nanoseconds);
}

// When the camera's nth picture of a 30 fps stream was taken.
i64 frame_time(i64 frame_number)
{
    return frame_number * 1'000'000'000 / 30;
}

class ScriptedCameras;

class ScriptedCamera final : public CameraStream {
public:
    explicit ScriptedCamera(ScriptedCameras& cameras)
        : m_cameras(cameras)
    {
    }

    virtual ~ScriptedCamera() override;

private:
    ScriptedCameras& m_cameras;
};

// Cameras that the test speaks for, on its own thread and with the capture times it chooses.
class ScriptedCameras final : public CameraBackend {
public:
    virtual void watch_devices(Function<void(Vector<Camera::DeviceInfo>)> on_device_list) override
    {
        on_device_list({});
    }

    virtual ErrorOr<NonnullOwnPtr<CameraStream>> open(ByteString const&, Camera::StreamRequest, NonnullRefPtr<CameraStreamListener> camera_listener) override
    {
        if (refuse_to_open)
            return Error::from_string_literal("The scripted camera does not open");
        listener = move(camera_listener);
        ++opened_count;
        ++open_count;
        return make<ScriptedCamera>(*this);
    }

    bool refuse_to_open { false };
    RefPtr<CameraStreamListener> listener;
    size_t opened_count { 0 };
    size_t open_count { 0 };
};

ScriptedCamera::~ScriptedCamera()
{
    --m_cameras.open_count;
}

class TestClient final
    : public IPC::ConnectionToServer<CameraClientEndpoint, CameraServerEndpoint>
    , public CameraClientEndpoint {
    C_OBJECT_ABSTRACT(TestClient);

public:
    explicit TestClient(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionToServer<CameraClientEndpoint, CameraServerEndpoint>(*this, move(transport))
    {
    }

    struct CreatedStream {
        u64 stream_id { 0 };
        u32 width { 0 };
        u32 height { 0 };
        u32 frame_rate { 0 };
    };

    struct FailedStream {
        u64 stream_id { 0 };
        Camera::CaptureFailure failure { Camera::CaptureFailure::Refused };
    };

    Vector<CreatedStream> created;
    Vector<FailedStream> failed;
    Vector<u64> closed;
    Vector<u64> ended;
    size_t device_list_count { 0 };

private:
    virtual void die() override { }
    virtual void devices_changed(Vector<Camera::DeviceInfo>) override { ++device_list_count; }
    virtual void capture_stream_created(u64 stream_id, u32 width, u32 height, u32 frame_rate) override { created.append({ stream_id, width, height, frame_rate }); }
    virtual void capture_stream_creation_failed(u64 stream_id, Camera::CaptureFailure failure) override { failed.append({ stream_id, failure }); }
    virtual void capture_stream_closed(u64 stream_id) override { closed.append(stream_id); }
    virtual void capture_stream_ended(u64 stream_id) override { ended.append(stream_id); }
};

// The reading end of a stream's picture feed, as MediaServer has it, which releases a frame only when the test does.
class TestReader final
    : public IPC::ConnectionToServer<PictureFeedClientEndpoint, PictureFeedServerEndpoint>
    , public PictureFeedClientEndpoint {
    C_OBJECT_ABSTRACT(TestReader);

public:
    explicit TestReader(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionToServer<PictureFeedClientEndpoint, PictureFeedServerEndpoint>(*this, move(transport))
    {
    }

    struct Frame {
        u64 frame_id { 0 };
        u32 buffer_index { 0 };
        MonotonicTime captured_at;
        // As the buffer held it when the frame arrived.
        ByteBuffer picture;
    };

    void release(u64 frame_id) { async_release_frame(frame_id); }

    Vector<i64> capture_times() const
    {
        Vector<i64> times;
        for (auto const& frame : frames)
            times.append(frame.captured_at.nanoseconds());
        return times;
    }

    u32 width { 0 };
    u32 height { 0 };
    u8 format { 0xff };
    u32 pitch { 0xffff'ffff };
    Vector<Core::AnonymousBuffer> buffers;
    size_t start_count { 0 };
    Vector<Frame> frames;
    bool is_gone { false };

private:
    virtual void die() override { is_gone = true; }

    virtual void stream_started(u32 stream_width, u32 stream_height, u8 stream_format, u32 stream_pitch, Vector<Core::AnonymousBuffer> stream_buffers) override
    {
        width = stream_width;
        height = stream_height;
        format = stream_format;
        pitch = stream_pitch;
        buffers = move(stream_buffers);
        ++start_count;
    }

    virtual void frame_captured(u64 frame_id, u32 buffer_index, MonotonicTime captured_at) override
    {
        ByteBuffer picture;
        auto size = i420_size(width, height);
        if (buffer_index < buffers.size() && buffers[buffer_index].size() >= size)
            picture = MUST(ByteBuffer::copy(buffers[buffer_index].data<u8>(), size));
        frames.append({ frame_id, buffer_index, captured_at, move(picture) });
    }
};

// A client of the server with the scripted cameras, whose capture requests the test decides.
struct CameraStreams {
    Core::EventLoop loop;
    ScriptedCameras cameras;
    bool allow_at_once { true };
    Vector<Function<void(bool)>> pending_decisions;
    Vector<u64> started_labels;
    Vector<u64> stopped_labels;
    RefPtr<ServerConnection> server;
    RefPtr<TestClient> client;
    Vector<NonnullRefPtr<TestReader>> readers;
    u8 next_luma { 1 };
    i64 next_capture_time { 0 };

    CameraStreams()
    {
        auto paired = MUST(IPC::Transport::create_paired());
        server = ServerConnection::construct(move(paired.local), 1, cameras, [this](ByteString const&, u64, Function<void(bool)> on_decided) {
            if (allow_at_once) {
                on_decided(true);
                return;
            }
            pending_decisions.append(move(on_decided));
        });
        server->on_capture_started = [this](u64 page_label) { started_labels.append(page_label); };
        server->on_capture_stopped = [this](u64 page_label) { stopped_labels.append(page_label); };
        server->set_devices({});
        server->set_capture_permitted(true);
        client = adopt_ref(*new TestClient(MUST(paired.remote_handle.create_transport())));
    }

    ~CameraStreams()
    {
        for (auto& reader : readers)
            reader->shutdown();
        client->shutdown();
        server->shutdown();
    }

    [[nodiscard]] bool wait_until(Function<bool()> condition, AK::Duration time_limit = AK::Duration::from_seconds(10))
    {
        auto deadline = MonotonicTime::now() + time_limit;
        while (!condition()) {
            if (MonotonicTime::now() > deadline)
                return false;
            if (loop.pump(Core::EventLoop::WaitMode::PollForEvents) == 0)
                (void)Core::System::sleep_ms(1);
        }
        return true;
    }

    // Everything the server was asked before this is done, as the client's requests are handled in order.
    void settle()
    {
        auto device_list_count = client->device_list_count;
        client->async_watch_devices();
        VERIFY(wait_until([&] { return client->device_list_count > device_list_count; }));
    }

    CameraStreamListener& camera() { return *cameras.listener; }

    void create_stream(u64 stream_id, Camera::StreamRequest request = {})
    {
        cameras.listener = nullptr;
        client->async_create_capture_stream(stream_id, "camera"sv, PAGE_LABEL, request);
        if (allow_at_once)
            VERIFY(wait_until([&] { return cameras.listener; }));
    }

    // Creates a stream whose camera gives pictures of the size and rate, and returns what the client hears of it.
    TestClient::CreatedStream open_stream(u64 stream_id, Camera::StreamRequest request = {}, u32 width = WIDTH, u32 height = HEIGHT, u32 frame_rate = 30)
    {
        create_stream(stream_id, request);
        camera().format_decided(width, height, frame_rate);
        VERIFY(wait_until([&] { return !client->created.is_empty() && client->created.last().stream_id == stream_id; }));
        return client->created.last();
    }

    TestReader& attach_reader(u64 stream_id)
    {
        auto paired = MUST(IPC::Transport::create_paired());
        client->async_attach_capture_stream_reader(stream_id, move(paired.remote_handle));
        auto reader = adopt_ref(*new TestReader(move(paired.local)));
        readers.append(reader);
        VERIFY(wait_until([&] { return reader->start_count > 0; }));
        return *reader;
    }

    void deliver(MonotonicTime captured_at, u8 luma, u32 width = WIDTH, u32 height = HEIGHT, size_t missing_bytes = 0)
    {
        auto picture = MUST(ByteBuffer::create_uninitialized(i420_size(width, height)));
        picture.bytes().fill(luma);
        camera().frame_arrived({
            .format = PixelFormat::I420,
            .width = width,
            .height = height,
            .data = picture.bytes().slice(0, picture.size() - missing_bytes),
            .bytes_per_row = width,
            .captured_at = captured_at,
        });
    }

    void deliver_at(i64 nanoseconds) { deliver(at(nanoseconds), next_luma++); }

    // A frame the camera gives with less than a whole picture, which cannot be converted.
    void deliver_truncated_at(i64 nanoseconds) { deliver(at(nanoseconds), next_luma++, WIDTH, HEIGHT, 1); }

    // Gives frames until one reaches the reader, as many as it takes for the server to see a release.
    Optional<TestReader::Frame> deliver_until_a_frame_arrives(TestReader& reader)
    {
        auto frame_count = reader.frames.size();
        auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
        while (MonotonicTime::now() < deadline) {
            next_capture_time += frame_time(1);
            deliver_at(next_capture_time);
            if (wait_until([&] { return reader.frames.size() > frame_count; }, AK::Duration::from_milliseconds(20)))
                return reader.frames.last();
        }
        return {};
    }

    // Delivers the frames to a new reader, which holds on to each, and returns the capture times of those it got.
    Vector<i64> capture_times_kept(u64 stream_id, size_t expected_count, Function<void()> deliver_frames)
    {
        auto& reader = attach_reader(stream_id);
        deliver_frames();
        (void)wait_until([&] { return reader.frames.size() >= expected_count; });
        return reader.capture_times();
    }
};

u8 first_sample(TestReader::Frame const& frame)
{
    return frame.picture.is_empty() ? 0 : frame.picture[0];
}

}

TEST_CASE(a_reader_maps_the_announced_buffers_and_finds_each_picture_in_one)
{
    CameraStreams streams;
    auto created = streams.open_stream(1);
    EXPECT_EQ(created.width, WIDTH);
    EXPECT_EQ(created.height, HEIGHT);
    EXPECT_EQ(created.frame_rate, 30u);

    auto& reader = streams.attach_reader(1);
    EXPECT_EQ(reader.width, WIDTH);
    EXPECT_EQ(reader.height, HEIGHT);
    EXPECT_EQ(reader.format, 0);
    EXPECT_EQ(reader.pitch, 0u);
    EXPECT_EQ(reader.buffers.size(), 3u);
    for (auto const& buffer : reader.buffers)
        EXPECT(buffer.size() >= i420_size(WIDTH, HEIGHT));

    // Each sample is its own position, so a misplaced plane shows.
    auto picture = MUST(ByteBuffer::create_uninitialized(i420_size(WIDTH, HEIGHT)));
    for (size_t i = 0; i < picture.size(); ++i)
        picture[i] = static_cast<u8>(i + 1);
    streams.camera().frame_arrived({ .format = PixelFormat::I420, .width = WIDTH, .height = HEIGHT, .data = picture, .bytes_per_row = WIDTH, .captured_at = at(1234) });
    EXPECT(streams.wait_until([&] { return reader.frames.size() == 1; }));
    EXPECT_EQ(reader.frames[0].frame_id, 1u);
    EXPECT_EQ(reader.frames[0].captured_at, at(1234));
    EXPECT(reader.frames[0].picture.bytes() == picture.bytes());
}

TEST_CASE(a_reader_that_holds_every_buffer_gets_no_frame_until_it_releases_one)
{
    CameraStreams streams;
    streams.open_stream(1);
    auto& reader = streams.attach_reader(1);
    for (i64 i = 0; i < 3; ++i)
        streams.deliver_at(frame_time(i));
    EXPECT(streams.wait_until([&] { return reader.frames.size() == 3; }));
    EXPECT_EQ(reader.frames[0].frame_id, 1u);
    EXPECT_EQ(reader.frames[1].frame_id, 2u);
    EXPECT_EQ(reader.frames[2].frame_id, 3u);
    EXPECT_NE(reader.frames[0].buffer_index, reader.frames[1].buffer_index);
    EXPECT_NE(reader.frames[1].buffer_index, reader.frames[2].buffer_index);
    EXPECT_NE(reader.frames[0].buffer_index, reader.frames[2].buffer_index);
    for (size_t i = 0; i < 3; ++i)
        EXPECT_EQ(first_sample(reader.frames[i]), i + 1);

    // Nowhere to put this one without writing over a picture the reader holds.
    streams.next_capture_time = frame_time(3);
    streams.deliver_at(streams.next_capture_time);

    reader.release(reader.frames[1].frame_id);
    auto frame = streams.deliver_until_a_frame_arrives(reader);
    EXPECT(frame.has_value());
    EXPECT_EQ(frame->buffer_index, reader.frames[1].buffer_index);
    EXPECT_EQ(frame->frame_id, 4u);
    EXPECT(first_sample(*frame) > 4);
    // The pictures the reader still holds are as they were.
    EXPECT_EQ(reader.buffers[reader.frames[0].buffer_index].data<u8>()[0], 1);
    EXPECT_EQ(reader.buffers[reader.frames[2].buffer_index].data<u8>()[0], 3);
}

TEST_CASE(a_stream_without_a_reader_keeps_its_buffers_for_the_next_one)
{
    CameraStreams streams;
    streams.open_stream(1);
    for (i64 i = 0; i < 5; ++i)
        streams.deliver_at(frame_time(i));
    auto& reader = streams.attach_reader(1);
    for (i64 i = 5; i < 8; ++i)
        streams.deliver_at(frame_time(i));
    EXPECT(streams.wait_until([&] { return reader.frames.size() == 3; }));
    EXPECT_EQ(first_sample(reader.frames[0]), 6);
}

TEST_CASE(a_reader_attached_before_the_camera_opens_is_ignored)
{
    CameraStreams streams;
    streams.create_stream(1);
    auto paired = MUST(IPC::Transport::create_paired());
    streams.client->async_attach_capture_stream_reader(1, move(paired.remote_handle));
    auto early_reader = adopt_ref(*new TestReader(move(paired.local)));
    streams.settle();

    streams.camera().format_decided(WIDTH, HEIGHT, 30);
    EXPECT(streams.wait_until([&] { return streams.client->created.size() == 1; }));
    streams.deliver_at(0);
    streams.settle();
    EXPECT_EQ(early_reader->start_count, 0u);
    EXPECT(early_reader->frames.is_empty());
    early_reader->shutdown();
}

TEST_CASE(a_replacement_reader_gets_every_buffer_and_the_next_frame)
{
    CameraStreams streams;
    streams.open_stream(1, { .width = 0, .height = 0, .frame_rate = 15 });
    auto& first_reader = streams.attach_reader(1);
    for (i64 i = 0; i < 5; ++i)
        streams.deliver_at(frame_time(i));
    EXPECT(streams.wait_until([&] { return first_reader.frames.size() == 3; }));

    auto& second_reader = streams.attach_reader(1);
    EXPECT(streams.wait_until([&] { return first_reader.is_gone; }));
    EXPECT_EQ(second_reader.buffers.size(), 3u);

    // The deadline starts over with the new reader, and every buffer is the new reader's although the first never
    // released any.
    for (i64 i : { 5, 7, 9 })
        streams.deliver_at(frame_time(i));
    EXPECT(streams.wait_until([&] { return second_reader.frames.size() == 3; }));
    EXPECT_EQ(second_reader.capture_times(), (Vector<i64> { frame_time(5), frame_time(7), frame_time(9) }));
    EXPECT_EQ(second_reader.frames[0].frame_id, 1u);
    EXPECT_EQ(first_reader.frames.size(), 3u);
}

TEST_CASE(a_camera_faster_than_asked_for_has_its_frames_paced)
{
    CameraStreams streams;
    auto created = streams.open_stream(1, { .width = 0, .height = 0, .frame_rate = 15 });
    EXPECT_EQ(created.frame_rate, 15u);

    // Every other frame of a camera at twice the rate.
    auto kept = streams.capture_times_kept(1, 3, [&] {
        for (i64 i = 0; i < 5; ++i)
            streams.deliver_at(frame_time(i));
    });
    EXPECT_EQ(kept, (Vector<i64> { frame_time(0), frame_time(2), frame_time(4) }));

    // A quarter of an interval early is on time, and the deadline after it is still one interval after the last.
    kept = streams.capture_times_kept(1, 3, [&] {
        for (i64 time : { i64 { 0 }, 55 * MILLISECOND, 110 * MILLISECOND, 120 * MILLISECOND })
            streams.deliver_at(time);
    });
    EXPECT_EQ(kept, (Vector<i64> { 0, 55 * MILLISECOND, 120 * MILLISECOND }));

    // After a stall, the deadline starts over at the next frame. The frames that cannot be converted still move the
    // deadline, and take up no buffer.
    auto stall = 500 * MILLISECOND;
    kept = streams.capture_times_kept(1, 3, [&] {
        streams.deliver_truncated_at(0);
        streams.deliver_at(stall);
        streams.deliver_at(stall + frame_time(1));
        streams.deliver_truncated_at(stall + frame_time(2));
        streams.deliver_at(stall + frame_time(3));
        streams.deliver_at(stall + frame_time(4));
    });
    EXPECT_EQ(kept, (Vector<i64> { stall, stall + frame_time(1), stall + frame_time(4) }));
}

TEST_CASE(a_camera_no_faster_than_asked_for_keeps_every_frame)
{
    CameraStreams streams;
    auto created = streams.open_stream(1, { .width = 0, .height = 0, .frame_rate = 60 });
    EXPECT_EQ(created.frame_rate, 30u);
    auto kept = streams.capture_times_kept(1, 3, [&] {
        for (i64 i = 0; i < 3; ++i)
            streams.deliver_at(frame_time(i));
    });
    EXPECT_EQ(kept, (Vector<i64> { frame_time(0), frame_time(1), frame_time(2) }));
}

TEST_CASE(a_camera_that_changes_its_rate_is_paced_to_it_and_announced_once)
{
    CameraStreams streams;
    auto created = streams.open_stream(1, { .width = 0, .height = 0, .frame_rate = 15 }, WIDTH, HEIGHT, 10);
    EXPECT_EQ(created.frame_rate, 10u);

    streams.camera().format_decided(WIDTH, HEIGHT, 30);
    auto kept = streams.capture_times_kept(1, 3, [&] {
        for (i64 i = 0; i < 5; ++i)
            streams.deliver_at(frame_time(i));
    });
    EXPECT_EQ(kept, (Vector<i64> { frame_time(0), frame_time(2), frame_time(4) }));
    streams.settle();
    EXPECT_EQ(streams.client->created.size(), 1u);
    EXPECT(streams.client->ended.is_empty());
}

TEST_CASE(a_frame_that_cannot_be_converted_gives_its_buffer_back)
{
    CameraStreams streams;
    streams.open_stream(1);
    auto kept = streams.capture_times_kept(1, 3, [&] {
        streams.deliver_truncated_at(frame_time(0));
        for (i64 i = 1; i < 4; ++i)
            streams.deliver_at(frame_time(i));
    });
    EXPECT_EQ(kept, (Vector<i64> { frame_time(1), frame_time(2), frame_time(3) }));
}

TEST_CASE(pictures_larger_than_asked_for_are_cut_from_the_middle_and_scaled)
{
    CameraStreams streams;
    auto created = streams.open_stream(1, { .width = 4, .height = 4, .frame_rate = 0 }, 8, 4);
    EXPECT_EQ(created.width, 4u);
    EXPECT_EQ(created.height, 4u);
    auto& reader = streams.attach_reader(1);
    EXPECT_EQ(reader.width, 4u);
    EXPECT_EQ(reader.height, 4u);

    auto picture = MUST(ByteBuffer::create_zeroed(i420_size(8, 4)));
    for (u32 row = 0; row < 4; ++row) {
        for (u32 column = 0; column < 8; ++column)
            picture[row * 8 + column] = static_cast<u8>(10 * column + row);
    }
    for (u32 row = 0; row < 2; ++row) {
        for (u32 column = 0; column < 4; ++column)
            picture[32 + row * 4 + column] = static_cast<u8>(100 + column);
    }
    streams.camera().frame_arrived({ .format = PixelFormat::I420, .width = 8, .height = 4, .data = picture, .bytes_per_row = 8, .captured_at = at(0) });
    EXPECT(streams.wait_until([&] { return reader.frames.size() == 1; }));
    auto const& square = reader.frames[0].picture;
    EXPECT_EQ(square.size(), i420_size(4, 4));
    for (u32 row = 0; row < 4; ++row) {
        for (u32 column = 0; column < 4; ++column)
            EXPECT_EQ(square[row * 4 + column], 10 * (column + 2) + row);
    }
    for (u32 row = 0; row < 2; ++row) {
        for (u32 column = 0; column < 2; ++column)
            EXPECT_EQ(square[16 + row * 2 + column], 100 + column + 1);
    }
}

TEST_CASE(a_frame_of_another_size_is_dropped_and_a_new_size_ends_the_stream)
{
    CameraStreams streams;
    streams.open_stream(1);
    auto& reader = streams.attach_reader(1);
    streams.deliver(at(0), 1, WIDTH / 2, HEIGHT);
    streams.deliver(at(frame_time(1)), 2);
    EXPECT(streams.wait_until([&] { return reader.frames.size() == 1; }));
    EXPECT_EQ(first_sample(reader.frames[0]), 2);
    EXPECT(streams.client->ended.is_empty());

    streams.camera().format_decided(WIDTH * 2, HEIGHT, 30);
    EXPECT(streams.wait_until([&] { return streams.client->ended.size() == 1; }));
    EXPECT_EQ(streams.client->ended[0], 1u);
    EXPECT_EQ(streams.cameras.open_count, 0u);
    EXPECT(streams.wait_until([&] { return reader.is_gone; }));
    streams.settle();
    EXPECT_EQ(streams.client->ended.size(), 1u);
    EXPECT_EQ(reader.frames.size(), 1u);
}

TEST_CASE(a_camera_that_fails_before_it_opens_says_why)
{
    CameraStreams streams;
    streams.create_stream(1);
    streams.camera().ended(Camera::CaptureFailure::Refused);
    streams.create_stream(2);
    streams.camera().ended();
    streams.create_stream(3);
    streams.camera().format_decided(0, HEIGHT, 30);
    streams.create_stream(4);
    streams.camera().format_decided(Camera::MAXIMUM_PICTURE_DIMENSION + 1, HEIGHT, 30);
    EXPECT(streams.wait_until([&] { return streams.client->failed.size() == 4; }));

    EXPECT_EQ(streams.client->failed[0].stream_id, 1u);
    EXPECT_EQ(streams.client->failed[0].failure, Camera::CaptureFailure::Refused);
    for (size_t i = 1; i < 4; ++i) {
        EXPECT_EQ(streams.client->failed[i].stream_id, i + 1);
        EXPECT_EQ(streams.client->failed[i].failure, Camera::CaptureFailure::DeviceUnavailable);
    }
    EXPECT(streams.client->created.is_empty());
    EXPECT_EQ(streams.cameras.open_count, 0u);
    EXPECT_EQ(streams.stopped_labels.size(), 4u);
}

TEST_CASE(a_camera_that_ends_after_it_opens_ends_its_stream_once)
{
    CameraStreams streams;
    streams.open_stream(1);
    auto& reader = streams.attach_reader(1);
    // The stream is closed, and its camera with it, from inside the session's word that the camera ended.
    streams.camera().ended();
    streams.camera().ended(Camera::CaptureFailure::Refused);
    streams.deliver_at(0);
    EXPECT(streams.wait_until([&] { return streams.client->ended.size() == 1; }));
    EXPECT_EQ(streams.cameras.open_count, 0u);
    EXPECT(streams.wait_until([&] { return reader.is_gone; }));
    streams.settle();
    EXPECT_EQ(streams.client->ended.size(), 1u);
    EXPECT(streams.client->failed.is_empty());
    EXPECT(reader.frames.is_empty());
    EXPECT_EQ(streams.stopped_labels.size(), 1u);
}

TEST_CASE(a_stream_closed_while_its_camera_is_heard_from_says_nothing_more)
{
    CameraStreams streams;
    streams.open_stream(1);
    auto& reader = streams.attach_reader(1);

    // The camera's word is on its way to the event loop when the permission goes.
    streams.camera().format_decided(WIDTH * 2, HEIGHT, 30);
    streams.deliver_at(0);
    streams.camera().ended();
    streams.server->set_capture_permitted(false);
    EXPECT_EQ(streams.cameras.open_count, 0u);

    // And the word that the camera opened.
    streams.server->set_capture_permitted(true);
    streams.create_stream(2);
    streams.camera().format_decided(WIDTH, HEIGHT, 30);
    streams.server->set_capture_permitted(false);

    EXPECT(streams.wait_until([&] { return streams.client->closed.size() == 2; }));
    EXPECT(streams.wait_until([&] { return reader.is_gone; }));
    streams.settle();
    EXPECT_EQ(streams.client->closed, (Vector<u64> { 1, 2 }));
    EXPECT(streams.client->ended.is_empty());
    EXPECT(streams.client->failed.is_empty());
    EXPECT_EQ(streams.client->created.size(), 1u);
    EXPECT(reader.frames.is_empty());
    EXPECT_EQ(streams.cameras.open_count, 0u);
}

TEST_CASE(a_decision_for_a_stream_id_that_was_reused_is_ignored)
{
    CameraStreams streams;
    streams.allow_at_once = false;
    streams.create_stream(1);
    EXPECT(streams.wait_until([&] { return streams.pending_decisions.size() == 1; }));
    streams.client->async_destroy_capture_stream(1);
    streams.create_stream(1);
    EXPECT(streams.wait_until([&] { return streams.pending_decisions.size() == 2; }));

    streams.pending_decisions[0](true);
    EXPECT_EQ(streams.cameras.opened_count, 0u);
    EXPECT(streams.started_labels.is_empty());

    streams.pending_decisions[1](true);
    EXPECT_EQ(streams.cameras.opened_count, 1u);
    EXPECT_EQ(streams.started_labels, (Vector<u64> { PAGE_LABEL }));
    streams.camera().format_decided(WIDTH, HEIGHT, 30);
    EXPECT(streams.wait_until([&] { return streams.client->created.size() == 1; }));
    EXPECT_EQ(streams.client->created[0].stream_id, 1u);
}

TEST_CASE(every_capture_that_starts_stops_once)
{
    CameraStreams streams;
    streams.allow_at_once = false;

    // Refused: never starts.
    streams.create_stream(1);
    EXPECT(streams.wait_until([&] { return streams.pending_decisions.size() == 1; }));
    streams.pending_decisions[0](false);
    EXPECT(streams.wait_until([&] { return streams.client->failed.size() == 1; }));
    EXPECT_EQ(streams.client->failed[0].failure, Camera::CaptureFailure::Refused);
    EXPECT(streams.started_labels.is_empty());

    // Starts as it is allowed, though its camera never opens.
    streams.cameras.refuse_to_open = true;
    streams.create_stream(2);
    EXPECT(streams.wait_until([&] { return streams.pending_decisions.size() == 2; }));
    streams.pending_decisions[1](true);
    EXPECT_EQ(streams.started_labels.size(), 1u);
    EXPECT_EQ(streams.stopped_labels.size(), 1u);
    EXPECT(streams.wait_until([&] { return streams.client->failed.size() == 2; }));
    EXPECT_EQ(streams.client->failed[1].failure, Camera::CaptureFailure::DeviceUnavailable);
    streams.cameras.refuse_to_open = false;

    // Closed by the client, while its camera opens.
    streams.allow_at_once = true;
    streams.create_stream(3);
    EXPECT_EQ(streams.started_labels.size(), 2u);
    streams.client->async_destroy_capture_stream(3);
    streams.settle();
    EXPECT_EQ(streams.stopped_labels.size(), 2u);
    EXPECT_EQ(streams.cameras.open_count, 0u);

    // Closed as the permission goes.
    streams.open_stream(4);
    streams.server->set_capture_permitted(false);
    EXPECT_EQ(streams.stopped_labels.size(), 3u);
    streams.server->set_capture_permitted(true);

    // Closed as the client goes.
    streams.open_stream(5);
    EXPECT_EQ(streams.started_labels.size(), 4u);
    streams.client->shutdown();
    EXPECT(streams.wait_until([&] { return streams.stopped_labels.size() == 4; }));
    EXPECT_EQ(streams.cameras.open_count, 0u);
    for (auto label : streams.started_labels)
        EXPECT_EQ(label, PAGE_LABEL);
    for (auto label : streams.stopped_labels)
        EXPECT_EQ(label, PAGE_LABEL);
}

TEST_CASE(a_client_has_at_most_eight_streams)
{
    CameraStreams streams;
    streams.allow_at_once = false;
    for (u64 stream_id = 1; stream_id <= ServerConnection::MAXIMUM_STREAMS + 1; ++stream_id)
        streams.create_stream(stream_id);
    EXPECT(streams.wait_until([&] { return streams.client->failed.size() == 1; }));
    EXPECT_EQ(streams.client->failed[0].stream_id, ServerConnection::MAXIMUM_STREAMS + 1);
    EXPECT_EQ(streams.client->failed[0].failure, Camera::CaptureFailure::DeviceUnavailable);
    EXPECT_EQ(streams.pending_decisions.size(), ServerConnection::MAXIMUM_STREAMS);
}
