/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/ByteBuffer.h>
#include <AK/MemoryStream.h>
#include <AK/NumericLimits.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/System.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/BufferCopiedOnReceipt.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/File.h>
#include <LibTest/TestCase.h>
#include <LibURL/Origin.h>

template<typename T>
static ErrorOr<T> decode_bytes(ReadonlyBytes bytes)
{
    FixedMemoryStream stream { bytes };
    Queue<IPC::Attachment> attachments;
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<T>();
}

TEST_CASE(decode_bool)
{
    EXPECT_EQ(MUST(decode_bytes<bool>(Array<u8, 1> { 0 })), false);
    EXPECT_EQ(MUST(decode_bytes<bool>(Array<u8, 1> { 1 })), true);
    EXPECT(decode_bytes<bool>(Array<u8, 1> { 2 }).is_error());
    EXPECT(decode_bytes<bool>(Array<u8, 1> { 0xff }).is_error());
}

TEST_CASE(decode_opaque_origin_refuses_an_unknown_type)
{
    using Type = URL::Origin::OpaqueData::Type;
    auto decode_origin_of_type = [](u8 type) {
        IPC::MessageBuffer buffer;
        IPC::Encoder encoder { buffer };
        MUST(encoder.encode(URL::Origin { URL::Origin::OpaqueData { {}, static_cast<Type>(type) } }));
        return decode_bytes<URL::Origin>(buffer.data().span());
    };
    for (auto type : { Type::Standard, Type::File, Type::SandboxedFile })
        EXPECT_EQ(MUST(decode_origin_of_type(to_underlying(type))).opaque_data().type, type);
    EXPECT(decode_origin_of_type(to_underlying(Type::SandboxedFile) + 1).is_error());
    EXPECT(decode_origin_of_type(0xff).is_error());
}

TEST_CASE(decode_vector_of_bool)
{
    auto vector_bytes = [](Array<u8, 3> values) {
        Vector<u8> bytes;
        u32 size = values.size();
        bytes.append(reinterpret_cast<u8 const*>(&size), sizeof(size));
        bytes.append(values.data(), values.size());
        return bytes;
    };

    EXPECT_EQ(MUST(decode_bytes<Vector<bool>>(vector_bytes({ 1, 0, 1 }))), (Vector<bool> { true, false, true }));
    EXPECT(decode_bytes<Vector<bool>>(vector_bytes({ 1, 2, 1 })).is_error());
}

static Vector<u8> bytes_with_size_prefix(u32 size, ReadonlyBytes contents)
{
    Vector<u8> bytes;
    bytes.append(reinterpret_cast<u8 const*>(&size), sizeof(size));
    bytes.append(contents.data(), contents.size());
    return bytes;
}

TEST_CASE(decode_size_refuses_a_size_larger_than_the_rest_of_the_message)
{
    auto contents = "abcd"sv.bytes();

    EXPECT_EQ(MUST(decode_bytes<ByteString>(bytes_with_size_prefix(4, contents))), "abcd"sv);
    EXPECT(decode_bytes<ByteString>(bytes_with_size_prefix(5, contents)).is_error());

    EXPECT(decode_bytes<Vector<String>>(bytes_with_size_prefix(5, contents)).is_error());
    EXPECT(decode_bytes<Vector<String>>(bytes_with_size_prefix(NumericLimits<u32>::max(), contents)).is_error());
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(decode_size_counts_elements_that_are_only_attachments)
{
    auto decode_files = [](u32 claimed_size, size_t attachment_count) {
        auto bytes = bytes_with_size_prefix(claimed_size, {});
        FixedMemoryStream stream { bytes.span() };
        Queue<IPC::Attachment> attachments;
        for (size_t i = 0; i < attachment_count; ++i)
            attachments.enqueue(IPC::Attachment::from_fd(MUST(Core::System::open("/dev/null"sv, O_RDONLY))));
        IPC::Decoder decoder { stream, attachments };
        return decoder.decode<Vector<IPC::File>>();
    };

    EXPECT_EQ(MUST(decode_files(2, 2)).size(), 2u);
    EXPECT(decode_files(3, 2).is_error());
}
#endif

TEST_CASE(decode_byte_buffer_larger_than_64_mib)
{
    static constexpr size_t size = 65 * MiB;
    auto contents = MUST(ByteBuffer::create_uninitialized(size));
    contents.bytes().fill('A');
    contents[size - 1] = 'B';

    auto buffer = MUST(decode_bytes<ByteBuffer>(bytes_with_size_prefix(size, contents)));
    EXPECT_EQ(buffer.size(), size);
    EXPECT_EQ(buffer[0], static_cast<u8>('A'));
    EXPECT_EQ(buffer[size - 1], static_cast<u8>('B'));
}

static IPC::BufferCopiedOnReceipt decode_as_buffer_copied_on_receipt(Core::AnonymousBuffer const& shared_buffer)
{
    IPC::MessageBuffer message_buffer;
    IPC::Encoder encoder { message_buffer };
    MUST(encoder.encode(IPC::BufferCopiedOnReceipt { shared_buffer }));

    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message_buffer.take_attachments())
        attachments.enqueue(move(attachment));
    auto data = message_buffer.take_data();
    FixedMemoryStream stream { data.span() };
    IPC::Decoder decoder { stream, attachments };
    return MUST(decoder.decode<IPC::BufferCopiedOnReceipt>());
}

TEST_CASE(buffer_copied_on_receipt_keeps_its_bytes_when_the_sender_overwrites_the_shared_buffer)
{
    auto shared_buffer = MUST(Core::AnonymousBuffer::create_with_size(4096));
    memset(shared_buffer.data<u8>(), 'A', shared_buffer.size());
    auto decoded = decode_as_buffer_copied_on_receipt(shared_buffer);

    memset(shared_buffer.data<u8>(), 'B', shared_buffer.size());
    EXPECT_EQ(decoded.bytes().size(), 4096u);
    EXPECT(all_of(decoded.bytes(), [](u8 byte) { return byte == 'A'; }));
}

TEST_CASE(buffer_copied_on_receipt_refuses_a_buffer_over_its_size_limit)
{
    auto shared_buffer = MUST(Core::AnonymousBuffer::create_with_size(IPC::BufferCopiedOnReceipt::MAX_SIZE + 1));
    EXPECT(!decode_as_buffer_copied_on_receipt(shared_buffer).is_valid());
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(decode_anonymous_buffer_refuses_a_size_larger_than_its_backing)
{
    auto decode_with_claimed_size = [](u64 claimed_size) {
        auto fd = MUST(Core::System::anon_create(4096, O_CLOEXEC, Core::System::AllowSealing::Yes));

        Vector<u8> bytes;
        bytes.append(1);
        bytes.append(reinterpret_cast<u8 const*>(&claimed_size), sizeof(claimed_size));

        FixedMemoryStream stream { bytes.span() };
        Queue<IPC::Attachment> attachments;
        attachments.enqueue(IPC::Attachment::from_fd(fd));
        IPC::Decoder decoder { stream, attachments };
        return decoder.decode<Core::AnonymousBuffer>();
    };

    auto buffer = MUST(decode_with_claimed_size(4096));
    EXPECT_EQ(buffer.size(), 4096u);

    EXPECT(decode_with_claimed_size(1 * MiB).is_error());
}
#endif

#if defined(AK_OS_LINUX)
TEST_CASE(decode_anonymous_buffer_refuses_a_backing_that_cannot_be_sealed)
{
    // Without a seal, the sender could shrink the backing after the size check passed.
    auto fd = MUST(Core::System::anon_create(4096, O_CLOEXEC, Core::System::AllowSealing::No));
    u64 claimed_size = 4096;

    Vector<u8> bytes;
    bytes.append(1);
    bytes.append(reinterpret_cast<u8 const*>(&claimed_size), sizeof(claimed_size));

    FixedMemoryStream stream { bytes.span() };
    Queue<IPC::Attachment> attachments;
    attachments.enqueue(IPC::Attachment::from_fd(fd));
    IPC::Decoder decoder { stream, attachments };
    EXPECT(decoder.decode<Core::AnonymousBuffer>().is_error());
}
#endif

TEST_CASE(sizes_are_bounded_before_contents_and_only_within_the_value)
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    MUST(encoder.encode("123456789"sv));
    MUST(encoder.encode(Optional<String> {}));
    MUST(encoder.encode("123456789"sv));
    auto bytes = buffer.take_data();

    {
        FixedMemoryStream stream { bytes.span() };
        Queue<IPC::Attachment> attachments;
        IPC::Decoder decoder { stream, attachments };
        EXPECT(decoder.decode_with_max_size<String>(8).is_error());
    }

    FixedMemoryStream stream { bytes.span() };
    Queue<IPC::Attachment> attachments;
    IPC::Decoder decoder { stream, attachments };
    EXPECT_EQ(MUST(decoder.decode_with_max_size<String>(9)), "123456789"sv);
    EXPECT(!MUST(decoder.decode_with_max_size<Optional<String>>(4)).has_value());
    EXPECT_EQ(MUST(decoder.decode<String>()), "123456789"sv);
}

TEST_CASE(durations_round_trip_exactly)
{
    Array durations {
        AK::Duration::min(),
        AK::Duration::from_nanoseconds(-1'500'000'001),
        AK::Duration::zero(),
        AK::Duration::from_nanoseconds(1'500'000'001),
        AK::Duration::from_seconds((NumericLimits<i64>::max() / 1'000'000'000) + 1),
        AK::Duration::max(),
    };
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    for (auto duration : durations)
        MUST(encoder.encode(duration));
    auto bytes = buffer.take_data();

    FixedMemoryStream stream { bytes.span() };
    Queue<IPC::Attachment> attachments;
    IPC::Decoder decoder { stream, attachments };
    for (auto duration : durations)
        EXPECT_EQ(MUST(decoder.decode<AK::Duration>()), duration);
}

TEST_CASE(decode_duration_refuses_a_nanosecond_part_of_a_second_or_more)
{
    Vector<u8> bytes;
    i64 seconds = 1;
    u32 nanoseconds = 1'000'000'000;
    bytes.append(reinterpret_cast<u8 const*>(&seconds), sizeof(seconds));
    bytes.append(reinterpret_cast<u8 const*>(&nanoseconds), sizeof(nanoseconds));
    EXPECT(decode_bytes<AK::Duration>(bytes).is_error());

    nanoseconds = 999'999'999;
    bytes.clear();
    bytes.append(reinterpret_cast<u8 const*>(&seconds), sizeof(seconds));
    bytes.append(reinterpret_cast<u8 const*>(&nanoseconds), sizeof(nanoseconds));
    EXPECT_EQ(MUST(decode_bytes<AK::Duration>(bytes)), AK::Duration::from_nanoseconds(1'999'999'999));
}

TEST_CASE(decode_utf16_string_with_latin1_storage)
{
    auto latin1_string = [](ReadonlyBytes code_units) {
        Vector<u8> bytes;
        bytes.append(1);
        bytes.extend(bytes_with_size_prefix(code_units.size(), code_units));
        return MUST(decode_bytes<Utf16String>(bytes));
    };

    // "café crème", with each code unit as one byte.
    static constexpr u8 long_code_units[] = { 'c', 'a', 'f', 0xE9, ' ', 'c', 'r', 0xE8, 'm', 'e' };
    auto string = latin1_string(long_code_units);
    EXPECT_EQ(string, Utf16String::from_utf8("café crème"sv));
    EXPECT(string.utf16_view().has_latin1_storage());
    EXPECT(!string.has_ascii_storage());

    static constexpr u8 short_code_units[] = { 0xE9 };
    auto short_string = latin1_string(short_code_units);
    EXPECT_EQ(short_string, Utf16String::from_utf8("é"sv));
    EXPECT(!short_string.has_short_ascii_storage());

    static constexpr u8 ascii_code_units[] = { 'c', 'a', 'f', 'e' };
    EXPECT(latin1_string(ascii_code_units).has_short_ascii_storage());
}
