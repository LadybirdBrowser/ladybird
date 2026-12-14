/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_DIRECTX

#    include <AK/Windows.h>
#    include <LibGfx/Direct3DContext.h>
#    include <core/SkRefCnt.h>
#    include <gpu/ganesh/d3d/GrD3DTypes.h>

namespace Gfx {

sk_sp<GrD3DMemoryAllocator> create_skia_direct3d_memory_allocator(Direct3DContext const&);

}

#endif
