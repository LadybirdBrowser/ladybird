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

Core::AnonymousBuffer share_encoded_data(ReadonlyBytes encoded_data)
{
    if (encoded_data.is_empty())
        return {};
    auto buffer = Core::AnonymousBuffer::create_with_size(encoded_data.size());
    if (buffer.is_error()) {
        dbgln("Could not allocate encoded buffer: {}", buffer.error());
        return {};
    }
    encoded_data.copy_to({ buffer.value().data<u8>(), encoded_data.size() });
    return buffer.release_value();
}

NonnullRefPtr<Core::Promise<DecodedImage>> Client::decode_image(Core::AnonymousBuffer encoded_data, Function<ErrorOr<void>(DecodedImage&)> on_resolved, Function<void(Error&)> on_rejected, Optional<Gfx::IntSize> ideal_size, Optional<u64> still_frame_byte_limit)
{
    verify_event_loop();
    auto promise = Core::Promise<DecodedImage>::construct();
    if (on_resolved)
        promise->on_resolution = move(on_resolved);
    if (on_rejected)
        promise->on_rejection = move(on_rejected);

    if (!encoded_data.is_valid()) {
        promise->reject(Error::from_string_literal("No encoded data"));
        return promise;
    }

    auto may_leave_out_frame = still_frame_byte_limit.has_value() ? MayLeaveOutFrame::Yes : MayLeaveOutFrame::No;
    async_decode_image(move(encoded_data), ideal_size, still_frame_byte_limit, m_decodes.track([this, promise, may_leave_out_frame](IPC::ReplyOr<ImageDecoder::ImageResult> response) {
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

ErrorOr<Gfx::DecodedImageFrame> Client::decode_first_frame_synchronously(Core::AnonymousBuffer encoded_data)
{
    verify_event_loop();
    if (!encoded_data.is_valid())
        return Error::from_string_literal("No encoded data");

    auto response_or_error = try_decode_first_frame_synchronously(move(encoded_data));
    if (response_or_error.is_error())
        return Error::from_string_literal("ImageDecoder disconnected");
    auto result = response_or_error.release_value();

    auto* image = result.get_pointer<ImageDecoder::ImageData>();
    if (!image || !image->first_frame.has_value())
        return Error::from_string_literal("Image decoding failed");
    return image->first_frame.release_value();
}

void Client::finish_decode(Core::Promise<DecodedImage>& promise, DecodedImage image, MayLeaveOutFrame may_leave_out_frame)
{
    verify_event_loop();

    // The decoder parses untrusted data, so its replies are checked rather than trusted. Every image has a frame, and only
    // that of a still image is left out.
    bool is_well_formed = !image.frame_durations.is_empty();
    if (!image.first_frame.has_value()) {
        is_well_formed = may_leave_out_frame == MayLeaveOutFrame::Yes && image.frame_durations.size() == 1
            && !image.natural_size.is_empty() && !Gfx::Bitmap::size_would_overflow(Gfx::BitmapFormat::BGRA8888, image.natural_size);
    }
    if (is_well_formed)
        promise.resolve(move(image));
    else
        promise.reject(Error::from_string_literal("Malformed image decoder reply"));
}

void Client::verify_event_loop() const
{
    if (Core::EventLoop::is_running())
        VERIFY(&Core::EventLoop::current() == m_creation_event_loop);
}

}
