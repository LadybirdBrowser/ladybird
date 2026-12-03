/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <LibCore/System.h>
#include <LibThreading/Thread.h>
#include <LibWebView/HelperOutputRelay.h>
#include <fcntl.h>

#include <AK/Windows.h>

namespace WebView {

class HelperOutputRelay::Pipe {
    AK_MAKE_NONCOPYABLE(Pipe);
    AK_MAKE_NONMOVABLE(Pipe);

public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<Pipe>> create(HANDLE console)
    {
        // The end that is read is overlapped, so that the thread can be told to stop while it waits for a helper to
        // write something.
        auto ends = TRY(Core::System::pipe2(O_CLOEXEC));
        auto* stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        auto* read_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!stop_event || !read_event) {
            auto error = Error::from_windows_error();
            if (stop_event)
                CloseHandle(stop_event);
            if (read_event)
                CloseHandle(read_event);
            return error;
        }
        return adopt_own(*new Pipe(console, ends[0].release(), move(ends[1]), stop_event, read_event));
    }

    ~Pipe()
    {
        SetEvent(m_stop_event);
        (void)m_thread->join();
        CloseHandle(m_read_end);
        CloseHandle(m_stop_event);
        CloseHandle(m_read_event);
    }

    Core::Handle const& write_end() const { return m_write_end; }

private:
    Pipe(HANDLE console, HANDLE read_end, Core::Handle write_end, HANDLE stop_event, HANDLE read_event)
        : m_console(console)
        , m_read_end(read_end)
        , m_write_end(move(write_end))
        , m_stop_event(stop_event)
        , m_read_event(read_event)
        , m_thread(Threading::Thread::construct("Helper output"sv, [this] { return relay(); }))
    {
        m_thread->start();
    }

    // Reads what is in the pipe, waiting for a helper to write something if asked to. Returns nothing once the thread
    // was told to stop while it waited, or the pipe is of no use anymore.
    Optional<DWORD> read(Bytes buffer, bool wait_for_output)
    {
        if (!wait_for_output) {
            DWORD available = 0;
            if (!PeekNamedPipe(m_read_end, nullptr, 0, nullptr, &available, nullptr) || available == 0)
                return {};
        }

        OVERLAPPED overlapped {};
        overlapped.hEvent = m_read_event;
        DWORD bytes_read = 0;
        if (ReadFile(m_read_end, buffer.data(), static_cast<DWORD>(buffer.size()), &bytes_read, &overlapped))
            return bytes_read;
        if (GetLastError() != ERROR_IO_PENDING)
            return {};

        Array<HANDLE, 2> handles { m_read_event, m_stop_event };
        if (WaitForMultipleObjects(static_cast<DWORD>(handles.size()), handles.data(), FALSE, INFINITE) != WAIT_OBJECT_0) {
            CancelIoEx(m_read_end, &overlapped);
            // The read may have completed before it was cancelled, with output that must not be lost.
            if (GetOverlappedResult(m_read_end, &overlapped, &bytes_read, TRUE) && bytes_read > 0)
                return bytes_read;
            return {};
        }
        if (!GetOverlappedResult(m_read_end, &overlapped, &bytes_read, FALSE))
            return {};
        return bytes_read;
    }

    void print(ReadonlyBytes output)
    {
        while (!output.is_empty()) {
            DWORD bytes_written = 0;
            if (!WriteFile(m_console, output.data(), static_cast<DWORD>(output.size()), &bytes_written, nullptr) || bytes_written == 0)
                return;
            output = output.slice(bytes_written);
        }
    }

    intptr_t relay()
    {
        Array<u8, 16 * KiB> buffer;
        while (WaitForSingleObject(m_stop_event, 0) != WAIT_OBJECT_0) {
            auto bytes_read = read(buffer, true);
            if (!bytes_read.has_value())
                break;
            print(buffer.span().trim(*bytes_read));
        }

        // Told to stop: print what the helpers wrote before that. A helper that is still writing must not keep this
        // thread, and with it the Browser, from ending, so no more is taken than the pipe can hold at once.
        static constexpr size_t most_reads_after_stopping = 8;
        for (size_t reads = 0; reads < most_reads_after_stopping; ++reads) {
            auto bytes_read = read(buffer, false);
            if (!bytes_read.has_value())
                break;
            print(buffer.span().trim(*bytes_read));
        }
        return 0;
    }

    HANDLE m_console { nullptr };
    HANDLE m_read_end { nullptr };
    Core::Handle m_write_end;
    HANDLE m_stop_event { nullptr };
    HANDLE m_read_event { nullptr };
    NonnullRefPtr<Threading::Thread> m_thread;
};

NonnullOwnPtr<HelperOutputRelay> HelperOutputRelay::create()
{
    return adopt_own(*new HelperOutputRelay);
}

HelperOutputRelay::HelperOutputRelay() = default;
HelperOutputRelay::~HelperOutputRelay() = default;

Core::StandardStream HelperOutputRelay::stream_for_helpers(Stream stream)
{
    auto* own_stream = GetStdHandle(stream == Stream::Output ? STD_OUTPUT_HANDLE : STD_ERROR_HANDLE);
    if (!own_stream || own_stream == INVALID_HANDLE_VALUE)
        return Core::StandardStream::null_device();

    // NB: Only a console has a console mode. A helper can write to a file or a pipe of ours as it is.
    DWORD console_mode = 0;
    if (!GetConsoleMode(own_stream, &console_mode))
        return Core::StandardStream::inherited();

    auto index = to_underlying(stream);
    if (!m_was_asked_for[index]) {
        m_was_asked_for[index] = true;
        if (auto pipe = Pipe::create(own_stream); pipe.is_error())
            warnln("Helpers cannot print to the console: {}", pipe.error());
        else
            m_pipes[index] = pipe.release_value();
    }
    if (!m_pipes[index])
        return Core::StandardStream::null_device();
    return Core::StandardStream::handle(m_pipes[index]->write_end());
}

}
