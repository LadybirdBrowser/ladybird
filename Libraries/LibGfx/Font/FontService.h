/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/String.h>
#include <LibGfx/RustFFI.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/File.h>

class FontClientEndpoint;

namespace Gfx {

// Finds, matches and opens the installed fonts for the other processes, on threads of its own. Those processes use it
// through FontDatabase::install_font_service().
class FontService {
    AK_MAKE_NONCOPYABLE(FontService);
    AK_MAKE_NONMOVABLE(FontService);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Serves the fonts in the additional directories next to the installed fonts.
    static NonnullOwnPtr<FontService> create(ReadonlySpan<String> additional_font_directories = {});
    ~FontService();

    // Opens a connection, and returns the end for the other process.
    ErrorOr<IPC::ChannelEnd<FontClientEndpoint>> connect();

    struct Catalog {
        IPC::File file;
        u64 size { 0 };
        u64 generation { 0 };
    };
    // The list of the installed fonts, which no process can change. This waits until the fonts are found.
    ErrorOr<Catalog> clone_catalog();

private:
    explicit FontService(FFI::FontServiceHost* host)
        : m_host(host)
    {
    }

    FFI::FontServiceHost* m_host { nullptr };
};

}
