/*
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/Span.h>
#include <LibCore/Forward.h>
#include <LibCore/Handle.h>
#include <LibIPC/File.h>

namespace RequestServer {

class RequestPipe {
    AK_MAKE_NONCOPYABLE(RequestPipe);

public:
    enum class Kind : u8 {
        Body,
        Status,
    };

    RequestPipe(RequestPipe&& other);
    RequestPipe& operator=(RequestPipe&& other);
    ~RequestPipe();

    static ErrorOr<RequestPipe> create(Kind = Kind::Body);

    ErrorOr<IPC::File> clone_reader() const;
    ErrorOr<IPC::File> take_reader();

    ErrorOr<size_t> write(ReadonlyBytes bytes);
    ErrorOr<size_t> transfer_file(Core::Handle const& file, size_t offset, size_t length);
    NonnullRefPtr<Core::Notifier> create_writer_notifier() const;

    NonnullRefPtr<Core::Notifier> create_hang_up_notifier() const;
    bool reader_has_gone_away();

private:
#if defined(AK_OS_WINDOWS)
    struct Writer;

    RequestPipe(Core::Handle reader, NonnullOwnPtr<Writer> writer);

    Core::Handle m_reader;
    OwnPtr<Writer> m_writer;
#else
    RequestPipe(Core::SocketHandle reader, Core::SocketHandle writer);

    Core::SocketHandle m_reader;
    Core::SocketHandle m_writer;
#endif
};

}
