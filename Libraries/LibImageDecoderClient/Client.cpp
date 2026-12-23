/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/AnonymousBuffer.h>
#include <LibImageDecoderClient/Client.h>

namespace ImageDecoderClient {

Client::Client(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>(*this, move(transport))
{
}

void Client::die()
{
    verify_event_loop();
    // A rejection may start a decode on a new client. Let go of this one first.
    auto protector = NonnullRefPtr(*this);
    if (auto on_death = move(this->on_death))
        on_death();
    m_decodes.cancel_all();
}

NonnullRefPtr<Core::Promise<DecodedImage>> Client::decode_image(ReadonlyBytes encoded_data, Function<ErrorOr<void>(DecodedImage&)> on_resolved, Function<void(Error&)> on_rejected, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type, Optional<u64> still_frame_byte_limit)
{
    verify_event_loop();
    auto promise = Core::Promise<DecodedImage>::construct();
    if (on_resolved)
        promise->on_resolution = move(on_resolved);
    if (on_rejected)
        promise->on_rejection = move(on_rejected);

    if (encoded_data.is_empty()) {
        promise->reject(Error::from_string_literal("No encoded data"));
        return promise;
    }

    auto encoded_buffer_or_error = Core::AnonymousBuffer::create_with_size(encoded_data.size());
    if (encoded_buffer_or_error.is_error()) {
        dbgln("Could not allocate encoded buffer: {}", encoded_buffer_or_error.error());
        promise->reject(encoded_buffer_or_error.release_error());
        return promise;
    }
    auto encoded_buffer = encoded_buffer_or_error.release_value();

    memcpy(encoded_buffer.data<void>(), encoded_data.data(), encoded_data.size());

    auto may_leave_out_frame = still_frame_byte_limit.has_value() ? MayLeaveOutFrame::Yes : MayLeaveOutFrame::No;
    async_decode_image(encoded_buffer, ideal_size, mime_type, still_frame_byte_limit, m_decodes.track([this, promise, may_leave_out_frame](IPC::ReplyOr<ImageDecoder::ImageResult> response) {
        if (response.is_error()) {
            promise->reject(Error::from_string_literal("ImageDecoder disconnected"));
            return;
        }
        auto result = response.release_value();
        if (result.has<String>()) {
            dbgln("ImageDecoderClient: Failed to decode image: {}", result.get<String>());
            promise->reject(Error::from_string_literal("Image decoding failed or aborted"));
            return;
        }
        finish_decode(*promise, move(result.get<ImageDecoder::ImageData>()), may_leave_out_frame);
    }));

    return promise;
}

ErrorOr<DecodedFirstFrame> Client::decode_first_frame_synchronously(ReadonlyBytes encoded_data, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type)
{
    verify_event_loop();
    if (encoded_data.is_empty())
        return Error::from_string_literal("No encoded data");

    auto encoded_buffer = TRY(Core::AnonymousBuffer::create_with_size(encoded_data.size()));
    memcpy(encoded_buffer.data<void>(), encoded_data.data(), encoded_data.size());

    auto response_or_error = try_decode_first_frame_synchronously(move(encoded_buffer), ideal_size, move(mime_type));
    if (response_or_error.is_error())
        return Error::from_string_literal("ImageDecoder disconnected");
    auto response = response_or_error.release_value();

    // NB: The decoder parses untrusted data, so its reply is checked rather than trusted.
    auto bitmaps = response.take_bitmaps().bitmaps;
    if (bitmaps.size() != 1 || !bitmaps[0])
        return Error::from_string_literal("Image decoding failed");
    return DecodedFirstFrame { bitmaps[0].release_nonnull(), response.take_color_profile(), response.take_gain_map() };
}

void Client::finish_decode(Core::Promise<DecodedImage>& promise, ImageDecoder::ImageData data, MayLeaveOutFrame may_leave_out_frame)
{
    verify_event_loop();
    auto& [is_animated, loop_count, bitmap_sequence, durations, scale, color_space, session_id, gain_map, natural_size, can_decode_at_reduced_sizes] = data;
    auto& bitmaps = bitmap_sequence.bitmaps;
    auto reject = [&](StringView message) {
        // Nobody else can stop the animation opened for a rejected image.
        if (data.session_id != 0)
            async_stop_animation_decode(data.session_id);
        promise.reject(Error::from_string_view(message));
    };

    if (may_leave_out_frame == MayLeaveOutFrame::Yes && bitmaps.is_empty() && !is_animated && session_id == 0) {
        if (natural_size.is_empty() || Gfx::Bitmap::size_would_overflow(Gfx::BitmapFormat::BGRA8888, natural_size)) {
            reject("Malformed image decoder reply"sv);
            return;
        }
        DecodedImage image;
        image.natural_size = natural_size;
        image.can_decode_at_reduced_sizes = can_decode_at_reduced_sizes;
        promise.resolve(move(image));
        return;
    }

    // The decoder parses untrusted data, so its replies are checked rather than trusted. Every frame has a duration,
    // even in a streaming decode, which sends the durations of all frames but only the first batch of bitmaps.
    auto has_durations_for_bitmaps = session_id != 0 ? durations.size() >= bitmaps.size() : durations.size() == bitmaps.size();
    if (bitmaps.is_empty() || !has_durations_for_bitmaps) {
        reject("Malformed image decoder reply"sv);
        return;
    }

    DecodedImage image;
    image.is_animated = is_animated;
    image.loop_count = loop_count;
    image.session_id = session_id;
    image.scale = scale;
    image.frames.ensure_capacity(bitmaps.size());
    image.color_space = move(color_space);
    if (!is_animated && session_id == 0 && bitmaps.size() == 1)
        image.gain_map = move(gain_map);
    image.natural_size = natural_size;
    image.can_decode_at_reduced_sizes = can_decode_at_reduced_sizes;

    if (session_id != 0) {
        // Streaming animated decode: durations contains ALL frame durations,
        // but bitmaps only contains the first batch.
        image.frame_count = durations.size();
        image.all_durations = move(durations);
    }

    for (size_t i = 0; i < bitmaps.size(); ++i) {
        if (!bitmaps[i]) {
            reject("Invalid bitmap"sv);
            return;
        }

        u32 duration = (session_id != 0) ? image.all_durations[i] : durations[i];
        image.frames.empend(bitmaps[i].release_nonnull(), duration);
    }

    if (session_id != 0)
        m_animation_sessions.set(session_id);
    promise.resolve(move(image));
}

void Client::stop_animation_decode(i64 session_id)
{
    verify_event_loop();
    m_animation_sessions.remove(session_id);
    async_stop_animation_decode(session_id);
}

void Client::verify_event_loop() const
{
    if (Core::EventLoop::is_running())
        VERIFY(&Core::EventLoop::current() == m_creation_event_loop);
}

}
