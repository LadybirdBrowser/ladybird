/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/RasterizerData.h>

extern "C" {
void ladybird_gfx_rasterizer_data_destroy(void*);
}

extern "C" void ladybird_gfx_rasterizer_data_destroy(void* data)
{
    delete static_cast<Gfx::RasterizerData*>(data);
}
