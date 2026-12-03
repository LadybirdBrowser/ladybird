/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>

#if !defined(AK_OS_WINDOWS)
#    error "Only on Windows does a process have another open what it may not open itself"
#endif

namespace Core {

// On Windows, a process in a sandbox may be kept from opening anything by name, and then it has the process that
// launched it open what its sandbox still lets it have. Whatever such a process reaches that process through is
// installed here, and what opens files in this library asks it once the system has refused. Nothing is installed in a
// process that is not in a sandbox.
class CORE_API AccessBroker {
public:
    virtual ~AccessBroker() = default;

    enum class File : u8 {
        // To read what is in a file, or which files are in a directory.
        Contents,
        // To read what the system knows about a file or a directory, such as its size.
        Attributes,
    };
    // A handle to the file or directory at the path, which allows what it was asked for and nothing else. Nothing is
    // ever opened to be written to.
    virtual ErrorOr<Handle> open_file(StringView path, File) = 0;

    // A handle to the device that the sockets of a thread are polled through.
    virtual ErrorOr<Handle> open_socket_poller() = 0;

    static AccessBroker* the();
    // The broker is not owned: it is installed once, and lives for as long as the process does.
    static void install(AccessBroker&);
};

}
