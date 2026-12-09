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

SelectedFile::SelectedFile(Utf16String name, GrantedFile file, Optional<i64> last_modified)
    : m_name(move(name))
    , m_file_or_contents(file)
    , m_last_modified(last_modified)
{
}

Optional<i64> SelectedFile::last_modified_time_of_file(Core::Handle const& file)
{
    auto status = Core::File::size_and_modification_time(file);
    if (status.is_error())
        return {};
    return status.value().modification_time.milliseconds_since_epoch();
}

static Variant<IPC::File, ByteBuffer, GrantedFile> copy_file_or_contents(SelectedFile const& other)
{
    return other.file_or_contents().visit(
        [](IPC::File const& file) -> Variant<IPC::File, ByteBuffer, GrantedFile> {
            return MUST(file.clone());
        },
        [](auto const& contents_or_granted_file) -> Variant<IPC::File, ByteBuffer, GrantedFile> {
            return contents_or_granted_file;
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

ErrorOr<ByteBuffer> SelectedFile::take_contents()
{
    return m_file_or_contents.visit(
        [&](ByteBuffer& contents) -> ErrorOr<ByteBuffer> {
            return move(contents);
        },
        [&](IPC::File& contents) -> ErrorOr<ByteBuffer> {
            auto file = TRY(Core::File::adopt_handle(contents.take_handle(), Core::File::OpenMode::Read));
            return file->read_until_eof();
        },
        [&](GrantedFile const&) -> ErrorOr<ByteBuffer> {
            return Error::from_string_literal("A granted file is read through the Hub");
        });
}

}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::HTML::GrantedFile const& file)
{
    TRY(encoder.encode(file.id));
    TRY(encoder.encode(file.snapshot.size));
    TRY(encoder.encode(file.snapshot.modification_time));
    return {};
}

template<>
ErrorOr<Web::HTML::GrantedFile> IPC::decode(Decoder& decoder)
{
    auto id = TRY(decoder.decode<u64>());
    auto size = TRY(decoder.decode<u64>());
    auto modification_time = TRY(decoder.decode<UnixDateTime>());
    return Web::HTML::GrantedFile { .id = id, .snapshot = { size, modification_time }, .grant = nullptr };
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
    auto file_or_contents = TRY((decoder.decode<Variant<IPC::File, ByteBuffer, Web::HTML::GrantedFile>>()));
    auto last_modified = TRY(decoder.decode<Optional<i64>>());

    // The Hub can forward the file to WebContent using the same handle.
    return file_or_contents.visit([&](auto& data) {
        return Web::HTML::SelectedFile { move(name), move(data), last_modified };
    });
}
