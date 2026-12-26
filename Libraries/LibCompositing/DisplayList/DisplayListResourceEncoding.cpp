/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibIPC/Encoder.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::DisplayListImageFrameResource const& resource)
{
    TRY(encoder.encode(resource.id));
    TRY(encoder.encode(resource.frame));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::ImageAnimation const& animation)
{
    TRY(encoder.encode(animation.frame_durations_in_milliseconds));
    TRY(encoder.encode(animation.loop_count));
    TRY(encoder.encode(animation.start_time));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, Compositing::EncodedImageResource const& resource)
{
    TRY(encoder.encode(resource.id));
    TRY(encoder.encode(resource.natural_size));
    TRY(encoder.encode(resource.can_decode_at_reduced_sizes));
    TRY(encoder.encode(resource.encoded_data));
    TRY(encoder.encode(resource.pixels));
    TRY(encoder.encode(resource.animation));
    return {};
}

}
