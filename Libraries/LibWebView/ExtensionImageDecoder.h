/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>

namespace WebView {

// Decode the first frame in an ImageDecoder that serves only the browser.
void decode_extension_image(ReadonlyBytes, Optional<Gfx::IntSize> ideal_size, Function<void(RefPtr<Gfx::Bitmap const>)>);

}
