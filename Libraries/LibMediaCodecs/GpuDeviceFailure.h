/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <LibMediaCodecs/Export.h>

namespace Media {

// Ends the process, without a crash report, once the GPU device that decodes video has failed. No decoder on the device
// can recover, and the process that launched this one counts each such exit towards decoding in software instead.
[[noreturn]] MEDIACODECS_API void end_process_after_gpu_device_failure(StringView description);

}
