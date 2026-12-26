/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibCompositing/RustFFI.h>

namespace Compositing {

static u64 s_next_generation_of_replaced_pixels = 1;

RegisteredImageFrame::RegisteredImageFrame(Gfx::DecodedImageFrame frame)
    : m_frame(move(frame))
    , m_natural_size(m_frame->size())
{
}

RegisteredImageFrame::RegisteredImageFrame(EncodedImageResource image)
    : m_frame(move(image.pixels))
    , m_natural_size(image.natural_size)
{
}

bool RegisteredImageFrame::should_force_dark(bool as_fill) const
{
    // Classifying costs a walk over the pixels and the answer never changes for a given frame — so it's worked out on
    // first use, and kept.
    if (!m_force_dark_verdict.has_value()) {
        if (!m_frame.has_value())
            return false;
        m_force_dark_verdict = ImageForceDarkVerdict {
            .as_image = RustFFI::ladybird_web_force_dark_should_filter_image(&*m_frame),
            .as_fill = RustFFI::ladybird_web_force_dark_should_filter_fill_image(&*m_frame),
        };
    }
    return as_fill ? m_force_dark_verdict->as_fill : m_force_dark_verdict->as_image;
}

void RegisteredImageFrame::replace_pixels(Optional<Gfx::DecodedImageFrame> frame)
{
    // NB: Whether force-dark filters the image stays as it was, so that it does not flip between the frames of one
    //     image.
    m_frame = move(frame);
    m_generation_of_replaced_pixels = s_next_generation_of_replaced_pixels++;
}

void RegisteredImageFrames::register_image_frame(DisplayListImageFrameResource resource)
{
    m_image_frames_by_id.set(resource.id.value(), make_ref_counted<RegisteredImageFrame>(move(resource.frame)));
}

void RegisteredImageFrames::register_encoded_image(EncodedImageResource resource)
{
    auto id = resource.id.value();
    m_image_frames_by_id.set(id, make_ref_counted<RegisteredImageFrame>(move(resource)));
}

void RegisteredImageFrames::unregister_image_frame(ImageFrameResourceId id)
{
    m_image_frames_by_id.remove(id.value());
}

RefPtr<RegisteredImageFrame> RegisteredImageFrames::image_frame(ImageFrameResourceId id) const
{
    auto image_frame = m_image_frames_by_id.find(id.value());
    if (image_frame == m_image_frames_by_id.end())
        return nullptr;
    return image_frame->value;
}

}
