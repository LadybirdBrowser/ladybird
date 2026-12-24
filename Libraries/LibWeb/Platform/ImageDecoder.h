/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/kmalloc.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>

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
    // Calls back with whether the frame client uses the decoder.
    Function<void(Function<void(bool is_in_use)>)> ask_whether_frame_client_is_in_use { [](auto on_answer) { on_answer(false); } };
};

WEB_API void set_image_decoder_host(ImageDecoderHost);

// For an agent that goes away, whose pending decodes hold on to its heap.
WEB_API void shut_down_image_decoder();

// Gives up the connection, as if the decoder had crashed. The next image to decode makes a new one.
WEB_API void disconnect_image_decoder();

// Has the decoder take the other end of the channel as a further client, which goes along with the connection.
void connect_frame_client_to_image_decoder(IPC::ChannelEnd<ImageDecoderServerEndpoint> const&);
// Changes when the decoder is replaced, which takes its frame client with it.
u64 image_decoder_generation();

// NB: Rust/src/image_decoder.rs mirrors this as FfiDecodedImage.
struct DecodedImage {
    // Null for a still image that reaches the limit from which its frame is left out.
    Gfx::DecodedImageFrame const* first_frame;
    ReadonlySpan<u32> frame_durations;
    u32 loop_count;
    Gfx::IntSize natural_size;
    bool can_decode_at_reduced_sizes;
};

// Calls back on a later turn, with null for an image that cannot be decoded. One that can be decoded at reduced sizes is decoded
// at the smallest one that still covers ideal_size, if there is one; see Gfx::reduction_denominator_covering(). With a limit, a
// still image whose frame would take up that many bytes or more comes without its frame.
void decode_image(Core::AnonymousBuffer const& encoded_data, Optional<Gfx::IntSize> ideal_size, Optional<u64> still_frame_byte_limit, ESCAPING Function<void(DecodedImage const*)> on_decoded);

// Calls back on a later turn with the first frame of the image at its full size, or null if it cannot be decoded.
void decode_first_frame(ReadonlyBytes encoded_data, ESCAPING Function<void(Gfx::DecodedImageFrame const*)> on_decoded);

}
