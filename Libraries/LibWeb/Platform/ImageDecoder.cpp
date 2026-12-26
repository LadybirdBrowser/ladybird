/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/Platform/ImageDecoder.h>

using OnDecoded = Function<void(Gfx::DecodedImageFrame const*)>;

extern "C" {

void web_rust_image_decoder_shut_down();
void web_rust_image_decoder_disconnect();
void web_rust_image_decoder_decode_first_frame(ReadonlyBytes encoded_data, OnDecoded*);

void web_image_decoder_connect(LadybirdIPCTransportHandle);
void web_image_decoder_release();
Web::Compositor::CompositorConnection* web_image_decoder_connection_to_frame_client();
void web_image_decoder_call(OnDecoded*, Gfx::DecodedImageFrame const*);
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

void decode_first_frame(ReadonlyBytes encoded_data, OnDecoded on_decoded)
{
    web_rust_image_decoder_decode_first_frame(encoded_data, new OnDecoded(move(on_decoded)));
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

Web::Compositor::CompositorConnection* web_image_decoder_connection_to_frame_client()
{
    return s_host->connection_to_frame_client();
}

void web_image_decoder_call(OnDecoded* on_decoded, Gfx::DecodedImageFrame const* frame)
{
    (*on_decoded)(frame);
}

void web_image_decoder_destroy_callback(OnDecoded* on_decoded)
{
    delete on_decoded;
}
