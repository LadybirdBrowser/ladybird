/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Forward.h>

namespace IPC {

// A Mach port name and its disposition on Apple, a handle and its Attachment::Kind on Windows, and a descriptor elsewhere.
struct RawAttachment {
#if defined(AK_OS_WINDOWS)
    uintptr_t value;
#else
    int value;
#endif
    u32 disposition;
};
#if defined(AK_OS_WINDOWS)
static_assert(sizeof(RawAttachment) == 16, "RawAttachment of libipc_rust is written to match this by hand");
#else
static_assert(sizeof(RawAttachment) == 8, "RawAttachment of libipc_rust is written to match this by hand");
#endif

Vector<Attachment> adopt_raw_attachments(ReadonlySpan<RawAttachment>);
Vector<RawAttachment> release_raw_attachments(Vector<Attachment>);
MessageBuffer adopt_encoded_message(ReadonlyBytes, ReadonlySpan<RawAttachment>);

}
