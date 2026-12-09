/*
 * Copyright (c) 2022-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <AK/ScopeGuard.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/File.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/FileAPI/FileGrant.h>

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
u64 web_blob_size(void* blob);
bool web_blob_file_range(void* blob, FileGrant** out_grant, u64* out_offset, u64* out_length);

// Called by Bindings/Rust/src/file_api/blob.rs.
void web_blob_bytes_destroy(BlobBytes*);
BlobBytes* web_blob_bytes_to_immutable(BlobBytes const*, ReadonlyBytes);
u8 const* web_blob_bytes_contents(BlobBytes const*, size_t* out_length);
size_t web_blob_bytes_holder_count(BlobBytes const*);
void web_blob_set_up_stream(Streams::ReadableStream&, HTML::EnvironmentSettingsObject&, ReadonlyBytes);
void web_blob_set_up_stream_of_file(Streams::ReadableStream&, HTML::EnvironmentSettingsObject&, FileGrant*, u64 offset, u64 length);

// Called by Bindings/Rust/src/file_api/file_range.rs.
void web_file_grant_ref(FileGrant*);
void web_file_grant_unref(FileGrant*);
u64 web_file_grant_size(FileGrant const*);
bool web_file_grant_read(FileGrant const*, HTML::EnvironmentSettingsObject*, u64 offset, u64 length, void* context, u8* (*allocate)(void* context, u64 length));
}

ErrorOr<void> read_granted_file(FileGrant const& grant, HTML::EnvironmentSettingsObject& settings_object, u64 offset, u64 length, Function<ErrorOr<Bytes>(u64)> const& allocate)
{
    return grant.read(offset, length, [&](u64 id) { return settings_object.page().client().page_did_request_granted_file(id); }, allocate);
}

ErrorOr<void> read_granted_file(FileGrant const& grant, HTML::EnvironmentSettingsObject& settings_object, u64 offset, Bytes bytes)
{
    return read_granted_file(grant, settings_object, offset, bytes.size(), [&](u64) -> ErrorOr<Bytes> { return bytes; });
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

u64 Blob::size() const
{
    return web_blob_size(const_cast<Blob*>(this));
}

ReadonlyBytes Blob::bytes_in_memory() const
{
    size_t length = 0;
    auto const* data = web_blob_byte_sequence(const_cast<Blob*>(this), &length);
    return { data, length };
}

Optional<Blob::FileRange> Blob::file_range() const
{
    FileRange range;
    if (!web_blob_file_range(const_cast<Blob*>(this), &range.grant, &range.offset, &range.length))
        return {};
    return range;
}

ErrorOr<Core::AnonymousBuffer> Blob::shared_bytes(HTML::EnvironmentSettingsObject& settings_object)
{
    // A Blob that refers to a file goes on referring to it, so each call reads the file anew.
    if (auto range = file_range(); range.has_value()) {
        if (!range->grant)
            return Error::from_string_literal("The file could not be read");
        Core::AnonymousBuffer buffer;
        TRY(read_granted_file(*range->grant, settings_object, range->offset, range->length, [&](u64 length) -> ErrorOr<Bytes> {
            buffer = TRY(Core::AnonymousBuffer::create_with_size(length));
            return Bytes { buffer.data<u8>(), buffer.size() };
        }));
        return buffer;
    }

    if (auto* owner = web_blob_foreign_bytes_owner(this); owner && owner->bytes.has<Core::AnonymousBuffer>())
        return owner->bytes.get<Core::AnonymousBuffer>();

    auto bytes = bytes_in_memory();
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
    VERIFY(!file_range().has_value());
    auto* owner = web_blob_foreign_bytes_owner(this);
    auto bytes = TRY(immutable_bytes_of(owner, bytes_in_memory()));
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

static GC::Ref<WebIDL::DOMException> not_readable_error()
{
    return WebIDL::NotReadableError::create("The file could not be read, or has changed since it was chosen"_utf16);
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
// NB: Rust creates the stream in the realm of the call, and C++ runs the remaining steps.
void web_blob_set_up_stream(Streams::ReadableStream& stream, HTML::EnvironmentSettingsObject& settings_object, ReadonlyBytes blob_bytes)
{
    set_up_stream(stream, settings_object, blob_bytes);
}

// The file of a grant, which a stream reads its chunks from on the thread pool, one at a time.
struct GrantedFileReader final : public AtomicRefCounted<GrantedFileReader> {
    explicit GrantedFileReader(NonnullOwnPtr<Core::File> file)
        : file(move(file))
    {
    }

    NonnullOwnPtr<Core::File> file;
};

// How far a stream of a range of a granted file has read it. A range of a file that could not be read as it came to this
// process has no grant.
struct GrantedFileStream final : public RefCounted<GrantedFileStream> {
    GC_HOLDS_NO_CELL_EDGES;

    GrantedFileStream(RefPtr<FileGrant> grant, u64 offset, u64 length)
        : grant(move(grant))
        , offset(offset)
        , remaining(length)
    {
    }

    void pull(GC::Ref<Streams::ReadableStream>, GC::Ref<HTML::EnvironmentSettingsObject>, GC::Ref<WebIDL::Promise> pull_promise);
    void answer_pull(GC::Ref<Streams::ReadableStream>, GC::Ref<HTML::EnvironmentSettingsObject>, GC::Ref<WebIDL::Promise> pull_promise, Optional<ByteBuffer> bytes);

    RefPtr<FileGrant> grant;
    u64 offset { 0 };
    u64 remaining { 0 };
    RefPtr<GrantedFileReader> reader;
};

static constexpr u64 granted_file_chunk_size = 1 * MiB;

// The steps of the in-parallel loop of get stream that follow reading a chunk of the file, which then answer the pull
// that asked for the chunk.
void GrantedFileStream::answer_pull(GC::Ref<Streams::ReadableStream> stream, GC::Ref<HTML::EnvironmentSettingsObject> settings_object, GC::Ref<WebIDL::Promise> pull_promise, Optional<ByteBuffer> bytes)
{
    // 2. Queue a global task on the file reading task source given blob’s relevant global object to perform the following steps:
    HTML::queue_global_task(HTML::Task::Source::FileReading, settings_object, GC::create_function(GC::Heap::the(), GC::captures(settings_object, stream, pull_promise, NonnullRefPtr { *this }, move(bytes)), [](auto& settings_object, auto& stream, auto& pull_promise, auto& state, auto& bytes) {
        HTML::TemporaryExecutionContext const execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        ScopeGuard resolve_pull_promise = [&] { WebIDL::resolve_promise(pull_promise); };

        // NB: A stream that was canceled reads no further.
        if (!stream->is_readable()) {
            state->reader = nullptr;
            return;
        }

        // 1. If bytes is failure, then error stream with a failure reason and abort these steps.
        if (!bytes.has_value()) {
            state->reader = nullptr;
            stream->error(not_readable_error());
            return;
        }

        // 2. Let chunk be a new Uint8Array wrapping an ArrayBuffer containing bytes. If creating the ArrayBuffer throws an exception, then error stream with that exception and abort these steps.
        // 3. Enqueue chunk in stream.
        // NB: The stream enqueues a chunk of the bytes, and errors itself with what that throws.
        if (!stream->enqueue_bytes_or_error(*bytes)) {
            state->reader = nullptr;
            return;
        }

        state->offset += bytes->size();
        state->remaining -= bytes->size();
        if (state->remaining == 0) {
            state->reader = nullptr;

            // FIXME: Spec bug: https://github.com/w3c/FileAPI/issues/206
            //
            // We need to close the stream so that the stream will finish reading.
            stream->close();
        }
    }));
}

void GrantedFileStream::pull(GC::Ref<Streams::ReadableStream> stream, GC::Ref<HTML::EnvironmentSettingsObject> settings_object, GC::Ref<WebIDL::Promise> pull_promise)
{
    // 1. Let bytes be the byte sequence that results from reading a chunk from blob, or failure if a chunk cannot be read.
    if (!grant) {
        answer_pull(stream, settings_object, pull_promise, {});
        return;
    }
    if (remaining == 0) {
        answer_pull(stream, settings_object, pull_promise, ByteBuffer {});
        return;
    }

    // NB: The Hub hands the file over as the stream first pulls, unless it has changed since it was chosen.
    if (!reader) {
        auto on_file = [state = NonnullRefPtr { *this }, stream = GC::make_root(stream), settings_object = GC::make_root(settings_object), pull_promise = GC::make_root(pull_promise)](Optional<IPC::File> file) {
            // NB: A stream that was canceled while the Hub handed over the file reads none of it.
            if (!stream->is_readable()) {
                state->answer_pull(*stream, *settings_object, *pull_promise, {});
                return;
            }
            if (file.has_value()) {
                if (auto opened_file = Core::File::adopt_handle(file->take_handle(), Core::File::OpenMode::Read); !opened_file.is_error())
                    state->reader = make_ref_counted<GrantedFileReader>(opened_file.release_value());
            }
            if (!state->reader) {
                state->answer_pull(*stream, *settings_object, *pull_promise, {});
                return;
            }
            state->pull(*stream, *settings_object, *pull_promise);
        };
        settings_object->page().client().page_did_request_granted_file_asynchronously(grant->id(), move(on_file));
        return;
    }

    auto read_chunk = [file_reader = NonnullRefPtr { *reader }, chunk_offset = offset, chunk_length = min(remaining, granted_file_chunk_size), snapshot = grant->snapshot()] -> Optional<ByteBuffer> {
        auto bytes = ByteBuffer::create_uninitialized(chunk_length);
        if (bytes.is_error() || file_reader->file->read_until_filled_at(bytes.value(), chunk_offset).is_error())
            return {};

        // NB: The Hub checked the file as it handed it over, but the file can change from then on, between one chunk
        //     and the next too. A chunk read once it has changed is not read, so that the stream never mixes bytes
        //     from before and after.
        auto snapshot_after_read = Core::File::size_and_modification_time(file_reader->file->handle());
        if (snapshot_after_read.is_error() || snapshot_after_read.value() != snapshot)
            return {};
        return bytes.release_value();
    };
    auto on_chunk_read = [state = NonnullRefPtr { *this }, stream = GC::make_root(stream), settings_object = GC::make_root(settings_object), pull_promise = GC::make_root(pull_promise)](Optional<ByteBuffer> bytes) {
        state->answer_pull(*stream, *settings_object, *pull_promise, move(bytes));
    };
    Platform::run_on_thread_pool<Optional<ByteBuffer>>(move(read_chunk), move(on_chunk_read), Threading::ThreadPool::for_file_reads());
}

// https://w3c.github.io/FileAPI/#blob-get-stream
// NB: The steps of get stream after the first one, for a Blob that refers to a range of a file that the user chose.
void web_blob_set_up_stream_of_file(Streams::ReadableStream& stream, HTML::EnvironmentSettingsObject& settings_object, FileGrant* grant, u64 offset, u64 length)
{
    auto state = make_ref_counted<GrantedFileStream>(grant, offset, length);

    // 2. Set up stream with byte reading support.
    // 3. Run the following steps in parallel:
    //    1. While not all bytes of blob have been read:
    // AD-HOC: A chunk is read each time the stream pulls, rather than one after another until the file is read, so that a
    //         file is read no faster than the stream is.
    auto pull_algorithm = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { stream }, GC::Ref { settings_object }, state), [](auto& stream, auto& settings_object, auto& state) -> GC::Ref<WebIDL::Promise> {
        auto pull_promise = stream->create_promise();
        state->pull(stream, settings_object, pull_promise);
        return pull_promise;
    });

    // NB: A stream that is canceled lets go of the file at once, rather than once its pull algorithm is collected. A
    //     chunk being read holds the file until it is read.
    auto cancel_steps = GC::create_function(GC::Heap::the(), GC::captures(move(state)), [](auto& state) {
        state->reader = nullptr;
    });
    stream.set_up_with_byte_reading_support(pull_algorithm, cancel_steps);
}

void web_file_grant_ref(FileGrant* grant)
{
    grant->ref();
}

void web_file_grant_unref(FileGrant* grant)
{
    grant->unref();
}

u64 web_file_grant_size(FileGrant const* grant)
{
    return grant->size();
}

// The bytes come from the allocation, which gives null where it cannot be made.
bool web_file_grant_read(FileGrant const* grant, HTML::EnvironmentSettingsObject* settings_object, u64 offset, u64 length, void* context, u8* (*allocate)(void* context, u64 length))
{
    auto result = read_granted_file(*grant, *settings_object, offset, length, [&](u64 length) -> ErrorOr<Bytes> {
        auto* data = allocate(context, length);
        if (!data)
            return Error::from_errno(ENOMEM);
        return Bytes { data, length };
    });
    return !result.is_error();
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
