/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/EnumBits.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <AK/Types.h>
#include <AK/Vector.h>

namespace Sandbox {

struct PathRule {
    enum class Access {
        ReadOnly,
        ReadAndExecute,
        ReadWrite,
    };

    ByteString path;
    Access access { Access::ReadOnly };
    bool is_directory { false };
};

using Access = PathRule::Access;

enum class NetworkAccess {
    Denied,
    Allowed,
    // Only UDP datagrams, sent to any host and received on sockets the helper binds itself, as ICE and mDNS need.
    Datagrams,
};

// System services that a helper may use, in addition to its own Browser endpoint.
enum class SystemService : u16 {
    None = 0,
    Fonts = 1 << 0,
    Audio = 1 << 1,
    VideoDecoding = 1 << 2,
    GPU = 1 << 3,
    // Memory for pictures that the system shares between processes, such as an IOSurface on macOS.
    SharedSurfaces = 1 << 4,
    // Mapping memory for the code that JIT compilers generate.
    JIT = 1 << 5,
    // Enumerating displays and following their refresh, which CoreGraphics and CoreVideo do through the window server.
    Display = 1 << 6,
    // Decoding audio with the platform's codecs, in addition to playing it.
    AudioDecoding = 1 << 7,
    Camera = 1 << 8,
    // Capturing the displays and windows that the user selects, in the system's own picker, which the helper presents,
    // or in the browser's own picker or through the desktop's portal, whose choice the helper is handed.
    ScreenCapture = 1 << 9,
#if defined(AK_OS_MACOS)
    IOSurface = SharedSurfaces,
#endif
};
AK_ENUM_BITWISE_OPERATORS(SystemService);

// Everything a helper may reach beyond its own memory and what the Browser hands it. Each helper has one, which says
// the same thing on every platform. The process that launches the helper reads it, because some platforms can only
// confine a process from outside, and the helper reads it, because the others have a process confine itself.
struct Policy {
    struct Path {
        ByteString path {};
        Access access { Access::ReadOnly };
    };

    // Names the kind of helper, as in the name of its executable. A platform that has to mark what a helper may reach
    // marks it for this name, so it must stay the same from one run to the next.
    StringView name {};
    // Kept as they are given. A platform leaves out the ones that do not exist once it applies them.
    Vector<Path> paths {};
    NetworkAccess network_access { NetworkAccess::Denied };
    SystemService system_services { SystemService::None };
    Vector<ByteString> child_executables {};

    void allow(StringView path, Access access) { paths.append({ ByteString { path }, access }); }
};

}
