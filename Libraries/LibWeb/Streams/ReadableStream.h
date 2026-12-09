/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibWeb/Bindings/ReadableStream.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Streams/Algorithms.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Streams {

// NB: What LibWeb's C++ code learns of the error that a stream errored with: whether it is an "AbortError"
//     DOMException, which is all that C++ tells apart.
enum class StreamError : u8 {
    AbortError,
    Other,
};

struct ReadableStreamPair {
    GC::Ref<ReadableStream> first;
    GC::Ref<ReadableStream> second;
};

// https://streams.spec.whatwg.org/#readablestream
// The C++ side of a ReadableStream, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/streams): what
// the specifications that LibWeb implements in C++ use to set up and read streams,
// https://streams.spec.whatwg.org/#other-specs-rs
class WEB_API ReadableStream : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ReadableStream, readable_stream)

public:
    // A new ReadableStream in the principal realm of the settings object, which set_up_with_byte_reading_support()
    // then sets up. A stream that script of another world than the main one may see is created in the Rust bindings,
    // which know the realm of that world.
    [[nodiscard]] static GC::Ref<ReadableStream> create(HTML::EnvironmentSettingsObject&);

    // The settings object of the stream's realm, which is that of its principal realm in every wrapper world.
    [[nodiscard]] HTML::EnvironmentSettingsObject& settings_object() const;

    // A new promise in the stream's realm, for the algorithms that set the stream up.
    [[nodiscard]] GC::Ref<WebIDL::Promise> create_promise();

    // https://streams.spec.whatwg.org/#readablestream-set-up-with-byte-reading-support
    void set_up_with_byte_reading_support(GC::Ptr<PullAlgorithm> = {}, GC::Ptr<CancelSteps> = {}, double high_water_mark = 0);

    // Whether the stream's controller is a ReadableByteStreamController.
    bool is_readable_byte_stream() const;

    // https://streams.spec.whatwg.org/#readablestream-readable
    bool is_readable() const;

    // https://streams.spec.whatwg.org/#readablestream-closed
    bool is_closed() const;

    // https://streams.spec.whatwg.org/#readablestream-errored
    bool is_errored() const;

    // https://streams.spec.whatwg.org/#readablestream-locked
    bool is_locked() const;

    // https://streams.spec.whatwg.org/#is-readable-stream-disturbed
    bool is_disturbed() const;

    // Whether the stream's controller has been asked to close.
    bool close_requested() const;

    // https://streams.spec.whatwg.org/#readablestream-get-the-desired-size
    Optional<double> desired_size() const;

    // ReadableByteStreamControllerEnqueue on the stream's controller, a ReadableByteStreamController, with a chunk of
    // the bytes.
    WebIDL::ExceptionOr<void> enqueue_bytes(ReadonlyBytes);

    // Enqueues a chunk of the bytes as enqueue_bytes() does, and if that throws, errors the stream with the exception
    // and returns false.
    [[nodiscard]] bool enqueue_bytes_or_error(ReadonlyBytes);

    // The byte length of https://streams.spec.whatwg.org/#readablestream-current-byob-request-view, if the stream,
    // which is set up with byte reading support, has one.
    Optional<u64> current_byob_request_view_byte_length();

    // https://streams.spec.whatwg.org/#readablestream-pull-from-bytes
    // NB: The stream is set up with byte reading support, and the caller removes the pulled bytes from its own buffer,
    //     having sized them by the current BYOB request view.
    WebIDL::ExceptionOr<void> pull_from_bytes(ReadonlyBytes);

    // Pulls from the bytes into the stream as pull_from_bytes() does, and if that throws, errors the stream with the
    // exception if it is readable and returns false.
    [[nodiscard]] bool pull_from_bytes_or_error_if_readable(ReadonlyBytes);

    // https://streams.spec.whatwg.org/#readablestream-close
    void close();

    // https://streams.spec.whatwg.org/#readablestream-error, with the wrapper of the DOMException in the stream's realm.
    void error(GC::Ref<WebIDL::DOMException>);

    // https://streams.spec.whatwg.org/#readablestream-error, with a new TypeError in the stream's realm.
    void error_with_type_error(Utf16String message);

    // https://streams.spec.whatwg.org/#readablestream-tee
    WebIDL::ExceptionOr<ReadableStreamPair> tee();

    // https://streams.spec.whatwg.org/#readablestream-get-a-reader
    WebIDL::ExceptionOr<GC::Ref<ReadableStreamDefaultReader>> get_a_reader();
};

}
