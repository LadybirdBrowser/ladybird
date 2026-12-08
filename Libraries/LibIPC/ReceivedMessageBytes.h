/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>

namespace IPC {

// One reference to the bytes of a received message, as Rust is handed it, which destroy() gives back from any thread:
// `libipc_rust::cpp_connection::FfiReceivedMessageBytes`.
struct FfiReceivedMessageBytes {
    ReadonlyBytes bytes;
    void* owner;
    void (*destroy)(void* owner);
};
static_assert(sizeof(FfiReceivedMessageBytes) == 4 * sizeof(void*), "FfiReceivedMessageBytes of libipc_rust is written to match this by hand");

class ReceivedMessageBytes {
public:
    ReceivedMessageBytes();
    ReceivedMessageBytes(ReceivedMessageBytes const&);
    ReceivedMessageBytes(ReceivedMessageBytes&&);
    ~ReceivedMessageBytes();

    ReceivedMessageBytes& operator=(ReceivedMessageBytes const&);
    ReceivedMessageBytes& operator=(ReceivedMessageBytes&&);

    // Takes over immutable storage that something outside AK owns, such as the Rust transport.
    // release() may run on any thread.
    static ReceivedMessageBytes adopt_foreign_storage(ReadonlyBytes, void* owner, void (*release)(void* owner));

    ReadonlyBytes bytes() const;
    bool is_empty() const { return bytes().is_empty(); }
    FfiReceivedMessageBytes release_to_ffi();

private:
    class Impl;

    explicit ReceivedMessageBytes(NonnullRefPtr<Impl>);

    RefPtr<Impl> m_impl;
};

}
