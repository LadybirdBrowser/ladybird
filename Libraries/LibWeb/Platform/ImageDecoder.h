/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Span.h>
#include <AK/kmalloc.h>
#include <LibGfx/Forward.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

class ImageDecoderServerEndpoint;

// An agent has its images decoded over a connection of its own, which only its thread can use. The connection is in
// Rust/src/image_decoder.rs.
namespace Web::Platform {

// What the process around an agent does for its connection.
struct ImageDecoderHost {
    AK_ALLOC_WITH_KMALLOC;

    // Has the browser connect the decoder's end of a new channel to a decoder.
    Function<void(IPC::ChannelEnd<ImageDecoderServerEndpoint>)> connect;
    // Tells the browser that the agent let go of its decoder, so that the decoder can end.
    Function<void()> release;
    // The connection to the compositor that has a frame client of the decoder, or null.
    Function<Compositor::CompositorConnection*()> connection_to_frame_client { [] { return nullptr; } };
};

WEB_API void set_image_decoder_host(ImageDecoderHost);

// For an agent that goes away, whose pending decodes hold on to its heap.
WEB_API void shut_down_image_decoder();

// Gives up the connection, as if the decoder had crashed. The next image to decode makes a new one.
WEB_API void disconnect_image_decoder();

// Calls back on a later turn with the first frame of the image at its full size, or null if it cannot be decoded.
void decode_first_frame(ReadonlyBytes encoded_data, ESCAPING Function<void(Gfx::DecodedImageFrame const*)> on_decoded);

}
