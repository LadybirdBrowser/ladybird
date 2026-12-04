/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/NonnullOwnPtr.h>
#include <LibCore/Notifier.h>
#include <LibCore/System.h>
#include <RequestServer/RequestPipe.h>

#include <AK/Windows.h>

namespace RequestServer {

static constexpr size_t body_pipe_buffer_size = 512 * KiB;
static constexpr size_t status_pipe_buffer_size = 4 * KiB;
static constexpr size_t write_buffer_size = 16 * KiB;

static Error error_from_write(DWORD error)
{
    if (error == ERROR_NO_DATA || error == ERROR_BROKEN_PIPE || error == ERROR_PIPE_NOT_CONNECTED)
        return Error::from_errno(EPIPE);
    return Error::from_windows_error(error);
}

struct RequestPipe::Writer {
    AK_ALLOC_WITH_KMALLOC;

    Writer(Core::Handle pipe, Core::Handle event, Kind kind)
        : pipe(move(pipe))
        , event(move(event))
        , kind(kind)
    {
    }

    ErrorOr<void> finish_write_in_flight()
    {
        if (bytes_in_flight == 0)
            return {};
        if (!HasOverlappedIoCompleted(&overlapped))
            return Error::from_errno(EAGAIN);

        auto expected = exchange(bytes_in_flight, 0);
        DWORD written = 0;
        if (!GetOverlappedResult(pipe.native(), &overlapped, &written, FALSE))
            return error_from_write(GetLastError());
        if (written != expected)
            return Error::from_errno(EPIPE);
        return {};
    }

    ErrorOr<size_t> start_write(size_t size)
    {
        overlapped = {};
        overlapped.hEvent = event.native();
        if (!WriteFile(pipe.native(), buffer.data(), static_cast<DWORD>(size), nullptr, &overlapped)) {
            auto error = GetLastError();
            if (error != ERROR_IO_PENDING) {
                SetEvent(event.native());
                return error_from_write(error);
            }
        }
        bytes_in_flight = size;
        return size;
    }

    bool has_write_in_flight() const { return bytes_in_flight != 0 && !HasOverlappedIoCompleted(&overlapped); }

    static void CALLBACK finish_write_after_pipe_is_gone(PTP_CALLBACK_INSTANCE, void* context, PTP_WAIT wait, TP_WAIT_RESULT)
    {
        CloseThreadpoolWait(wait);
        (void)adopt_own(*static_cast<Writer*>(context));
    }

    static void let_go_of(NonnullOwnPtr<Writer> writer)
    {
        if (!writer->has_write_in_flight())
            return;

        auto* lingering_writer = writer.leak_ptr();
        if (auto* wait = CreateThreadpoolWait(finish_write_after_pipe_is_gone, lingering_writer, nullptr)) {
            SetThreadpoolWait(wait, lingering_writer->event.native(), nullptr);
            return;
        }

        CancelIoEx(lingering_writer->pipe.native(), &lingering_writer->overlapped);
        DWORD ignored = 0;
        (void)GetOverlappedResult(lingering_writer->pipe.native(), &lingering_writer->overlapped, &ignored, TRUE);
        (void)adopt_own(*lingering_writer);
    }

    Core::Handle pipe;
    Core::Handle event;
    Kind kind { Kind::Body };
    OVERLAPPED overlapped {};
    size_t bytes_in_flight { 0 };
    Array<u8, write_buffer_size> buffer;
};

RequestPipe::RequestPipe(Core::Handle reader, NonnullOwnPtr<Writer> writer)
    : m_reader(move(reader))
    , m_writer(move(writer))
{
    VERIFY(m_reader.is_valid());
}

RequestPipe::RequestPipe(RequestPipe&& other) = default;

RequestPipe& RequestPipe::operator=(RequestPipe&& other)
{
    if (this != &other) {
        if (m_writer)
            Writer::let_go_of(m_writer.release_nonnull());
        m_reader = move(other.m_reader);
        m_writer = move(other.m_writer);
    }
    return *this;
}

RequestPipe::~RequestPipe()
{
    if (m_writer)
        Writer::let_go_of(m_writer.release_nonnull());
}

ErrorOr<RequestPipe> RequestPipe::create(Kind kind)
{
    auto direction = kind == Kind::Body ? Core::System::PipeDirection::OneWay : Core::System::PipeDirection::Duplex;
    auto buffer_size = kind == Kind::Body ? body_pipe_buffer_size : status_pipe_buffer_size;
    auto ends = TRY(Core::System::unnamed_pipe(direction, buffer_size));

    auto* event = CreateEventW(nullptr, TRUE, TRUE, nullptr);
    if (!event)
        return Error::from_windows_error();

    auto writer = TRY(adopt_nonnull_own_or_enomem(new (nothrow) Writer(move(ends[1]), Core::Handle::adopt(event), kind)));
    return RequestPipe(move(ends[0]), move(writer));
}

ErrorOr<IPC::File> RequestPipe::clone_reader() const
{
    return IPC::File::adopt_handle(TRY(m_reader.duplicate()));
}

ErrorOr<IPC::File> RequestPipe::take_reader()
{
    if (!m_reader.is_valid())
        return Error::from_windows_error(ERROR_INVALID_HANDLE);
    return IPC::File::adopt_handle(move(m_reader));
}

ErrorOr<size_t> RequestPipe::write(ReadonlyBytes bytes)
{
    TRY(m_writer->finish_write_in_flight());

    auto size = min(bytes.size(), write_buffer_size);
    if (size == 0)
        return 0;
    bytes.trim(size).copy_to(m_writer->buffer.span());
    return m_writer->start_write(size);
}

ErrorOr<size_t> RequestPipe::transfer_file(Core::Handle const& file, size_t offset, size_t length)
{
    TRY(m_writer->finish_write_in_flight());

    auto size = min(length, write_buffer_size);
    if (size == 0)
        return 0;

    OVERLAPPED position {};
    position.Offset = static_cast<DWORD>(offset);
    position.OffsetHigh = static_cast<DWORD>(static_cast<u64>(offset) >> 32);
    DWORD bytes_read = 0;
    if (!ReadFile(file.native(), m_writer->buffer.data(), static_cast<DWORD>(size), &bytes_read, &position))
        return Error::from_windows_error();
    if (bytes_read == 0)
        return Error::from_string_literal("The file ended before the range that was to be transferred from it");
    return m_writer->start_write(bytes_read);
}

NonnullRefPtr<Core::Notifier> RequestPipe::create_writer_notifier() const
{
    return Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, m_writer->event, Core::NotificationType::Read);
}

NonnullRefPtr<Core::Notifier> RequestPipe::create_hang_up_notifier() const
{
    VERIFY(m_writer->kind == Kind::Status);
    return Core::Notifier::construct(Core::Notifier::Kind::Pipe, m_writer->pipe, Core::NotificationType::Read);
}

bool RequestPipe::reader_has_gone_away()
{
    VERIFY(m_writer->kind == Kind::Status);
    DWORD available = 0;
    return !PeekNamedPipe(m_writer->pipe.native(), nullptr, 0, nullptr, &available, nullptr);
}

}
