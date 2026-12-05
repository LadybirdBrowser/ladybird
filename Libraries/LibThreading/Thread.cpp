/*
 * Copyright (c) 2019-2020, Sergey Bugaev <bugaevc@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibThreading/Thread.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

namespace Threading {

Thread::Thread(Function<intptr_t()> action, StringView thread_name)
    : m_action(move(action))
    , m_thread_name(thread_name)
{
}

Thread::~Thread()
{
    if (needs_to_be_joined()) {
        dbgln("Destroying {} while it is still running undetached!", *this);
        [[maybe_unused]] auto res = join();
    }
}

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

ByteString Thread::thread_name() const { return m_thread_name; }

AK::ThreadID Thread::tid() const { return m_thread_id; }

ThreadState Thread::state() const { return m_state; }

bool Thread::is_started() const { return m_state != ThreadState::Startable; }

bool Threading::Thread::needs_to_be_joined() const
{
    auto state = m_state.load();
    return state == ThreadState::Running || state == ThreadState::Exited;
}

bool Threading::Thread::has_exited() const
{
    auto state = m_state.load();
    return state == ThreadState::Joined || state == ThreadState::Exited || state == ThreadState::DetachedExited;
}

void Thread::start()
{
    MUST(try_start());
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
#elif defined(AK_OS_WINDOWS)
                if (auto description = to_wide_string(self->thread_name()); !description.is_error())
                    SetThreadDescription(GetCurrentThread(), description.value().data());
#else
                pthread_setname_np(pthread_self(), thread_name.characters());
#endif
            }

            auto exit_code = self->m_action();

            auto expected = Threading::ThreadState::Running;
            // This code might race with a call to detach().
            if (!self->m_state.compare_exchange_strong(expected, Threading::ThreadState::Exited)) {
                // If the original state was Detached, we need to set to DetachedExited instead.
                if (expected == Threading::ThreadState::Detached) {
                    if (!self->m_state.compare_exchange_strong(expected, Threading::ThreadState::DetachedExited)) {
                        dbgln("Thread logic bug: Found thread state {} while trying to set ExitedDetached state!", expected);
                        VERIFY_NOT_REACHED();
                    }
                } else {
                    dbgln("Thread logic bug: Found thread state {} while trying to set Exited state!", expected);
                    VERIFY_NOT_REACHED();
                }
            }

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

void Thread::detach()
{
    auto expected = Threading::ThreadState::Running;
    // This code might race with the other thread exiting.
    if (!m_state.compare_exchange_strong(expected, Threading::ThreadState::Detached)) {
        if (expected == Threading::ThreadState::Exited)
            return;

        // Always report a precise error before crashing. These kinds of bugs are hard to reproduce.
        dbgln("Thread logic bug: trying to detach {} in state {}, which is neither Started nor Exited", this, expected);
        VERIFY_NOT_REACHED();
    }

    int rc = pthread_detach(m_tid);
    VERIFY(rc == 0);
}

}
