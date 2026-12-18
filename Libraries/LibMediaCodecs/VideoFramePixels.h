/*
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Variant.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibMediaCodecs/Forward.h>

namespace Media {

using VideoFramePixels = Variant<Core::AnonymousBuffer, NonnullRefPtr<VideoSurface>>;

}
