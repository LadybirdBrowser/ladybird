/*
 * Copyright (c) 2022-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/AnonymousBuffer.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/TypedArray.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>

namespace Web::FileAPI {

// The bytes that C++ hands a Blob, which the Blob owns from then on.
struct BlobBytes {
    AK_ALLOC_WITH_KMALLOC;

    Variant<ByteBuffer, Core::AnonymousBuffer, Core::ImmutableBytes> bytes;
};

// The bytes as Bindings/Rust/src/file_api/blob.rs takes them over.
struct BlobBytesABI {
    BlobBytes* owner { nullptr };
    u8 const* data { nullptr };
    size_t length { 0 };
};

static BlobBytesABI hand_over(Variant<ByteBuffer, Core::AnonymousBuffer, Core::ImmutableBytes> bytes)
{
    auto* owner = new BlobBytes { move(bytes) };
    auto data = owner->bytes.visit([](auto const& bytes) { return bytes.bytes(); });
    return { .owner = owner, .data = data.data(), .length = data.size() };
}

extern "C" {

// Defined in Bindings/Rust/src/file_api/exports.rs.
void* web_blob_create(JSVM*, BlobBytesABI bytes, FlatPtr type);
u8 const* web_blob_byte_sequence(void* blob, size_t* out_length);
BlobBytes* web_blob_foreign_bytes_owner(void* blob);
void web_blob_set_foreign_bytes(void* blob, BlobBytesABI bytes);
void* web_blob_slice(JSVM*, void* blob, bool has_start, i64 start, bool has_end, i64 end, FlatPtr content_type);
FlatPtr web_blob_type(void* blob);
bool web_blob_is_file(void* blob);

// Called by Bindings/Rust/src/file_api/blob.rs.
void web_blob_bytes_destroy(BlobBytes*);
void* web_blob_get_stream(void* realm, ReadonlyBytes);
}

GC::Ref<Blob> Blob::create(ByteBuffer bytes, Utf16String type)
{
    return GC::Ref { *static_cast<Blob*>(web_blob_create(JS::HostABI::vm_to_abi(JS::VM::the()), hand_over(move(bytes)), move(type).into_raw())) };
}

GC::Ref<Blob> Blob::create(Core::AnonymousBuffer bytes, Utf16String type)
{
    return GC::Ref { *static_cast<Blob*>(web_blob_create(JS::HostABI::vm_to_abi(JS::VM::the()), hand_over(move(bytes)), move(type).into_raw())) };
}

Utf16String Blob::type() const
{
    return Utf16String::from_raw(web_blob_type(const_cast<Blob*>(this)));
}

ReadonlyBytes Blob::raw_bytes() const
{
    size_t length = 0;
    auto const* data = web_blob_byte_sequence(const_cast<Blob*>(this), &length);
    return { data, length };
}

ErrorOr<Core::AnonymousBuffer> Blob::shared_bytes()
{
    if (auto* owner = web_blob_foreign_bytes_owner(this); owner && owner->bytes.has<Core::AnonymousBuffer>())
        return owner->bytes.get<Core::AnonymousBuffer>();

    auto bytes = raw_bytes();
    Core::AnonymousBuffer buffer;
    if (!bytes.is_empty()) {
        buffer = TRY(Core::AnonymousBuffer::create_with_size(bytes.size()));
        bytes.copy_to({ buffer.data<u8>(), buffer.size() });
    }
    web_blob_set_foreign_bytes(this, hand_over(buffer));
    return buffer;
}

ErrorOr<Core::ImmutableBytes> Blob::immutable_bytes()
{
    if (auto* owner = web_blob_foreign_bytes_owner(this)) {
        if (auto const* bytes = owner->bytes.get_pointer<Core::ImmutableBytes>())
            return *bytes;
        if (auto const* buffer = owner->bytes.get_pointer<Core::AnonymousBuffer>())
            return Core::ImmutableBytes::adopt_anonymous_buffer(*buffer);
    }

    auto bytes = TRY(Core::ImmutableBytes::copy(raw_bytes()));
    web_blob_set_foreign_bytes(this, hand_over(bytes));
    return bytes;
}

GC::Ref<Blob> Blob::slice_blob(Optional<i64> start, Optional<i64> end, Optional<Utf16String> content_type) const
{
    auto raw_content_type = content_type.has_value() ? content_type.release_value().into_raw() : 0;
    auto* sliced_blob = web_blob_slice(JS::HostABI::vm_to_abi(JS::VM::the()), const_cast<Blob*>(this), start.has_value(), start.value_or(0), end.has_value(), end.value_or(0), raw_content_type);
    return GC::Ref { *static_cast<Blob*>(sliced_blob) };
}

bool Blob::is_file() const
{
    return web_blob_is_file(const_cast<Blob*>(this));
}

// https://w3c.github.io/FileAPI/#blob-get-stream
static GC::Ref<Streams::ReadableStream> get_stream(JS::Realm& realm, ReadonlyBytes blob_bytes)
{
    // 1. Let stream be a new ReadableStream created in blob’s relevant Realm.
    auto stream = Streams::ReadableStream::create(realm);

    // 2. Set up stream with byte reading support.
    stream->set_up_with_byte_reading_support(realm);

    // FIXME: 3. Run the following steps in parallel:
    {
        // 1. While not all bytes of blob have been read:
        //    NOTE: for simplicity the chunk is the entire buffer for now.
        {
            // 1. Let bytes be the byte sequence that results from reading a chunk from blob, or failure if a chunk cannot be read.
            auto bytes = MUST(ByteBuffer::copy(blob_bytes));

            // 2. Queue a global task on the file reading task source given blob’s relevant global object to perform the following steps:
            HTML::queue_global_task(HTML::Task::Source::FileReading, realm.global_object(), GC::create_function(GC::Heap::the(), GC::captures(realm, stream, move(bytes)), [](auto& realm, auto& stream, auto& bytes) {
                HTML::TemporaryExecutionContext const execution_context { realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

                // 1. If bytes is failure, then error stream with a failure reason and abort these steps.
                // 2. Let chunk be a new Uint8Array wrapping an ArrayBuffer containing bytes. If creating the ArrayBuffer throws an exception, then error stream with that exception and abort these steps.
                auto array_buffer = JS::ArrayBuffer::create(realm, bytes);
                auto chunk = JS::Uint8Array::create(realm, bytes.size(), *array_buffer);

                // 3. Enqueue chunk in stream.
                auto maybe_error = WebIDL::throw_dom_exception_if_needed(realm.vm(), realm, [&]() {
                    return stream->enqueue(chunk);
                });

                if (maybe_error.is_error()) {
                    stream->error(maybe_error.release_error().value());
                    return;
                }

                // FIXME: Spec bug: https://github.com/w3c/FileAPI/issues/206
                //
                // We need to close the stream so that the stream will finish reading.
                stream->close();
            }));
        }
    }

    // 4. Return stream.
    return stream;
}

GC::Ref<Streams::ReadableStream> Blob::get_stream(JS::Realm& realm) const
{
    return FileAPI::get_stream(realm, raw_bytes());
}

// https://w3c.github.io/FileAPI/#dom-blob-stream
void* web_blob_get_stream(void* realm, ReadonlyBytes blob_bytes)
{
    // The stream() method, when invoked, must return the result of calling get stream on this.
    return get_stream(*static_cast<JS::Realm*>(realm), blob_bytes).ptr();
}

void web_blob_bytes_destroy(BlobBytes* bytes)
{
    delete bytes;
}

}
