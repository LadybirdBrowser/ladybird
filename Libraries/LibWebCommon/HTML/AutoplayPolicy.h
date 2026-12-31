/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::HTML {

enum class AutoplayPolicy : u8 {
    AllowAudioAndVideo,
    BlockAudio,
    BlockAudioAndVideo,
};

}
