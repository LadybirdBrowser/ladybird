/*
 * Copyright (c) 2022-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Utf16String.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/ImmutableBytes.h>
#include <LibWeb/Bindings/Blob.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::FileAPI {

// https://w3c.github.io/FileAPI/#blob-section
// The C++ side of a Blob, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/file_api): what C++ creates
// and reads. A Blob that C++ holds can be a File.
class WEB_API Blob : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Blob, blob)

public:
    [[nodiscard]] static GC::Ref<Blob> create(ByteBuffer, Utf16String type);
    [[nodiscard]] static GC::Ref<Blob> create(ByteBuffer bytes, String const& type) { return create(move(bytes), Utf16String::from_utf8(type)); }
    [[nodiscard]] static GC::Ref<Blob> create(Core::AnonymousBuffer, Utf16String type);

    // https://w3c.github.io/FileAPI/#dfn-size
    u64 size() const;
    // https://w3c.github.io/FileAPI/#dfn-type
    Utf16String type() const;

    // The Blob's bytes in shared memory. Those of a file that the user chose are read through the settings object,
    // which fails if the file cannot be read.
    ErrorOr<Core::AnonymousBuffer> shared_bytes(HTML::EnvironmentSettingsObject&);

    // The bytes of a Blob whose bytes are in memory, which are in shared memory only if they already were.
    ErrorOr<Core::ImmutableBytes> immutable_bytes();

    // The bytes if they are in memory, which those of a file that the user chose are not; empty otherwise.
    ReadonlyBytes bytes_in_memory() const LIFETIME_BOUND;

    // https://w3c.github.io/FileAPI/#slice-blob
    GC::Ref<Blob> slice_blob(Optional<i64> start, Optional<i64> end, Optional<Utf16String> content_type) const;

    template<typename T>
    bool fast_is() const
    requires(IsSame<T, File>)
    {
        return is_file();
    }

private:
    bool is_file() const;

    // The range of a file that the user chose that the Blob refers to, if it does. Its grant is null if the file could
    // not be read as the Blob came to this process.
    struct FileRange {
        FileGrant* grant { nullptr };
        u64 offset { 0 };
        u64 length { 0 };
    };
    Optional<FileRange> file_range() const;
};

// Fills the bytes with those of the granted file from the offset on, over the connection to the Hub of the settings
// object's agent. The first allocates them only once the Hub has handed the file over.
WEB_API ErrorOr<void> read_granted_file(FileGrant const&, HTML::EnvironmentSettingsObject&, u64 offset, u64 length, Function<ErrorOr<Bytes>(u64 length)> const& allocate);
WEB_API ErrorOr<void> read_granted_file(FileGrant const&, HTML::EnvironmentSettingsObject&, u64 offset, Bytes);

// The immutable bytes of a Blob in a message, which Bindings/Rust/src/file_api/blob.rs holds through an owner. These
// take an owner over from it and hand one over to it.
WEB_API Core::ImmutableBytes take_shared_blob_bytes(void* owner);
WEB_API void* hand_over_shared_blob_bytes(Core::ImmutableBytes);

}
