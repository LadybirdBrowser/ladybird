/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023-2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::Streams {

extern "C" {

// Defined in Bindings/Rust/src/streams/exports.rs.
void* web_rust_readable_stream_create(HTML::EnvironmentSettingsObject&);
HTML::EnvironmentSettingsObject* web_rust_readable_stream_settings_object(void* stream);
WebIDL::Promise* web_rust_readable_stream_create_promise(void* stream);
void web_rust_readable_stream_set_up_with_byte_reading_support(void* stream, PullAlgorithm* pull_algorithm, CancelSteps* cancel_steps, double high_water_mark);
u8 web_rust_readable_stream_state(void* stream);
bool web_rust_readable_stream_is_locked(void* stream);
bool web_rust_readable_stream_is_disturbed(void* stream);
bool web_rust_readable_stream_close_requested(void* stream);
bool web_rust_readable_stream_is_readable_byte_stream(void* stream);
bool web_rust_readable_stream_desired_size(void* stream, double* desired_size);
bool web_rust_readable_stream_enqueue_native_bytes(void* stream, ReadonlyBytes);
bool web_rust_readable_stream_enqueue_native_bytes_or_error(void* stream, ReadonlyBytes);
bool web_rust_readable_stream_current_byob_request_view_byte_length(void* stream, u64* byte_length);
bool web_rust_readable_stream_pull_from_bytes(void* stream, ReadonlyBytes);
bool web_rust_readable_stream_pull_from_bytes_or_error_if_readable(void* stream, ReadonlyBytes);
void web_rust_readable_stream_close(void* stream);
void web_rust_readable_stream_error_with_dom_exception(void* stream, Bindings::Wrappable* exception);
void web_rust_readable_stream_error_with_type_error(void* stream, FlatPtr message);
bool web_rust_readable_stream_tee(void* stream, void** branch1, void** branch2);
bool web_rust_readable_stream_get_a_reader(void* stream, void** reader);
void web_rust_readable_stream_default_reader_read_a_chunk(void* reader, ReadRequest* read_request);
void web_rust_readable_stream_default_reader_read_all_bytes(void* reader, ReadableStreamDefaultReader::SuccessSteps* success_steps, ReadableStreamDefaultReader::FailureSteps* failure_steps);
void* web_rust_readable_stream_default_reader_read(void* reader);
void* web_rust_readable_stream_default_reader_cancel(void* reader);
HTML::EnvironmentSettingsObject* web_rust_readable_stream_default_reader_closed_promise_settings_object(void* reader);

// Called by Bindings/Rust/src/streams.
void* web_streams_call_promise_algorithm(GC::Function<GC::Ref<WebIDL::Promise>()>*);
ByteBuffer* web_streams_copy_bytes(ReadonlyBytes);
void web_streams_read_request_chunk_steps(ReadRequest*, ByteBuffer* bytes);
void web_streams_read_request_close_steps(ReadRequest*);
void web_streams_read_request_error_steps(ReadRequest*, StreamError);
void web_streams_call_bytes_steps(ReadableStreamDefaultReader::SuccessSteps*, ReadonlyBytes);
void web_streams_call_failure_steps(ReadableStreamDefaultReader::FailureSteps*, StreamError);
void web_streams_call_steps(GC::Function<void()>*);
void web_streams_complete_rendering_pending_stream(ReadableStream*);
}

// What a Rust export that completed normally, or else left what it threw pending, returns.
static WebIDL::ExceptionOr<void> exception_or_void(bool completed_normally)
{
    if (!completed_normally)
        return WebIDL::PendingJavaScriptException {};
    return {};
}

GC::Ref<ReadableStream> ReadableStream::create(HTML::EnvironmentSettingsObject& settings_object)
{
    return GC::Ref { *static_cast<ReadableStream*>(web_rust_readable_stream_create(settings_object)) };
}

HTML::EnvironmentSettingsObject& ReadableStream::settings_object() const
{
    return *web_rust_readable_stream_settings_object(const_cast<ReadableStream*>(this));
}

GC::Ref<WebIDL::Promise> ReadableStream::create_promise()
{
    return *web_rust_readable_stream_create_promise(this);
}

void ReadableStream::set_up_with_byte_reading_support(GC::Ptr<PullAlgorithm> pull_algorithm, GC::Ptr<CancelSteps> cancel_steps, double high_water_mark)
{
    web_rust_readable_stream_set_up_with_byte_reading_support(this, pull_algorithm.ptr(), cancel_steps.ptr(), high_water_mark);
}

bool ReadableStream::is_readable_byte_stream() const
{
    return web_rust_readable_stream_is_readable_byte_stream(const_cast<ReadableStream*>(this));
}

bool ReadableStream::is_readable() const
{
    return web_rust_readable_stream_state(const_cast<ReadableStream*>(this)) == 0;
}

bool ReadableStream::is_closed() const
{
    return web_rust_readable_stream_state(const_cast<ReadableStream*>(this)) == 1;
}

bool ReadableStream::is_errored() const
{
    return web_rust_readable_stream_state(const_cast<ReadableStream*>(this)) == 2;
}

bool ReadableStream::is_locked() const
{
    return web_rust_readable_stream_is_locked(const_cast<ReadableStream*>(this));
}

bool ReadableStream::is_disturbed() const
{
    return web_rust_readable_stream_is_disturbed(const_cast<ReadableStream*>(this));
}

bool ReadableStream::close_requested() const
{
    return web_rust_readable_stream_close_requested(const_cast<ReadableStream*>(this));
}

Optional<double> ReadableStream::desired_size() const
{
    double desired_size = 0;
    if (!web_rust_readable_stream_desired_size(const_cast<ReadableStream*>(this), &desired_size))
        return {};
    return desired_size;
}

WebIDL::ExceptionOr<void> ReadableStream::enqueue_bytes(ReadonlyBytes bytes)
{
    return exception_or_void(web_rust_readable_stream_enqueue_native_bytes(this, bytes));
}

bool ReadableStream::enqueue_bytes_or_error(ReadonlyBytes bytes)
{
    return web_rust_readable_stream_enqueue_native_bytes_or_error(this, bytes);
}

Optional<u64> ReadableStream::current_byob_request_view_byte_length()
{
    u64 byte_length = 0;
    if (!web_rust_readable_stream_current_byob_request_view_byte_length(this, &byte_length))
        return {};
    return byte_length;
}

WebIDL::ExceptionOr<void> ReadableStream::pull_from_bytes(ReadonlyBytes bytes)
{
    return exception_or_void(web_rust_readable_stream_pull_from_bytes(this, bytes));
}

bool ReadableStream::pull_from_bytes_or_error_if_readable(ReadonlyBytes bytes)
{
    return web_rust_readable_stream_pull_from_bytes_or_error_if_readable(this, bytes);
}

void ReadableStream::close()
{
    web_rust_readable_stream_close(this);
}

void ReadableStream::error(GC::Ref<WebIDL::DOMException> exception)
{
    web_rust_readable_stream_error_with_dom_exception(this, exception.ptr());
}

void ReadableStream::error_with_type_error(Utf16String message)
{
    web_rust_readable_stream_error_with_type_error(this, move(message).into_raw());
}

WebIDL::ExceptionOr<ReadableStreamPair> ReadableStream::tee()
{
    void* branch1 = nullptr;
    void* branch2 = nullptr;
    TRY(exception_or_void(web_rust_readable_stream_tee(this, &branch1, &branch2)));
    return ReadableStreamPair { *static_cast<ReadableStream*>(branch1), *static_cast<ReadableStream*>(branch2) };
}

WebIDL::ExceptionOr<GC::Ref<ReadableStreamDefaultReader>> ReadableStream::get_a_reader()
{
    void* reader = nullptr;
    TRY(exception_or_void(web_rust_readable_stream_get_a_reader(this, &reader)));
    return GC::Ref { *static_cast<ReadableStreamDefaultReader*>(reader) };
}

GC::Ref<WebIDL::Promise> ReadableStreamDefaultReader::read()
{
    return GC::Ref { *static_cast<WebIDL::Promise*>(web_rust_readable_stream_default_reader_read(this)) };
}

void ReadableStreamDefaultReader::read_a_chunk(ReadRequest& read_request)
{
    web_rust_readable_stream_default_reader_read_a_chunk(this, &read_request);
}

void ReadableStreamDefaultReader::read_all_bytes(GC::Ref<SuccessSteps> success_steps, GC::Ref<FailureSteps> failure_steps)
{
    web_rust_readable_stream_default_reader_read_all_bytes(this, success_steps.ptr(), failure_steps.ptr());
}

GC::Ref<WebIDL::Promise> ReadableStreamDefaultReader::cancel()
{
    return GC::Ref { *static_cast<WebIDL::Promise*>(web_rust_readable_stream_default_reader_cancel(this)) };
}

HTML::EnvironmentSettingsObject& ReadableStreamDefaultReader::closed_promise_settings_object() const
{
    return *web_rust_readable_stream_default_reader_closed_promise_settings_object(const_cast<ReadableStreamDefaultReader*>(this));
}

void* web_streams_call_promise_algorithm(GC::Function<GC::Ref<WebIDL::Promise>()>* algorithm)
{
    return algorithm->function()().ptr();
}

ByteBuffer* web_streams_copy_bytes(ReadonlyBytes bytes)
{
    return new ByteBuffer(MUST(ByteBuffer::copy(bytes)));
}

void web_streams_read_request_chunk_steps(ReadRequest* read_request, ByteBuffer* bytes)
{
    if (!bytes) {
        read_request->on_chunk({});
        return;
    }
    auto owned_bytes = adopt_own(*bytes);
    read_request->on_chunk(move(*owned_bytes));
}

void web_streams_read_request_close_steps(ReadRequest* read_request)
{
    read_request->on_close();
}

void web_streams_read_request_error_steps(ReadRequest* read_request, StreamError error)
{
    read_request->on_error(error);
}

void web_streams_call_bytes_steps(ReadableStreamDefaultReader::SuccessSteps* steps, ReadonlyBytes bytes)
{
    steps->function()(MUST(ByteBuffer::copy(bytes)));
}

void web_streams_call_failure_steps(ReadableStreamDefaultReader::FailureSteps* steps, StreamError error)
{
    steps->function()(error);
}

void web_streams_call_steps(GC::Function<void()>* steps)
{
    steps->function()();
}

void web_streams_complete_rendering_pending_stream(ReadableStream* stream)
{
    complete_rendering_pending_stream(*stream);
}

}
