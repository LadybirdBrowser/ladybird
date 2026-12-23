/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Dex♪ <dexes.ttp@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <LibCore/Promise.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/Forward.h>
#include <LibGfx/GainMap.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Forward.h>
#include <LibWeb/Export.h>

class ImageDecoderServerEndpoint;

namespace Web::Platform {

struct Frame {
    RefPtr<Gfx::Bitmap> bitmap;
    size_t duration { 0 };
};

struct DecodedImage {
    bool is_animated { false };
    u32 loop_count { 0 };
    u32 frame_count { 0 };
    // Empty for a still image that reached the limit from which its frame is left out.
    Vector<Frame> frames;
    Vector<u32> all_durations;
    Gfx::ColorSpace color_space;
    i64 session_id { 0 };
    Optional<Gfx::GainMap> gain_map {};
    // The size of the image, which its frames have unless it can be decoded at reduced sizes.
    Gfx::IntSize natural_size;
    bool can_decode_at_reduced_sizes { false };
};

struct DecodedFirstFrame {
    NonnullRefPtr<Gfx::Bitmap> bitmap;
    Gfx::ColorSpace color_space;
    Optional<Gfx::GainMap> gain_map {};
};

class WEB_API ImageCodecPlugin {
public:
    static ImageCodecPlugin& the();
    static void install(ImageCodecPlugin&);

    // For an agent that goes away, whose pending decodes hold on to its heap. Takes the plugin that was installed with new.
    static void shut_down();

    virtual ~ImageCodecPlugin();

    // An image that can be decoded at reduced sizes is decoded at the smallest one that still covers ideal_size, if
    // there is one; see Gfx::ImageDecoderPlugin::frame(). With a limit, a still image whose frame would take up that many
    // bytes or more is answered from its header, without its frame.
    virtual NonnullRefPtr<Core::Promise<DecodedImage>> decode_image(ReadonlyBytes, Optional<Gfx::IntSize> ideal_size, ESCAPING Function<ErrorOr<void>(DecodedImage&)> on_resolved, ESCAPING Function<void(Error&)> on_rejected, Optional<u64> still_frame_byte_limit = {}) = 0;

    // Decodes the first frame of an image while the caller waits, for a caller that needs the pixels of an image it
    // decoded before, either again after discarding them or at a larger size than it has.
    virtual ErrorOr<DecodedFirstFrame> decode_first_frame_synchronously(ReadonlyBytes, Optional<Gfx::IntSize> ideal_size) = 0;

    virtual void stop_animation_decode(i64 session_id) = 0;

    // Has the decoder take the other end of the channel as a client that can ask for frames of this client's animation
    // sessions.
    virtual void connect_frame_client(IPC::ChannelEnd<ImageDecoderServerEndpoint>) = 0;
    // Changes when the decoder is replaced, which takes its sessions and frame clients with it.
    virtual u64 client_generation() const = 0;
};

}
