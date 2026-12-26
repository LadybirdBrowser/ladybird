/*
 * Copyright (c) 2020, Sergey Bugaev <bugaevc@serenityos.org>
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/StdLibExtras.h>
#include <LibCore/Forward.h>
#include <LibCore/Handle.h>

#if defined(AK_OS_WINDOWS)
#    include <LibIPC/Attachment.h>
#endif

namespace IPC {

class File {
    AK_MAKE_NONCOPYABLE(File);

public:
    File() = default;

    static File adopt_file(NonnullOwnPtr<Core::File> file);
    static File adopt_handle(Core::Handle);
    static File adopt_socket(Core::SocketHandle);
#if !defined(AK_OS_WINDOWS)
    static File adopt_fd(int fd);
    static ErrorOr<File> clone_fd(int fd);
#endif

    File(File&& other);
    File& operator=(File&& other);

    ErrorOr<File> clone() const;

    ~File();

#if !defined(AK_OS_WINDOWS)
    int fd() const;
#endif

    // This is 'const' since generated IPC messages expose all parameters by const reference.
#if !defined(AK_OS_WINDOWS)
    [[nodiscard]] int take_fd() const;
#endif
    [[nodiscard]] Core::Handle take_handle() const;

#if defined(AK_OS_WINDOWS)
    // A handle to memory with these bytes that no process can change, not even one that receives the handle.
    static ErrorOr<File> create_immutable(ReadonlyBytes);

    static File adopt_attachment(Attachment);
    [[nodiscard]] Attachment take_attachment() const;
#endif

private:
#if defined(AK_OS_WINDOWS)
    explicit File(Attachment);

    mutable Attachment m_attachment;
#else
    explicit File(int fd);

    mutable int m_fd { -1 };
#endif
};

}
