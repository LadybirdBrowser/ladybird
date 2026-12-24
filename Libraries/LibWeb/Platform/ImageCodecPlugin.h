/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCore/Promise.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/ChannelEnd.h>
#include <LibImageDecoderClient/Client.h>
#include <LibWeb/Export.h>

class ImageDecoderServerEndpoint;

namespace Web::Platform {

using DecodedImage = ImageDecoderClient::DecodedImage;

class WEB_API ImageCodecPlugin {
public:
    static ImageCodecPlugin& the();
    static void install(ImageCodecPlugin&);

    // For an agent that goes away, whose pending decodes hold on to its heap. Takes the plugin that was installed with new.
    static void shut_down();

    virtual ~ImageCodecPlugin();

    // An image that can be decoded at reduced sizes is decoded at the smallest one that still covers ideal_size, if
    // there is one; see Gfx::reduction_denominator_covering(). With a limit, a still image whose frame would take up that
    // many bytes or more is answered from its header, without its frame.
    virtual NonnullRefPtr<Core::Promise<DecodedImage>> decode_image(Core::AnonymousBuffer encoded_data, Optional<Gfx::IntSize> ideal_size, ESCAPING Function<ErrorOr<void>(DecodedImage&)> on_resolved, ESCAPING Function<void(Error&)> on_rejected, Optional<u64> still_frame_byte_limit = {}) = 0;

    // Decodes the first frame of an image at its full size while the caller waits, for a caller that needs the pixels of an
    // image it does not have, or not at that size.
    virtual ErrorOr<Gfx::DecodedImageFrame> decode_first_frame_synchronously(Core::AnonymousBuffer encoded_data) = 0;

    // Has the decoder take the other end of the channel as a further client, which goes along with this one.
    virtual void connect_frame_client(IPC::ChannelEnd<ImageDecoderServerEndpoint>) = 0;
    // Changes when the decoder is replaced, which takes its frame clients with it.
    virtual u64 client_generation() const = 0;
};

}
