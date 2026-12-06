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
    auto pending_promises = move(m_token_promises);

    // NB: A rejection may start another decode, so whoever holds this client must have let go of it by then. That may also
    //     be the last reference to this client, so nothing here touches it after this.
    if (auto on_death = move(this->on_death))
        on_death();

    for (auto& promise : pending_promises)
        promise.value->reject(Error::from_string_literal("ImageDecoder disconnected"));
}

NonnullRefPtr<Core::Promise<DecodedImage>> Client::decode_image(ReadonlyBytes encoded_data, Function<ErrorOr<void>(DecodedImage&)> on_resolved, Function<void(Error&)> on_rejected, Optional<Gfx::IntSize> ideal_size, Optional<ByteString> mime_type)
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

    i64 request_id = m_next_request_id++;
    m_token_promises.set(request_id, promise);

    async_decode_image(encoded_buffer, ideal_size, mime_type, request_id);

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

void Client::did_decode_image(i64 request_id, bool is_animated, u32 loop_count, Gfx::BitmapSequence bitmap_sequence, Vector<u32> durations, Gfx::FloatPoint scale, Gfx::ColorSpace color_space, i64 session_id, Optional<Gfx::GainMap> gain_map, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes)
{
    verify_event_loop();
    auto bitmaps = move(bitmap_sequence.bitmaps);

    Optional<NonnullRefPtr<Core::Promise<DecodedImage>>> maybe_promise = m_token_promises.take(request_id);

    // NB: A decode that is turned down here leaves nobody to stop the animation it opened, so that is done right away.
    auto stop_animation = [&] {
        if (session_id != 0)
            async_stop_animation_decode(session_id);
    };

    if (!maybe_promise.has_value()) {
        dbgln("ImageDecoderClient: No pending image with request token {}", request_id);
        stop_animation();
        return;
    }
    auto promise = maybe_promise.release_value();

    auto reject = [&](StringView message) {
        stop_animation();
        promise->reject(Error::from_string_view(message));
    };

    // The decoder parses untrusted data, so its replies are checked rather than trusted. Every frame has a duration,
    // even in a streaming decode, which sends the durations of all frames but only the first batch of bitmaps.
    auto has_durations_for_bitmaps = session_id != 0 ? durations.size() >= bitmaps.size() : durations.size() == bitmaps.size();
    if (bitmaps.is_empty() || !has_durations_for_bitmaps) {
        dbgln("ImageDecoderClient: Malformed reply for request {}", request_id);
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
            dbgln("ImageDecoderClient: Invalid bitmap for request {} at index {}", request_id, i);
            reject("Invalid bitmap"sv);
            return;
        }

        u32 duration = (session_id != 0) ? image.all_durations[i] : durations[i];
        image.frames.empend(bitmaps[i].release_nonnull(), duration);
    }

    if (session_id != 0)
        m_animation_sessions.set(session_id);
    promise->resolve(move(image));
}

void Client::did_fail_to_decode_image(i64 request_id, String error_message)
{
    verify_event_loop();
    Optional<NonnullRefPtr<Core::Promise<DecodedImage>>> maybe_promise = m_token_promises.take(request_id);

    if (!maybe_promise.has_value()) {
        dbgln("ImageDecoderClient: No pending image with request token {}", request_id);
        return;
    }
    auto promise = maybe_promise.release_value();

    dbgln("ImageDecoderClient: Failed to decode image with request token {}: {}", request_id, error_message);
    // FIXME: Include the error message in the Error object when Errors are allowed to hold Strings
    promise->reject(Error::from_string_literal("Image decoding failed or aborted"));
}

void Client::did_decode_animation_frames(i64 session_id, Gfx::BitmapSequence bitmap_sequence)
{
    verify_event_loop();
    if (!on_animation_frames_decoded)
        return;

    auto bitmaps = move(bitmap_sequence.bitmaps);
    Vector<NonnullRefPtr<Gfx::Bitmap>> result;
    result.ensure_capacity(bitmaps.size());
    for (auto& bitmap : bitmaps) {
        if (bitmap)
            result.unchecked_append(bitmap.release_nonnull());
    }
    on_animation_frames_decoded(session_id, move(result));
}

void Client::did_fail_animation_decode(i64 session_id, String error_message)
{
    verify_event_loop();
    if (on_animation_decode_failed)
        on_animation_decode_failed(session_id, move(error_message));
}

void Client::request_animation_frames(i64 session_id, u32 start_frame_index, u32 count)
{
    verify_event_loop();
    async_request_animation_frames(session_id, start_frame_index, count);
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
