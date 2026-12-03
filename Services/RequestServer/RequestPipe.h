/*
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibCore/Handle.h>

namespace RequestServer {

class RequestPipe {
    AK_MAKE_NONCOPYABLE(RequestPipe);

public:
    RequestPipe(RequestPipe&& other);
    RequestPipe& operator=(RequestPipe&& other);
    ~RequestPipe();

    static ErrorOr<RequestPipe> create();

    Core::SocketHandle const& reader() const { return m_reader; }
    Core::SocketHandle const& writer() const { return m_writer; }

    ErrorOr<size_t> write(ReadonlyBytes bytes);

private:
    RequestPipe(Core::SocketHandle reader, Core::SocketHandle writer);

    Core::SocketHandle m_reader;
    Core::SocketHandle m_writer;
};

}
