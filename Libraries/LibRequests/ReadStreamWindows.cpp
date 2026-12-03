/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibCore/Notifier.h>
#include <LibRequests/Request.h>

#include <AK/Windows.h>

namespace Requests {

namespace {

class ResponsePipeStream final : public Stream {
public:
    static ErrorOr<NonnullOwnPtr<ResponsePipeStream>> create(Core::Handle pipe)
    {
        auto* read_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!read_event)
            return Error::from_windows_error();
        return adopt_nonnull_own_or_enomem(new (nothrow) ResponsePipeStream(move(pipe), Core::Handle::adopt(read_event)));
    }

    Core::Handle const& pipe() const { return m_pipe; }

    virtual ErrorOr<Bytes> read_some(Bytes buffer) override
    {
        if (m_is_eof || buffer.is_empty())
            return buffer.trim(0);

        DWORD available = 0;
        if (!PeekNamedPipe(m_pipe.native(), nullptr, 0, nullptr, &available, nullptr))
            return end_of_stream_or_error(buffer, GetLastError());
        if (available == 0)
            return Error::from_errno(EAGAIN);

        OVERLAPPED overlapped {};
        overlapped.hEvent = m_read_event.native();
        auto size = static_cast<DWORD>(min(buffer.size(), static_cast<size_t>(NumericLimits<DWORD>::max())));
        if (!ReadFile(m_pipe.native(), buffer.data(), size, nullptr, &overlapped) && GetLastError() != ERROR_IO_PENDING)
            return end_of_stream_or_error(buffer, GetLastError());

        DWORD bytes_read = 0;
        if (!GetOverlappedResult(m_pipe.native(), &overlapped, &bytes_read, TRUE))
            return end_of_stream_or_error(buffer, GetLastError());
        return buffer.trim(bytes_read);
    }

    virtual ErrorOr<size_t> write_some(ReadonlyBytes) override { return Error::from_errno(EBADF); }
    virtual bool is_eof() const override { return m_is_eof; }
    virtual bool is_open() const override { return m_pipe.is_valid(); }
    virtual void close() override { m_pipe.close(); }

private:
    ResponsePipeStream(Core::Handle pipe, Core::Handle read_event)
        : m_pipe(move(pipe))
        , m_read_event(move(read_event))
    {
    }

    ErrorOr<Bytes> end_of_stream_or_error(Bytes buffer, DWORD error)
    {
        if (error != ERROR_BROKEN_PIPE && error != ERROR_PIPE_NOT_CONNECTED)
            return Error::from_windows_error(error);
        m_is_eof = true;
        return buffer.trim(0);
    }

    Core::Handle m_pipe;
    Core::Handle m_read_event;
    bool m_is_eof { false };
};

}

ErrorOr<NonnullOwnPtr<ReadStream>> ReadStream::create(IPC::File reader)
{
    auto pipe = reader.take_handle();
    if (!pipe.is_valid() || !pipe.is_overlapped())
        return Error::from_string_literal("A response is read from the overlapped end of a pipe");

    auto stream = TRY(ResponsePipeStream::create(move(pipe)));
    auto notifier = Core::Notifier::construct(Core::Notifier::Kind::Pipe, stream->pipe(), Core::Notifier::Type::Read);
    return adopt_own(*new ReadStream(move(stream), move(notifier)));
}

}
