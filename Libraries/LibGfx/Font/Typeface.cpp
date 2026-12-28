/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Typeface.h>

namespace Gfx {

void Typeface::ref() const
{
    FFI::typeface_rust_ref(this);
}

void Typeface::unref() const
{
    FFI::typeface_rust_unref(this);
}

#ifdef AK_OS_MACOS
void const* Typeface::create_core_text_font() const
{
    return FFI::typeface_rust_create_core_text_font(this);
}
#endif

}

extern "C" {
void ladybird_gfx_rasterizer_data_destroy(void*);
}

extern "C" void ladybird_gfx_rasterizer_data_destroy(void* data)
{
    delete static_cast<Gfx::RasterizerData*>(data);
}
