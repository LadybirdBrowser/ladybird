/*
 * Copyright (c) 2023, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibWeb/Bindings/ReadableStreamDefaultReader.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/WebIDL/Promise.h>

namespace Web::Streams {

// https://streams.spec.whatwg.org/#read-request
// NB: A read request of LibWeb's C++ code gets the bytes of a chunk that is a Uint8Array object, and none for any
//     other chunk.
class WEB_API ReadRequest : public GC::Cell {
    GC_CELL(ReadRequest, GC::Cell);

public:
    virtual ~ReadRequest() override = default;

    virtual void on_chunk(Optional<ByteBuffer> bytes) = 0;
    virtual void on_close() = 0;
    virtual void on_error(StreamError) = 0;
};

// https://streams.spec.whatwg.org/#readablestreamdefaultreader
// The C++ side of a ReadableStreamDefaultReader, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/streams):
// what the specifications that LibWeb implements in C++ use to read streams.
class WEB_API ReadableStreamDefaultReader : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ReadableStreamDefaultReader, readable_stream_default_reader)

public:
    using SuccessSteps = GC::Function<void(ByteBuffer)>;
    using FailureSteps = GC::Function<void(StreamError)>;

    // https://streams.spec.whatwg.org/#default-reader-read
    GC::Ref<WebIDL::Promise> read();

    // https://streams.spec.whatwg.org/#readablestreamdefaultreader-read-a-chunk
    void read_a_chunk(ReadRequest&);

    // https://streams.spec.whatwg.org/#readablestreamdefaultreader-read-all-bytes
    void read_all_bytes(GC::Ref<SuccessSteps>, GC::Ref<FailureSteps>);

    // https://streams.spec.whatwg.org/#generic-reader-cancel, with undefined as the reason.
    GC::Ref<WebIDL::Promise> cancel();

    // The settings object of the realm of the reader's [[closedPromise]].
    HTML::EnvironmentSettingsObject& closed_promise_settings_object() const;
};

}
