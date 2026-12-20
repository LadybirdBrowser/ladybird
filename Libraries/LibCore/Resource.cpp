/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <LibCore/Resource.h>
#include <LibCore/ResourceImplementation.h>
#include <LibCore/System.h>

namespace Core {

Resource::Resource(ByteString path, Scheme scheme, NonnullOwnPtr<Core::MappedFile> file, time_t modified_time)
    : m_path(move(path))
    , m_scheme(scheme)
    , m_data(move(file))
    , m_modified_time(modified_time)
{
}

Resource::Resource(ByteString path, Scheme scheme, DirectoryTag, time_t modified_time)
    : m_path(move(path))
    , m_scheme(scheme)
    , m_data(DirectoryTag {})
    , m_modified_time(modified_time)
{
}

ErrorOr<NonnullRefPtr<Resource>> Resource::load_from_uri(StringView uri)
{
    return ResourceImplementation::the().load_from_uri(uri);
}

ByteString Resource::uri() const
{
    return ByteString::formatted("{}://{}", m_scheme == Scheme::Resource ? "resource"sv : "file"sv, m_path);
}

ByteString Resource::filesystem_path() const
{
    return ResourceImplementation::the().filesystem_path(*this);
}

Optional<time_t> Resource::modified_time() const
{
    return m_modified_time;
}

ByteString Resource::filename() const
{
    return LexicalPath::basename(m_path);
}

Vector<ByteString> Resource::children() const
{
    return ResourceImplementation::the().child_names(*this);
}

ByteBuffer Resource::clone_data() const
{
    return m_data.visit(
        [](OwnPtr<Core::MappedFile> const& file) {
            VERIFY(file);
            return MUST(ByteBuffer::copy(file->bytes()));
        },
        [](DirectoryTag) -> ByteBuffer { VERIFY_NOT_REACHED(); });
}

ReadonlyBytes Resource::data() const
{
    return m_data.visit(
        [](OwnPtr<Core::MappedFile> const& file) {
            VERIFY(file);
            return file->bytes();
        },
        [](DirectoryTag) -> ReadonlyBytes { VERIFY_NOT_REACHED(); });
}

NonnullOwnPtr<Core::MappedFile> Resource::release_mapped_file()
{
    return m_data.visit(
        [](OwnPtr<Core::MappedFile>& file) { return file.release_nonnull(); },
        [](DirectoryTag) -> NonnullOwnPtr<Core::MappedFile> { VERIFY_NOT_REACHED(); });
}

FixedMemoryStream Resource::stream() const
{
    return FixedMemoryStream(data());
}

}
