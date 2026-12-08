/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Mutex.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoDecoder.h>
#include <LibMediaCodecs/VideoDecoderServerConnection.h>
#include <LibThreading/Thread.h>
#include <Tests/LibMedia/WithholdingVideoDecoder.h>

// The decoder server that the unit tests of the MediaServer crate decode through.
// Services/MediaServer/Rust/src/remote_video_decoder/tests/cpp_server.rs declares these functions.

#define TEST_HOOK __attribute__((visibility("default")))

extern "C" {
TEST_HOOK bool ladybird_media_test_launch_video_decoder_server(LadybirdIPCTransportHandle);
TEST_HOOK void ladybird_media_test_close_video_decoder_servers_after_decoded_frames(u32 frame_count);
TEST_HOOK void ladybird_media_test_stall_video_decoder_servers_after_decoded_frames(u32 frame_count);
TEST_HOOK void ladybird_media_test_withhold_outputs_of_new_decoders();
TEST_HOOK void ladybird_media_test_stop_withholding_outputs_of_new_decoders();
TEST_HOOK size_t ladybird_media_test_maximum_withheld_output_count();
TEST_HOOK bool ladybird_media_test_wait_until_withheld_output_count_reaches(size_t count, i64 timeout_in_milliseconds);
TEST_HOOK bool ladybird_media_test_release_next_withheld_output();
}

namespace {

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_software_video_decoder(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<Media::VideoDecoder> { TRY(Media::FFmpeg::FFmpegVideoDecoder::try_create(codec_id, codec_initialization_data)) };
}

ReadonlySpan<Media::VideoDecoderRegistration> hosted_decoders()
{
    // The withholding decoder answers only while a test is withholding outputs.
    static Array decoders {
        WithholdingVideoDecoder::registrations()[0],
        Media::VideoDecoderRegistration { Media::FFmpeg::FFmpegVideoDecoder::capabilities, create_software_video_decoder },
    };
    return decoders;
}

// The server that is running, if any. Its connection is only touched on its own thread.
Mutex s_running_server_mutex;
Core::EventLoop* s_running_server_event_loop { nullptr };
Media::VideoDecoderServerConnection* s_running_server_connection { nullptr };
u32 s_close_every_server_after_frames { 0 };
u32 s_stall_every_server_after_frames { 0 };

Mutex s_withheld_outputs_mutex;
RefPtr<WithheldOutputs> s_withheld_outputs;

RefPtr<WithheldOutputs> withheld_outputs()
{
    MutexLocker locker { s_withheld_outputs_mutex };
    return s_withheld_outputs;
}

}

// Hosts a server on a thread of its own, as the VideoDecoderServer process would. Returns whether it was started.
bool ladybird_media_test_launch_video_decoder_server(LadybirdIPCTransportHandle handle)
{
    auto transport = IPC::transport_handle_from_ffi(handle).create_transport();
    if (transport.is_error())
        return false;
    auto thread = Threading::Thread::try_create("Video Decoder Server"sv, [transport = transport.release_value()]() mutable -> intptr_t {
        Core::EventLoop loop;
        auto connection = Media::VideoDecoderServerConnection::construct(move(transport), hosted_decoders());
        {
            MutexLocker locker { s_running_server_mutex };
            if (s_close_every_server_after_frames > 0)
                connection->close_after_decoded_frame_count(s_close_every_server_after_frames);
            if (s_stall_every_server_after_frames > 0)
                connection->stall_after_decoded_frame_count(s_stall_every_server_after_frames);
            s_running_server_event_loop = &loop;
            s_running_server_connection = connection.ptr();
        }
        connection->on_death = [&loop] {
            MutexLocker locker { s_running_server_mutex };
            if (s_running_server_event_loop == &loop) {
                s_running_server_event_loop = nullptr;
                s_running_server_connection = nullptr;
            }
            loop.quit(0);
        };
        return loop.exec();
    });
    if (thread.is_error())
        return false;
    thread.value()->start();
    thread.value()->detach();
    return true;
}

// Applies to the running server, and to every one launched after it while the count is set.
void ladybird_media_test_close_video_decoder_servers_after_decoded_frames(u32 frame_count)
{
    MutexLocker locker { s_running_server_mutex };
    s_close_every_server_after_frames = frame_count;
    if (s_running_server_event_loop == nullptr)
        return;
    s_running_server_event_loop->deferred_invoke([frame_count] {
        MutexLocker locker { s_running_server_mutex };
        if (s_running_server_connection != nullptr)
            s_running_server_connection->close_after_decoded_frame_count(frame_count);
    });
}

// Likewise, for servers whose decoders stop making progress.
void ladybird_media_test_stall_video_decoder_servers_after_decoded_frames(u32 frame_count)
{
    MutexLocker locker { s_running_server_mutex };
    s_stall_every_server_after_frames = frame_count;
    if (s_running_server_event_loop == nullptr)
        return;
    s_running_server_event_loop->deferred_invoke([frame_count] {
        MutexLocker locker { s_running_server_mutex };
        if (s_running_server_connection != nullptr)
            s_running_server_connection->stall_after_decoded_frame_count(frame_count);
    });
}

// The decoders that the servers create from here on are WithholdingVideoDecoders, until the function after this one
// is called. The outputs they withhold are waited for and released by the functions after that.
void ladybird_media_test_withhold_outputs_of_new_decoders()
{
    MutexLocker locker { s_withheld_outputs_mutex };
    s_withheld_outputs = make_ref_counted<WithheldOutputs>();
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(s_withheld_outputs);
}

void ladybird_media_test_stop_withholding_outputs_of_new_decoders()
{
    WithholdingVideoDecoder::set_withheld_outputs_for_new_decoders(nullptr);
}

size_t ladybird_media_test_maximum_withheld_output_count()
{
    return WithholdingVideoDecoder::MAXIMUM_WITHHELD_OUTPUTS;
}

bool ladybird_media_test_wait_until_withheld_output_count_reaches(size_t count, i64 timeout_in_milliseconds)
{
    auto outputs = withheld_outputs();
    return outputs && outputs->wait_until_withheld_count_reaches(count, AK::Duration::from_milliseconds(timeout_in_milliseconds));
}

bool ladybird_media_test_release_next_withheld_output()
{
    auto outputs = withheld_outputs();
    return outputs && outputs->release_next();
}
