/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "StderrCapture.h"

#include <LibCore/System.h>

#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <unistd.h>

namespace TestWeb {

RefPtr<StderrCapture> StderrCapture::start(Function<void(StringView)> on_output)
{
    auto original_fd = MUST(Core::System::dup(STDERR_FILENO));
    auto pipe_fds = MUST(Core::System::pipe2(O_CLOEXEC));
    auto stop_pipe_fds = MUST(Core::System::pipe2(O_CLOEXEC));

    auto read_flags = MUST(Core::System::fcntl(pipe_fds[0].fd(), F_GETFL));
    MUST(Core::System::fcntl(pipe_fds[0].fd(), F_SETFL, read_flags | O_NONBLOCK));

    (void)fflush(stderr);
    if (::dup2(pipe_fds[1].fd(), STDERR_FILENO) < 0) {
        MUST(Core::System::close(original_fd));
        return {};
    }

    auto capture = adopt_ref(*new StderrCapture(original_fd, pipe_fds[0].release(), { stop_pipe_fds[0].release(), stop_pipe_fds[1].release() }, move(on_output)));
    capture->m_thread = Threading::Thread::construct("Stderr capture"sv, [capture = capture.ptr()] -> intptr_t {
        capture->keep_pipe_empty();
        return 0;
    });
    capture->m_thread->start();
    return capture;
}

StderrCapture::StderrCapture(int original_fd, int read_fd, Array<int, 2> stop_pipe_fds, Function<void(StringView)> on_output)
    : m_original_fd(original_fd)
    , m_read_fd(read_fd)
    , m_stop_pipe_fds(stop_pipe_fds)
    , m_on_output(move(on_output))
    , m_event_loop(Core::EventLoop::current_weak())
{
}

void StderrCapture::stop()
{
    (void)fflush(stderr);
    (void)::dup2(m_original_fd, STDERR_FILENO);

    // NB: The thread doesn't wait for the end of the pipe, since a child process may still hold the end that writes.
    MUST(Core::System::close(m_stop_pipe_fds[1]));
    MUST(m_thread->join());
    hand_over_output();
    m_on_output = nullptr;

    MUST(Core::System::close(m_stop_pipe_fds[0]));
    MUST(Core::System::close(m_read_fd));
    MUST(Core::System::close(m_original_fd));
}

void StderrCapture::keep_pipe_empty()
{
    Array<pollfd, 2> poll_fds { {
        { .fd = m_read_fd, .events = POLLIN, .revents = 0 },
        { .fd = m_stop_pipe_fds[0], .events = POLLIN, .revents = 0 },
    } };
    for (;;) {
        if (Core::System::poll(poll_fds, -1).is_error())
            continue;
        bool const should_stop = poll_fds[1].revents != 0;
        read_available_output();
        if (should_stop)
            return;
    }
}

void StderrCapture::read_available_output()
{
    Array<u8, 16 * KiB> buffer;
    for (;;) {
        auto nread = ::read(m_read_fd, buffer.data(), buffer.size());
        if (nread < 0 && errno == EINTR)
            continue;
        if (nread <= 0)
            return;

        bool had_output = false;
        {
            MutexLocker locker(m_mutex);
            had_output = !m_output.is_empty();
            m_output.append(buffer.data(), nread);
        }
        if (!had_output)
            m_event_loop->deferred_invoke([capture = NonnullRefPtr { *this }] { capture->hand_over_output(); });
    }
}

void StderrCapture::hand_over_output()
{
    ByteBuffer output;
    {
        MutexLocker locker(m_mutex);
        swap(output, m_output);
    }
    if (!output.is_empty())
        m_on_output(StringView { output });
}

}
