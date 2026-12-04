/*
 * Copyright (c) 2024-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/File.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/SelectedFile.h>

namespace Web::HTML {

SelectedFile::SelectedFile(Utf16String name, ByteBuffer contents, Optional<i64> last_modified)
    : m_name(move(name))
    , m_file_or_contents(move(contents))
    , m_last_modified(last_modified)
{
}

SelectedFile::SelectedFile(Utf16String name, IPC::File file, Optional<i64> last_modified)
    : m_name(move(name))
    , m_file_or_contents(move(file))
    , m_last_modified(last_modified)
{
}

Optional<i64> SelectedFile::last_modified_time_of_file(Core::Handle const& file)
{
    auto status = Core::File::fstat(file);
    if (status.is_error())
        return {};
#if defined(AK_OS_MACOS)
    return UnixDateTime::from_unix_timespec(status.value().st_mtimespec).milliseconds_since_epoch();
#elif !defined(AK_OS_WINDOWS)
    return UnixDateTime::from_unix_timespec(status.value().st_mtim).milliseconds_since_epoch();
#else
    return UnixDateTime::from_seconds_since_epoch(status.value().st_mtime).milliseconds_since_epoch();
#endif
}

static Variant<IPC::File, ByteBuffer> copy_file_or_contents(SelectedFile const& other)
{
    return other.file_or_contents().visit(
        [](IPC::File const& file) -> Variant<IPC::File, ByteBuffer> {
            return MUST(file.clone());
        },
        [](ByteBuffer const& contents) -> Variant<IPC::File, ByteBuffer> {
            return contents;
        });
}

SelectedFile::SelectedFile(SelectedFile const& other)
    : m_name(other.name())
    , m_file_or_contents(copy_file_or_contents(other))
    , m_last_modified(other.m_last_modified)
{
}

SelectedFile& SelectedFile::operator=(SelectedFile const& other)
{
    if (&other != this) {
        m_name = other.m_name;
        m_file_or_contents = copy_file_or_contents(other);
        m_last_modified = other.m_last_modified;
    }

    return *this;
}

ByteBuffer SelectedFile::take_contents()
{
    VERIFY(m_file_or_contents.has<ByteBuffer>());
    return move(m_file_or_contents.get<ByteBuffer>());
}

}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::HTML::SelectedFile const& file)
{
    TRY(encoder.encode(file.name()));
    TRY(encoder.encode(file.file_or_contents()));
    TRY(encoder.encode(file.last_modified()));
    return {};
}

template<>
ErrorOr<Web::HTML::SelectedFile> IPC::decode(Decoder& decoder)
{
    auto name = TRY(decoder.decode<Utf16String>());
    auto file_or_contents = TRY((decoder.decode<Variant<IPC::File, ByteBuffer>>()));
    auto last_modified = TRY(decoder.decode<Optional<i64>>());

    ByteBuffer contents;

    if (file_or_contents.has<IPC::File>()) {
        auto file = TRY(Core::File::adopt_handle(file_or_contents.get<IPC::File>().take_handle(), Core::File::OpenMode::Read));
        contents = TRY(file->read_until_eof());
    } else {
        contents = move(file_or_contents.get<ByteBuffer>());
    }

    return Web::HTML::SelectedFile { move(name), move(contents), last_modified };
}
