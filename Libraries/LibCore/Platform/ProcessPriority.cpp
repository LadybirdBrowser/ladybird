/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Types.h>
#include <LibCore/Platform/ProcessPriority.h>

// Defined in Rust/src/process_priority_ffi.rs.
extern "C" i32 core_set_process_in_background(i32 process_id, bool in_background);

namespace Core::Platform {

ErrorOr<void> set_process_in_background(pid_t process_id, RunInBackground in_background)
{
    auto error = core_set_process_in_background(process_id, in_background == RunInBackground::Yes);
    if (error == 0)
        return {};
#if defined(AK_OS_WINDOWS)
    return Error::from_windows_error(static_cast<u32>(error));
#else
    return Error::from_errno(error);
#endif
}

}
