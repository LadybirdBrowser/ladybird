/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <LibMediaCodecs/GpuDeviceFailure.h>

#ifdef AK_OS_WINDOWS
#    include <AK/Windows.h>
#else
#    include <signal.h>
#endif

namespace Media {

void end_process_after_gpu_device_failure(StringView description)
{
    dbgln("{}, ending the process", description);
#ifdef AK_OS_WINDOWS
    TerminateProcess(GetCurrentProcess(), 1);
#else
    raise(SIGKILL);
#endif
    VERIFY_NOT_REACHED();
}

}
