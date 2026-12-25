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

NonnullRefPtr<Core::Promise<DecodedImage>> Client::decode_image(Core::AnonymousBuffer encoded_data, Function<ErrorOr<void>(DecodedImage&)> on_resolved, Function<void(Error&)> on_rejected, Optional<Gfx::IntSize> ideal_size)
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

    async_decode_image(move(encoded_data), ideal_size, {}, true, m_decodes.track([promise](IPC::ReplyOr<ImageDecoder::ImageResult> response) {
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

        // The decoder parses untrusted data, so its replies are checked rather than trusted.
        auto& image = result.get<ImageDecoder::ImageData>();
        if (image.first_frame.has_value() && !image.frame_durations.is_empty())
            promise->resolve(move(image));
        else
            promise->reject(Error::from_string_literal("Malformed image decoder reply"));
    }));

    return promise;
}

void Client::verify_event_loop() const
{
    if (Core::EventLoop::is_running())
        VERIFY(&Core::EventLoop::current() == m_creation_event_loop);
}

}
