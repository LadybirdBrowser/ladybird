/*
 * Copyright (c) 2021, sin-ack <sin-ack@protonmail.com>
 * Copyright (c) 2023, kleines Filmröllchen <filmroellchen@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/String.h>
#include <LibCore/File.h>
#include <LibCore/ImmutableBytes.h>
#include <LibCore/MappedFile.h>
#include <LibCore/System.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <fcntl.h>

TEST_CASE(mapped_file_open)
{
    Test::TemporaryDirectory directory { "TestLibCoreMappedFile"sv };
    auto path = directory.path().append("file-open-test.txt"sv).string();

    // Fill the file with a little content so we can write to it.
    constexpr auto text = "Here's some text to be mmapped."sv;
    {
        auto maybe_file = Core::File::open(path, Core::File::OpenMode::Write);
        if (maybe_file.is_error()) {
            warnln("Failed to open the file: {}", strerror(maybe_file.error().code()));
            VERIFY_NOT_REACHED();
        }
        TRY_OR_FAIL(maybe_file.value()->write_until_depleted(text.bytes()));
    }

    auto maybe_file = Core::MappedFile::map(path, Core::MappedFile::Mode::ReadWrite);
    if (maybe_file.is_error()) {
        warnln("Failed to open the file: {}", strerror(maybe_file.error().code()));
        VERIFY_NOT_REACHED();
    }

    // Testing out some basic file properties.
    auto file = maybe_file.release_value();
    EXPECT(file->is_open());
    EXPECT(!file->is_eof());

    auto size = TRY_OR_FAIL(file->size());
    EXPECT_EQ(size, text.length());
}

constexpr auto expected_buffer_contents = "&lt;small&gt;(Please consider translating this message for the benefit of your fellow Wikimedians. Please also consider translating"sv;

TEST_CASE(mapped_file_read_bytes)
{
    auto file = TRY_OR_FAIL(Core::MappedFile::map("./long_lines.txt"sv, Core::MappedFile::Mode::ReadOnly));

    auto buffer = TRY_OR_FAIL(ByteBuffer::create_uninitialized(131));

    auto result = file->read_some(buffer);
    EXPECT_EQ(TRY_OR_FAIL(result).size(), 131ul);

    StringView buffer_contents { buffer.bytes() };
    EXPECT_EQ(buffer_contents, expected_buffer_contents);
}

constexpr auto expected_seek_contents1 = "|Lleer esti mens"sv;
constexpr auto expected_seek_contents2 = "s of advanced ad"sv;
constexpr auto expected_seek_contents3 = "levels of advanc"sv;

TEST_CASE(mapped_file_seeking_around)
{
    auto file = TRY_OR_FAIL(Core::MappedFile::map("./long_lines.txt"sv, Core::MappedFile::Mode::ReadOnly));

    EXPECT_EQ(file->size().release_value(), 8702ul);

    auto buffer = TRY_OR_FAIL(ByteBuffer::create_uninitialized(16));

    StringView buffer_contents { buffer.bytes() };

    TRY_OR_FAIL(file->seek(500, SeekMode::SetPosition));
    EXPECT_EQ(file->tell().release_value(), 500ul);
    TRY_OR_FAIL(file->read_until_filled(buffer));
    EXPECT_EQ(buffer_contents, expected_seek_contents1);

    TRY_OR_FAIL(file->seek(234, SeekMode::FromCurrentPosition));
    EXPECT_EQ(file->tell().release_value(), 750ul);
    TRY_OR_FAIL(file->read_until_filled(buffer));
    EXPECT_EQ(buffer_contents, expected_seek_contents2);

    TRY_OR_FAIL(file->seek(-105, SeekMode::FromEndPosition));
    EXPECT_EQ(file->tell().release_value(), 8597ul);
    TRY_OR_FAIL(file->read_until_filled(buffer));
    EXPECT_EQ(buffer_contents, expected_seek_contents3);
}

TEST_CASE(mapped_file_adopt_fd)
{
    auto rc = TRY_OR_FAIL(Core::File::open("./long_lines.txt"sv, Core::File::OpenMode::Read))->leak_handle();

    auto file = TRY_OR_FAIL(Core::MappedFile::map_from_handle(move(rc), "./long_lines.txt"sv));

    EXPECT_EQ(file->size().release_value(), 8702ul);

    auto buffer = TRY_OR_FAIL(ByteBuffer::create_uninitialized(16));

    StringView buffer_contents { buffer.bytes() };

    TRY_OR_FAIL(file->seek(500, SeekMode::SetPosition));
    EXPECT_EQ(file->tell().release_value(), 500ul);
    TRY_OR_FAIL(file->read_until_filled(buffer));
    EXPECT_EQ(buffer_contents, expected_seek_contents1);

    // A single seek & read test should be fine for now.
}

TEST_CASE(mapped_file_adopt_fd_range)
{
    auto rc = TRY_OR_FAIL(Core::File::open("./long_lines.txt"sv, Core::File::OpenMode::Read))->leak_handle();

    auto file = TRY_OR_FAIL(Core::MappedFile::map_from_handle_range(move(rc), "./long_lines.txt"sv, 500, 16));

    EXPECT_EQ(file->size().release_value(), 16ul);
    EXPECT_EQ(file->bytes(), expected_seek_contents1.bytes());

    auto buffer = TRY_OR_FAIL(ByteBuffer::create_uninitialized(16));
    TRY_OR_FAIL(file->read_until_filled(buffer));
    EXPECT_EQ(buffer.bytes(), expected_seek_contents1.bytes());
    EXPECT(file->is_eof());
}

TEST_CASE(mapped_file_adopt_empty_fd_range)
{
    auto rc = TRY_OR_FAIL(Core::File::open("./long_lines.txt"sv, Core::File::OpenMode::Read))->leak_handle();

    auto file = TRY_OR_FAIL(Core::MappedFile::map_from_handle_range(move(rc), "./long_lines.txt"sv, 500, 0));

    EXPECT_EQ(file->size().release_value(), 0ul);
    EXPECT(file->bytes().is_empty());
    EXPECT(file->is_eof());
}

TEST_CASE(mapped_file_adopt_invalid_fd_range)
{
    auto rc = TRY_OR_FAIL(Core::File::open("./long_lines.txt"sv, Core::File::OpenMode::Read))->leak_handle();

    auto maybe_file = Core::MappedFile::map_from_handle_range(move(rc), "./long_lines.txt"sv, 8700, 16);
    EXPECT(maybe_file.is_error());
    EXPECT_EQ(maybe_file.error().code(), EINVAL);
}

TEST_CASE(immutable_bytes_from_mapped_file_range)
{
    auto rc = TRY_OR_FAIL(Core::File::open("./long_lines.txt"sv, Core::File::OpenMode::Read))->leak_handle();

    auto bytes = TRY_OR_FAIL(Core::ImmutableBytes::map_from_handle_range(move(rc), "./long_lines.txt"sv, 500, 16));

    EXPECT(bytes.is_file_backed());
    EXPECT_EQ(bytes.size(), 16ul);
    EXPECT_EQ(bytes.bytes(), expected_seek_contents1.bytes());

    auto copied_bytes = TRY_OR_FAIL(bytes.copy_to_byte_buffer());
    EXPECT_EQ(copied_bytes.bytes(), expected_seek_contents1.bytes());
}

TEST_CASE(mapped_file_adopt_invalid_fd)
{
    auto maybe_file = Core::MappedFile::map_from_handle(Core::Handle {}, "./long_lines.txt"sv);
    EXPECT(maybe_file.is_error());
#if !defined(AK_OS_WINDOWS)
    EXPECT_EQ(maybe_file.error().code(), EBADF);
#else
    EXPECT_EQ(maybe_file.error().code(), 6); // ERROR_INVALID_HANDLE
#endif
}

TEST_CASE(mapped_file_tell_and_seek)
{
    auto mapped_file = Core::MappedFile::map("./small.txt"sv).release_value();

    // Initial state.
    {
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 0ul);
    }

    // Read a character.
    {
        auto character = mapped_file->read_value<char>().release_value();
        EXPECT_EQ(character, 'W');
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 1ul);
    }

    // Read one more character.
    {
        auto character = mapped_file->read_value<char>().release_value();
        EXPECT_EQ(character, 'e');
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 2ul);
    }

    // Seek seven characters forward.
    {
        auto current_offset = mapped_file->seek(7, SeekMode::FromCurrentPosition).release_value();
        EXPECT_EQ(current_offset, 9ul);
    }

    // Read a character again.
    {
        auto character = mapped_file->read_value<char>().release_value();
        EXPECT_EQ(character, 'o');
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 10ul);
    }

    // Seek five characters backwards.
    {
        auto current_offset = mapped_file->seek(-5, SeekMode::FromCurrentPosition).release_value();
        EXPECT_EQ(current_offset, 5ul);
    }

    // Read a character.
    {
        auto character = mapped_file->read_value<char>().release_value();
        EXPECT_EQ(character, 'h');
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 6ul);
    }

    // Seek back to the beginning.
    {
        auto current_offset = mapped_file->seek(0, SeekMode::SetPosition).release_value();
        EXPECT_EQ(current_offset, 0ul);
    }

    // Read the first character. This should prime the buffer if it hasn't happened already.
    {
        auto character = mapped_file->read_value<char>().release_value();
        EXPECT_EQ(character, 'W');
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 1ul);
    }

    // Seek beyond the buffer size, which should invalidate the buffer.
    {
        auto current_offset = mapped_file->seek(12, SeekMode::SetPosition).release_value();
        EXPECT_EQ(current_offset, 12ul);
    }

    // Ensure that we still read the correct contents from the new offset with a (presumably) freshly filled buffer.
    {
        auto character = mapped_file->read_value<char>().release_value();
        EXPECT_EQ(character, 'r');
        auto current_offset = mapped_file->tell().release_value();
        EXPECT_EQ(current_offset, 13ul);
    }
}

#if defined(AK_OS_LINUX)
TEST_CASE(mapped_file_of_write_sealed_shared_memory)
{
    auto expect_permissions = [](int additional_seals, StringView permissions) {
        constexpr auto text = "sealed"sv;
        auto fd = TRY_OR_FAIL(Core::System::anon_create(text.length(), O_CLOEXEC, Core::System::AllowSealing::Yes));
        EXPECT_EQ(TRY_OR_FAIL(Core::System::write(fd, text.bytes())), text.length());
        TRY_OR_FAIL(Core::System::fcntl(fd, F_ADD_SEALS, F_SEAL_GROW | F_SEAL_SHRINK | additional_seals));

        auto file = TRY_OR_FAIL(Core::MappedFile::map_from_shared_memory(Core::Handle::adopt(fd), "sealed"sv, text.length()));
        EXPECT_EQ(file->bytes(), text.bytes());

        auto maps_file = TRY_OR_FAIL(Core::File::open("/proc/self/maps"sv, Core::File::OpenMode::Read));
        auto maps = TRY_OR_FAIL(maps_file->read_until_eof());
        auto start = ByteString::formatted("{:x}-", bit_cast<FlatPtr>(file->data()));
        auto lines = StringView { maps }.split_view('\n');
        auto line = lines.first_matching([&](auto line) { return line.starts_with(start); });
        EXPECT(line.has_value());
        EXPECT_EQ(line->split_view(' ')[1], permissions);
    };

    expect_permissions(F_SEAL_WRITE, "r--p"sv);
    expect_permissions(0, "r--s"sv);
}
#endif
