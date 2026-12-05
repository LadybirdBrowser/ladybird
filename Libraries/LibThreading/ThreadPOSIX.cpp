/*
 * Copyright (c) 2019-2020, Sergey Bugaev <bugaevc@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibThreading/Thread.h>

namespace Threading {

ErrorOr<void> Thread::set_priority(int priority)
{
    // MacOS has an extra __opaque field, so list initialization will not compile on MacOS Lagom.
    sched_param scheduling_parameters {};
    scheduling_parameters.sched_priority = priority;
    int result = pthread_setschedparam(m_tid, 0, &scheduling_parameters);
    if (result != 0)
        return Error::from_errno(result);
    return {};
}

ErrorOr<void> Thread::try_start()
{
    VERIFY(!is_started());

    // Set this first so that the other thread starts out seeing m_state == Running.
    m_state = Threading::ThreadState::Running;

    pthread_attr_t attr;
    pthread_attr_init(&attr);
    auto stack_size = m_stack_size;
#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID) && !defined(AK_LIBC_GLIBC)
    // musl gives a thread only 128 KiB of stack by default, where glibc gives it as much as the main thread's stack size
    // limit, which is 8 MiB on most systems. Deep recursion in script, regular expressions, or layout would overflow it.
    if (stack_size == 0)
        stack_size = 8 * MiB;
#endif
    if (stack_size > 0)
        pthread_attr_setstacksize(&attr, stack_size);
#if defined(AK_OS_MACOS)
    MUST(Core::Platform::apply_thread_qos_to_pthread_attributes(attr, m_qos));
#endif

    int rc = pthread_create(
        &m_tid,
        &attr,
        [](void* arg) -> void* {
            auto self = adopt_ref(*static_cast<Thread*>(arg));
            self->m_thread_id = AK::ThreadID::current();

            {
                // pthread_setname_np expects a 16-byte or shorter null-terminated C string.
                auto thread_name = self->thread_name().substring(0, min(self->thread_name().length(), 15));
#if defined(AK_OS_MACOS)
                pthread_setname_np(thread_name.characters());
#elif defined(AK_OS_OPENBSD)
                pthread_set_name_np(pthread_self(), thread_name.characters());
#elif defined(AK_OS_NETBSD)
                pthread_setname_np(pthread_self(), "%s", const_cast<char*>(thread_name.characters()));
#else
                pthread_setname_np(pthread_self(), thread_name.characters());
#endif
            }

            auto exit_code = self->m_action();
            self->did_exit();
            return reinterpret_cast<void*>(exit_code);
        },
        &NonnullRefPtr(*this).leak_ref());

    pthread_attr_destroy(&attr);

    if (rc != 0) {
        // NB: The thread would have adopted this reference.
        unref();
        m_state = Threading::ThreadState::Startable;
        return Error::from_errno(rc);
    }
    return {};
}

void Thread::detach_native_thread()
{
    int rc = pthread_detach(m_tid);
    VERIFY(rc == 0);
}

Result<void*, ThreadError> Thread::join_native_thread()
{
    void* thread_return = nullptr;
    int rc = pthread_join(m_tid, &thread_return);
    if (rc != 0) {
        return ThreadError { rc };
    }
    return thread_return;
}

}
