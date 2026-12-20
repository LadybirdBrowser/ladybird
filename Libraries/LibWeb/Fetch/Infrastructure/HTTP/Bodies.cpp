/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/IncrementalReadLoopReadRequest.h>
#include <LibWeb/Fetch/Infrastructure/Task.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Streams/ReadableStream.h>

namespace Web::Fetch::Infrastructure {

extern "C" {

// Called by Bindings/Rust/src/fetch/infrastructure/http/bodies.rs.
bool web_fetch_body_length(Body*, u64* out_length);
Streams::ReadableStream* web_fetch_body_stream(Body*);
Body* web_fetch_body_create(Streams::ReadableStream*, FileAPI::Blob* blob_source, ReadonlyBytes const* byte_sequence_source, bool has_length, u64 length);

// Defined in Bindings/Rust/src/fetch/body_init.rs.
Body* web_fetch_byte_sequence_as_body(Streams::ReadableStream*, ReadonlyBytes);
}

GC_DEFINE_ALLOCATOR(Body);

GC::Ref<Body> Body::create(GC::Ref<Streams::ReadableStream> stream, FetchBody fetch_body)
{
    return GC::Heap::the().allocate<Body>(stream, move(fetch_body), NeverSniffed {});
}

GC::Ref<Body> Body::create_over_bytes(GC::Ref<Streams::ReadableStream> stream, Core::ImmutableBytes bytes)
{
    {
        HTML::TemporaryExecutionContext execution_context { stream->settings_object(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        stream->set_up_with_byte_reading_support();
    }
    auto extracted_body = byte_sequence_as_body(stream, bytes.bytes());
    auto resource_header = bytes.slice(0, min(bytes.size(), MAX_SNIFF_BYTES));
    return GC::Heap::the().allocate<Body>(extracted_body->stream(), FetchBody {}, ReadResourceHeader { move(resource_header) });
}

GC::Ref<Body> Body::create_over_arriving_bytes(GC::Ref<Streams::ReadableStream> stream, ResourceHeaderReader reader)
{
    return GC::Heap::the().allocate<Body>(stream, FetchBody {}, UnreadResourceHeader { reader });
}

Body::Body(GC::Ref<Streams::ReadableStream> stream, FetchBody fetch_body, ResourceHeader resource_header)
    : m_stream(stream)
    , m_fetch_body(move(fetch_body))
    , m_resource_header(move(resource_header))
{
}

void Body::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_stream);
    if (auto const* unread = m_resource_header.get_pointer<UnreadResourceHeader>())
        visitor.visit(unread->reader);
    visitor.visit(m_sniff_bytes_callback);
}

Optional<Body::SniffBytes> Body::sniff_bytes_if_available() const
{
    VERIFY(!m_resource_header.has<NeverSniffed>());
    if (auto const* read = m_resource_header.get_pointer<ReadResourceHeader>())
        return SniffBytes { read->bytes.bytes(), read->outcome };
    return {};
}

void Body::wait_for_sniff_bytes(SniffBytesCallback on_ready)
{
    if (auto sniff_bytes = sniff_bytes_if_available(); sniff_bytes.has_value()) {
        on_ready->function()(sniff_bytes.value());
        return;
    }

    VERIFY(!m_sniff_bytes_callback);
    m_sniff_bytes_callback = on_ready;

    auto const* unread = m_resource_header.get_pointer<UnreadResourceHeader>();
    if (!unread)
        return;
    auto reader = unread->reader;
    m_resource_header = ReadingResourceHeader {};
    reader->function()(GC::create_function(heap(), GC::captures(*this), [](Body& body, Core::ImmutableBytes bytes, SniffOutcome outcome) {
        body.did_read_resource_header(move(bytes), outcome);
    }));
}

void Body::did_read_resource_header(Core::ImmutableBytes bytes, SniffOutcome outcome)
{
    VERIFY(m_resource_header.has<ReadingResourceHeader>());
    m_resource_header = ReadResourceHeader { move(bytes), outcome };

    auto steps = GC::create_function(heap(), GC::captures(*this), [](Body& body) {
        auto callback = exchange(body.m_sniff_bytes_callback, nullptr);
        callback->function()(*body.sniff_bytes_if_available());
    });
    HTML::queue_a_task(HTML::Task::Source::Networking, HTML::current_event_loop(), nullptr, steps);
}

// https://fetch.spec.whatwg.org/#concept-body-clone
GC::Ref<Body> Body::clone(HTML::EnvironmentSettingsObject& settings_object)
{
    HTML::TemporaryExecutionContext execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

    // To clone a body body, run these steps:
    // 1. Let « out1, out2 » be the result of teeing body’s stream.
    auto [out1, out2] = m_stream->tee().release_value_but_fixme_should_propagate_errors();

    // 2. Set body’s stream to out1.
    m_stream = out1;

    // 3. Return a body whose stream is out2 and other members are copied from body.
    return Body::create(*out2, m_fetch_body);
}

// https://fetch.spec.whatwg.org/#body-fully-read
void Body::fully_read(HTML::EnvironmentSettingsObject& settings_object, Web::Fetch::Infrastructure::Body::ProcessBodyCallback process_body, Web::Fetch::Infrastructure::Body::ProcessBodyErrorCallback process_body_error, TaskDestination task_destination) const
{
    HTML::TemporaryExecutionContext execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

    // 1. If taskDestination is null, then set taskDestination to the result of starting a new parallel queue.
    if (task_destination.has<Empty>())
        task_destination = HTML::ParallelQueue::create();

    // 2. Let successSteps given a byte sequence bytes be to queue a fetch task to run processBody given bytes, with taskDestination.
    auto success_steps = GC::create_function(GC::Heap::the(), GC::captures(process_body, task_destination), [](ProcessBodyCallback process_body, TaskDestination const& task_destination, ByteBuffer bytes) {
        queue_fetch_task(task_destination, GC::create_function(GC::Heap::the(), GC::captures(process_body, move(bytes)), [](ProcessBodyCallback process_body, ByteBuffer& bytes) {
            process_body->function()(move(bytes));
        }));
    });

    // 3. Let errorSteps optionally given an exception exception be to queue a fetch task to run processBodyError given
    //    exception, with taskDestination.
    auto error_steps = GC::create_function(GC::Heap::the(), GC::captures(process_body_error, task_destination), [](ProcessBodyErrorCallback process_body_error, TaskDestination const& task_destination, Streams::StreamError exception) {
        queue_fetch_task(task_destination, GC::create_function(GC::Heap::the(), GC::captures(process_body_error, exception), [](ProcessBodyErrorCallback process_body_error, Streams::StreamError exception) {
            process_body_error->function()(exception);
        }));
    });

    // 4. Let reader be the result of getting a reader for body’s stream. If that threw an exception, then run errorSteps
    //    with that exception and return.
    // NB: Getting a reader throws only a TypeError.
    auto reader = m_stream->get_a_reader();

    if (reader.is_exception()) {
        WebIDL::discard_exception(reader.exception());
        error_steps->function()(Streams::StreamError::Other);
        return;
    }

    // 5. Read all bytes from reader, given successSteps and errorSteps.
    reader.value()->read_all_bytes(success_steps, error_steps);
}

// https://fetch.spec.whatwg.org/#body-incrementally-read
GC::Ref<Streams::ReadableStreamDefaultReader> Body::incrementally_read(HTML::EnvironmentSettingsObject& settings_object, ProcessBodyChunkCallback process_body_chunk, ProcessEndOfBodyCallback process_end_of_body, ProcessBodyErrorCallback process_body_error, TaskDestination task_destination)
{
    HTML::TemporaryExecutionContext const execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

    // 1. If taskDestination is null, then set taskDestination to the result of starting a new parallel queue.
    if (task_destination.has<Empty>())
        task_destination = HTML::ParallelQueue::create();

    // 2. Let reader be the result of getting a reader for body’s stream.
    // NOTE: This operation will not throw an exception.
    auto reader = MUST(m_stream->get_a_reader());

    // 3. Perform the incrementally-read loop given reader, taskDestination, processBodyChunk, processEndOfBody, and processBodyError.
    VERIFY(!task_destination.has<Empty>());
    incrementally_read_loop(reader, task_destination, process_body_chunk, process_end_of_body, process_body_error);
    return reader;
}

GC::Ref<Streams::ReadableStreamDefaultReader> Body::incrementally_read(ProcessBodyChunkCallback process_body_chunk, ProcessEndOfBodyCallback process_end_of_body, ProcessBodyErrorCallback process_body_error, TaskDestination task_destination)
{
    VERIFY(task_destination.has<GC::Ref<HTML::EnvironmentSettingsObject>>());
    return incrementally_read(*task_destination.get<GC::Ref<HTML::EnvironmentSettingsObject>>(), move(process_body_chunk), move(process_end_of_body), move(process_body_error), move(task_destination));
}

// https://fetch.spec.whatwg.org/#incrementally-read-loop
void Body::incrementally_read_loop(Streams::ReadableStreamDefaultReader& reader, TaskDestination task_destination, ProcessBodyChunkCallback process_body_chunk, ProcessEndOfBodyCallback process_end_of_body, ProcessBodyErrorCallback process_body_error)
{
    // 1. Let readRequest be the following read request:
    auto read_request = GC::Heap::the().allocate<IncrementalReadLoopReadRequest>(*this, reader, task_destination, process_body_chunk, process_end_of_body, process_body_error);

    // 2. Read a chunk from reader given readRequest.
    reader.read_a_chunk(read_request);
}

// https://fetch.spec.whatwg.org/#byte-sequence-as-a-body
GC::Ref<Body> byte_sequence_as_body(GC::Ref<Streams::ReadableStream> stream, ReadonlyBytes bytes)
{
    // To get a byte sequence bytes as a body, return the body of the result of safely extracting bytes.
    return *web_fetch_byte_sequence_as_body(stream.ptr(), bytes);
}

void cancel_incremental_read(Streams::ReadableStreamDefaultReader& reader)
{
    // Closing the stream resolves the reader's promises, which needs an execution context, and the user cancels a
    // download from outside any script.
    HTML::TemporaryExecutionContext const execution_context { reader.closed_promise_settings_object(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    reader.cancel();
}

bool web_fetch_body_length(Body* body, u64* out_length)
{
    if (!body->length().has_value())
        return false;
    *out_length = *body->length();
    return true;
}

Streams::ReadableStream* web_fetch_body_stream(Body* body)
{
    return body->stream().ptr();
}

Body* web_fetch_body_create(Streams::ReadableStream* stream, FileAPI::Blob* blob_source, ReadonlyBytes const* byte_sequence_source, bool has_length, u64 length)
{
    Optional<Core::ImmutableBytes> source;
    if (blob_source) {
        auto bytes = blob_source->immutable_bytes();
        if (bytes.is_error())
            return nullptr;
        source = bytes.release_value();
    } else if (byte_sequence_source)
        source = MUST(Core::ImmutableBytes::copy(*byte_sequence_source));
    return Body::create(*stream, { move(source), has_length ? Optional<u64> { length } : Optional<u64> {} }).ptr();
}

}
