/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Platform.h>
#include <AK/kmalloc.h>
#include <LibCore/Process.h>
#include <LibWebView/Forward.h>

#if !defined(AK_OS_WINDOWS)
#    error "Only on Windows does a helper have to be kept from the console of the Browser"
#endif

namespace WebView {

// A helper is started without a console, so that it cannot read what is typed into the one that the Browser shares
// with the shell that started it, nor type into it. What a helper prints to a standard stream of the Browser that is
// a console therefore goes into a pipe, and a thread here prints what comes out of the pipe. Every helper writes to the
// same pipe, as every one of them would write to the same console.
class HelperOutputRelay {
    AK_MAKE_NONCOPYABLE(HelperOutputRelay);
    AK_MAKE_NONMOVABLE(HelperOutputRelay);

public:
    AK_ALLOC_WITH_KMALLOC;

    enum class Stream : u8 {
        Output,
        Error,
    };

    static NonnullOwnPtr<HelperOutputRelay> create();
    // Prints what the helpers have written so far, and then stops.
    ~HelperOutputRelay();

    // What a helper gets as the given standard stream: the pipe where the Browser's own is a console, the Browser's own
    // where it is a file or a pipe, and the null device where the Browser has none.
    Core::StandardStream stream_for_helpers(Stream);

private:
    HelperOutputRelay();

    class Pipe;
    Array<OwnPtr<Pipe>, 2> m_pipes;
    Array<bool, 2> m_was_asked_for {};
};

}
