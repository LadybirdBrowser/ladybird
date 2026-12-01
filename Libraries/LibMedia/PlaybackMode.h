/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Media {

enum class PlaybackMode : u8 {
    Default,
    // Media that plays as it is captured, such as a MediaStream. The clock runs in real time whether or not there is
    // data for it, and the playback rate is always 1.
    Live,
};

}
