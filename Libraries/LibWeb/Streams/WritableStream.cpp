/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/Runtime/VM.h>
#include <LibWeb/Streams/WritableStream.h>

namespace Web::Streams {

extern "C" {

// Defined in Bindings/Rust/src/streams/exports.rs.
void* web_rust_writable_stream_create(void* realm);
void web_rust_writable_stream_set_up(void* realm, void* stream, WriteAlgorithm* write_algorithm, double high_water_mark);
}

GC::Ref<WritableStream> WritableStream::create(JS::Realm& realm)
{
    return GC::Ref { *static_cast<WritableStream*>(web_rust_writable_stream_create(&realm)) };
}

// https://streams.spec.whatwg.org/#writablestream-set-up
void WritableStream::set_up(JS::Realm& realm, GC::Ref<WriteAlgorithm> write_algorithm, double high_water_mark)
{
    web_rust_writable_stream_set_up(&realm, this, write_algorithm.ptr(), high_water_mark);
}

}
