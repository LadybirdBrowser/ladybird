/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Platform/ThreadQoS.h>

#if defined(AK_OS_MACOS)
#    include <errno.h>
#    include <pthread/qos.h>
#endif

// Defined in Rust/src/thread_qos_ffi.rs.
extern "C" {
i32 core_set_current_thread_qos(u8 qos, i32 relative_priority);
#if defined(AK_OS_MACOS)
u32 core_qos_class(u8 qos);
#endif
}

namespace Core::Platform {

ErrorOr<void> set_current_thread_qos(ThreadQoS qos, int relative_priority)
{
    auto error = core_set_current_thread_qos(to_underlying(qos), relative_priority);
    if (error == 0)
        return {};
#if defined(AK_OS_WINDOWS)
    return Error::from_windows_error(static_cast<u32>(error));
#else
    return Error::from_errno(error);
#endif
}

#if defined(AK_OS_MACOS)
ErrorOr<void> apply_thread_qos_to_pthread_attributes(pthread_attr_t& attributes, ThreadQoS qos, int relative_priority)
{
    if (relative_priority > 0 || relative_priority < QOS_MIN_RELATIVE_PRIORITY)
        return Error::from_errno(EINVAL);
    if (auto rc = pthread_attr_set_qos_class_np(&attributes, static_cast<qos_class_t>(core_qos_class(to_underlying(qos))), relative_priority); rc != 0)
        return Error::from_errno(rc);
    return {};
}
#endif

}
