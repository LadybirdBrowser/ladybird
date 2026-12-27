/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibThreading/Thread.h>
#include <errno.h>
#include <process.h>

#include <AK/Windows.h>

namespace Threading {

ErrorOr<void> Thread::try_start()
{
    VERIFY(!is_started());

    m_state = Threading::ThreadState::Running;

    auto handle = _beginthreadex(
        nullptr,
        static_cast<unsigned>(m_stack_size),
        [](void* argument) -> unsigned {
            auto self = adopt_ref(*static_cast<Thread*>(argument));
            self->m_thread_id = AK::ThreadID::current();

            if (auto description = to_wide_string(self->thread_name()); !description.is_error())
                SetThreadDescription(GetCurrentThread(), description.value().data());

            // NB: A thread that cannot have the class it asked for still works.
            (void)Core::Platform::set_current_thread_qos(self->m_qos);

            self->m_exit_code = self->m_action();
            self->did_exit();
            return 0;
        },
        &NonnullRefPtr(*this).leak_ref(),
        STACK_SIZE_PARAM_IS_A_RESERVATION,
        nullptr);

    if (handle == 0) {
        auto error = errno;
        unref();
        m_state = Threading::ThreadState::Startable;
        return Error::from_errno(error);
    }

    m_handle = Core::Handle::adopt(reinterpret_cast<HANDLE>(handle));
    return {};
}

void Thread::detach_native_thread()
{
    m_handle.close();
}

Result<void*, ThreadError> Thread::join_native_thread()
{
    if (GetThreadId(m_handle.native()) == GetCurrentThreadId())
        return ThreadError { EDEADLK };
    if (WaitForSingleObject(m_handle.native(), INFINITE) != WAIT_OBJECT_0)
        return ThreadError { ESRCH };

    m_handle.close();
    return reinterpret_cast<void*>(m_exit_code);
}

}
