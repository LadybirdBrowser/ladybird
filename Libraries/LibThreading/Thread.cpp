/*
 * Copyright (c) 2019-2020, Sergey Bugaev <bugaevc@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibThreading/Thread.h>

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

void Thread::did_exit()
{
    auto expected = Threading::ThreadState::Running;
    // This code might race with a call to detach().
    if (!m_state.compare_exchange_strong(expected, Threading::ThreadState::Exited)) {
        // If the original state was Detached, we need to set to DetachedExited instead.
        if (expected == Threading::ThreadState::Detached) {
            if (!m_state.compare_exchange_strong(expected, Threading::ThreadState::DetachedExited)) {
                dbgln("Thread logic bug: Found thread state {} while trying to set ExitedDetached state!", expected);
                VERIFY_NOT_REACHED();
            }
        } else {
            dbgln("Thread logic bug: Found thread state {} while trying to set Exited state!", expected);
            VERIFY_NOT_REACHED();
        }
    }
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

    detach_native_thread();
}

}
