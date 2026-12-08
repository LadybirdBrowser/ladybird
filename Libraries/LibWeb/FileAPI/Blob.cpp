/*
 * Copyright (c) 2022-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/AnonymousBuffer.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/Streams/ReadableStream.h>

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
void* web_blob_create(BlobBytesABI bytes, FlatPtr type);
u8 const* web_blob_byte_sequence(void* blob, size_t* out_length);
BlobBytes* web_blob_foreign_bytes_owner(void* blob);
void web_blob_set_foreign_bytes(void* blob, BlobBytesABI bytes);
void* web_blob_slice(void* blob, bool has_start, i64 start, bool has_end, i64 end, FlatPtr content_type);
FlatPtr web_blob_type(void* blob);
bool web_blob_is_file(void* blob);

// Called by Bindings/Rust/src/file_api/blob.rs.
void web_blob_bytes_destroy(BlobBytes*);
BlobBytes* web_blob_bytes_to_immutable(BlobBytes const*, ReadonlyBytes);
u8 const* web_blob_bytes_contents(BlobBytes const*, size_t* out_length);
size_t web_blob_bytes_holder_count(BlobBytes const*);
void web_blob_set_up_stream(Streams::ReadableStream&, HTML::EnvironmentSettingsObject&, ReadonlyBytes);
}

// The bytes that the owner holds, or the lent bytes if there is no owner, as immutable bytes. They share the owner's
// storage unless it is a ByteBuffer.
static ErrorOr<Core::ImmutableBytes> immutable_bytes_of(BlobBytes const* owner, ReadonlyBytes bytes)
{
    if (owner) {
        if (auto const* immutable_bytes = owner->bytes.get_pointer<Core::ImmutableBytes>())
            return *immutable_bytes;
        if (auto const* buffer = owner->bytes.get_pointer<Core::AnonymousBuffer>())
            return Core::ImmutableBytes::adopt_anonymous_buffer(*buffer);
    }
    return Core::ImmutableBytes::copy(bytes);
}

GC::Ref<Blob> Blob::create(ByteBuffer bytes, Utf16String type)
{
    return GC::Ref { *static_cast<Blob*>(web_blob_create(hand_over(move(bytes)), move(type).into_raw())) };
}

GC::Ref<Blob> Blob::create(Core::AnonymousBuffer bytes, Utf16String type)
{
    return GC::Ref { *static_cast<Blob*>(web_blob_create(hand_over(move(bytes)), move(type).into_raw())) };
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
    auto* owner = web_blob_foreign_bytes_owner(this);
    auto bytes = TRY(immutable_bytes_of(owner, raw_bytes()));
    if (!owner || owner->bytes.has<ByteBuffer>())
        web_blob_set_foreign_bytes(this, hand_over(bytes));
    return bytes;
}

Core::ImmutableBytes take_shared_blob_bytes(void* owner)
{
    auto* blob_bytes = static_cast<BlobBytes*>(owner);
    auto bytes = move(blob_bytes->bytes.get<Core::ImmutableBytes>());
    delete blob_bytes;
    return bytes;
}

void* hand_over_shared_blob_bytes(Core::ImmutableBytes bytes)
{
    return new BlobBytes { move(bytes) };
}

GC::Ref<Blob> Blob::slice_blob(Optional<i64> start, Optional<i64> end, Optional<Utf16String> content_type) const
{
    auto raw_content_type = content_type.has_value() ? content_type.release_value().into_raw() : 0;
    auto* sliced_blob = web_blob_slice(const_cast<Blob*>(this), start.has_value(), start.value_or(0), end.has_value(), end.value_or(0), raw_content_type);
    return GC::Ref { *static_cast<Blob*>(sliced_blob) };
}

bool Blob::is_file() const
{
    return web_blob_is_file(const_cast<Blob*>(this));
}

// https://w3c.github.io/FileAPI/#blob-get-stream
// NB: The steps of get stream after the first one, which creates the stream.
static void set_up_stream(GC::Ref<Streams::ReadableStream> stream, HTML::EnvironmentSettingsObject& settings_object, ReadonlyBytes blob_bytes)
{
    // 2. Set up stream with byte reading support.
    stream->set_up_with_byte_reading_support();

    // FIXME: 3. Run the following steps in parallel:
    {
        // 1. While not all bytes of blob have been read:
        //    NOTE: for simplicity the chunk is the entire buffer for now.
        {
            // 1. Let bytes be the byte sequence that results from reading a chunk from blob, or failure if a chunk cannot be read.
            auto bytes = MUST(ByteBuffer::copy(blob_bytes));

            // 2. Queue a global task on the file reading task source given blob’s relevant global object to perform the following steps:
            HTML::queue_global_task(HTML::Task::Source::FileReading, settings_object, GC::create_function(GC::Heap::the(), GC::captures(settings_object, stream, move(bytes)), [](auto& settings_object, auto& stream, auto& bytes) {
                HTML::TemporaryExecutionContext const execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

                // 1. If bytes is failure, then error stream with a failure reason and abort these steps.
                // 2. Let chunk be a new Uint8Array wrapping an ArrayBuffer containing bytes. If creating the ArrayBuffer throws an exception, then error stream with that exception and abort these steps.
                // 3. Enqueue chunk in stream.
                // NB: The stream enqueues a chunk of the bytes, and errors itself with what that throws.
                if (!stream->enqueue_bytes_or_error(bytes))
                    return;

                // FIXME: Spec bug: https://github.com/w3c/FileAPI/issues/206
                //
                // We need to close the stream so that the stream will finish reading.
                stream->close();
            }));
        }
    }
}

// https://w3c.github.io/FileAPI/#blob-get-stream
// NB: For a stream that script does not see, in the principal realm of the settings object. Rust creates the streams
//     that script sees in the realm of the call, which may be that of another world than the main one.
GC::Ref<Streams::ReadableStream> Blob::get_stream(HTML::EnvironmentSettingsObject& settings_object) const
{
    // 1. Let stream be a new ReadableStream created in blob’s relevant Realm.
    auto stream = Streams::ReadableStream::create(settings_object);

    set_up_stream(stream, settings_object, raw_bytes());

    // 4. Return stream.
    return stream;
}

// https://w3c.github.io/FileAPI/#blob-get-stream
// NB: Rust creates the stream in the realm of the call, and C++ runs the remaining steps.
void web_blob_set_up_stream(Streams::ReadableStream& stream, HTML::EnvironmentSettingsObject& settings_object, ReadonlyBytes blob_bytes)
{
    set_up_stream(stream, settings_object, blob_bytes);
}

void web_blob_bytes_destroy(BlobBytes* bytes)
{
    delete bytes;
}

// A new owner of the bytes as immutable bytes, or null if they cannot be allocated.
BlobBytes* web_blob_bytes_to_immutable(BlobBytes const* owner, ReadonlyBytes bytes)
{
    auto immutable_bytes = immutable_bytes_of(owner, bytes);
    if (immutable_bytes.is_error())
        return nullptr;
    return new BlobBytes { immutable_bytes.release_value() };
}

u8 const* web_blob_bytes_contents(BlobBytes const* owner, size_t* out_length)
{
    auto bytes = owner->bytes.visit([](auto const& bytes) { return bytes.bytes(); });
    *out_length = bytes.size();
    return bytes.data();
}

// Bytes other than immutable bytes count as the owner's alone.
size_t web_blob_bytes_holder_count(BlobBytes const* owner)
{
    if (auto const* bytes = owner->bytes.get_pointer<Core::ImmutableBytes>())
        return bytes->holder_count();
    return 1;
}

}
