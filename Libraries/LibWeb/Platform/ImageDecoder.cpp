/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibImageDecoderClient/Client.h>
#include <LibWeb/Platform/ImageDecoder.h>

using Web::Platform::DecodedImage;
using OnDecoded = Function<void(DecodedImage const*)>;

extern "C" {

void web_rust_image_decoder_shut_down();
void web_rust_image_decoder_disconnect();
void web_rust_image_decoder_frame_client_answered(bool is_in_use);
u64 web_rust_image_decoder_generation();
void web_rust_image_decoder_connect_frame_client(LadybirdIPCTransportHandle);
void web_rust_image_decoder_decode_image(Core::Handle::NativeType encoded_data, u64 encoded_data_size, Gfx::IntSize const* ideal_size, u64 const* still_frame_byte_limit, OnDecoded*);

void web_image_decoder_connect(LadybirdIPCTransportHandle);
void web_image_decoder_release();
void web_image_decoder_ask_whether_frame_client_is_in_use();
void web_image_decoder_call(OnDecoded*, DecodedImage const*);
void web_image_decoder_destroy_callback(OnDecoded*);
}

namespace Web::Platform {

static thread_local ImageDecoderHost* s_host;

void set_image_decoder_host(ImageDecoderHost host)
{
    VERIFY(!s_host);
    s_host = new ImageDecoderHost(move(host));
}

void shut_down_image_decoder()
{
    web_rust_image_decoder_shut_down();
    delete exchange(s_host, nullptr);
}

void disconnect_image_decoder()
{
    web_rust_image_decoder_disconnect();
}

void connect_frame_client_to_image_decoder(IPC::ChannelEnd<ImageDecoderServerEndpoint> const& frame_client)
{
    auto handed_over = frame_client.handle().hand_over_to_rust([](auto handle) { web_rust_image_decoder_connect_frame_client(handle); });
    if (handed_over.is_error())
        dbgln("Could not hand a frame client to the image decoder: {}", handed_over.error());
}

u64 image_decoder_generation()
{
    return web_rust_image_decoder_generation();
}

void decode_image(Core::AnonymousBuffer const& encoded_data, Optional<Gfx::IntSize> ideal_size, Optional<u64> still_frame_byte_limit, Function<void(DecodedImage const*)> on_decoded)
{
    if (!encoded_data.is_valid()) {
        Core::deferred_invoke([on_decoded = move(on_decoded)] { on_decoded(nullptr); });
        return;
    }
    web_rust_image_decoder_decode_image(encoded_data.handle().native(), encoded_data.size(), ideal_size.has_value() ? &*ideal_size : nullptr, still_frame_byte_limit.has_value() ? &*still_frame_byte_limit : nullptr, new OnDecoded(move(on_decoded)));
}

void decode_first_frame(ReadonlyBytes encoded_data, Function<void(Gfx::DecodedImageFrame const*)> on_decoded)
{
    decode_image(ImageDecoderClient::share_encoded_data(encoded_data), {}, {}, [on_decoded = move(on_decoded)](auto const* image) {
        on_decoded(image ? image->first_frame : nullptr);
    });
}

}

using Web::Platform::s_host;

void web_image_decoder_connect(LadybirdIPCTransportHandle end)
{
    VERIFY(s_host);
    s_host->connect(IPC::ChannelEnd<ImageDecoderServerEndpoint> { IPC::transport_handle_from_ffi(end) });
}

void web_image_decoder_release()
{
    s_host->release();
}

void web_image_decoder_ask_whether_frame_client_is_in_use()
{
    s_host->ask_whether_frame_client_is_in_use([](bool is_in_use) { web_rust_image_decoder_frame_client_answered(is_in_use); });
}

void web_image_decoder_call(OnDecoded* on_decoded, DecodedImage const* image)
{
    (*on_decoded)(image);
}

void web_image_decoder_destroy_callback(OnDecoded* on_decoded)
{
    delete on_decoded;
}
