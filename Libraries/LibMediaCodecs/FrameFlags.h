/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/EnumBits.h>
#include <AK/Types.h>
#include <LibMediaCodecs/VocabularyRustFFI.h>

namespace Media {

enum class FrameFlags : u8 {
    None = FrameFlagBits_None,
    Keyframe = FrameFlagBits_Keyframe,
    // The frame's stream codes the alpha of its pictures beside them, which a frame carries as CodedFrame::alpha_data().
    AlphaIsCodedBesidePictures = FrameFlagBits_AlphaIsCodedBesidePictures,
};
AK_ENUM_BITWISE_OPERATORS(FrameFlags);

}
