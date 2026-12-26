/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/AtomicRefCounted.h>
#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefPtr.h>
#include <AK/StringView.h>
#include <LibCore/EventLoop.h>
#include <LibThreading/Thread.h>

namespace TestWeb {

// Captures what this process writes to its own stderr. A thread of its own keeps the pipe behind it empty, as a thread
// that writes more at once than the pipe holds can't empty it.
class StderrCapture final : public AtomicRefCounted<StderrCapture> {
public:
    // The callback runs on the event loop of the current thread.
    static RefPtr<StderrCapture> start(Function<void(StringView)> on_output);

    // Restores stderr, and hands over what was written to it until then.
    void stop();

    int original_fd() const { return m_original_fd; }

private:
    StderrCapture(int original_fd, int read_fd, Array<int, 2> stop_pipe_fds, Function<void(StringView)> on_output);

    void keep_pipe_empty();
    void read_available_output();
    void hand_over_output();

    int const m_original_fd;
    int const m_read_fd;
    Array<int, 2> const m_stop_pipe_fds;
    Function<void(StringView)> m_on_output;
    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop;
    RefPtr<Threading::Thread> m_thread;

    // NB: Nothing may write to stderr with this locked, as the thread needs it to empty the pipe.
    Mutex m_mutex;
    ByteBuffer m_output;
};

}
