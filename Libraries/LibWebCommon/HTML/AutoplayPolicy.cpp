/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/AutoplayPolicy.h>

namespace Web::HTML {

Optional<AutoplayPolicy> autoplay_policy_from_string(Utf16View string)
{
    if (string == u"allow-audio-and-video"sv)
        return AutoplayPolicy::AllowAudioAndVideo;
    if (string == u"block-audio"sv)
        return AutoplayPolicy::BlockAudio;
    if (string == u"block-audio-and-video"sv)
        return AutoplayPolicy::BlockAudioAndVideo;
    return {};
}

}
