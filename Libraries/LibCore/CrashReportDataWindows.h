/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCore/CrashReportData.h>

namespace Core::CrashReportData {

CORE_API bool image_at_base(void const* base, Image&);
// Reads only the mapped image, so that a crash handler can call it. An executable does not name itself.
CORE_API ModuleFile module_file_at_base(void const* base);

}
