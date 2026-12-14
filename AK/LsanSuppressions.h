/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#ifdef HAS_ADDRESS_SANITIZER
extern "C" {
char const* __lsan_default_suppressions();
char const* __lsan_default_suppressions()
{
    // Both Skia and Chromium suppress false positive FontConfig leaks
    // https://github.com/google/skia/blob/main/tools/LsanSuppressions.cpp#L20
    // https://chromium.googlesource.com/chromium/src/build/+/master/sanitizers/lsan_suppressions.cc#25
    // Fontconfig stores pattern elements, charset leaves and their arrays as offsets that LSan can't follow.
    return "leak:FcPatternObjectInsertElt\n"
           "leak:FcCharSetFindLeafCreate\n"
           "leak:FcCharSetPutLeaf\n";
}
}
#endif
