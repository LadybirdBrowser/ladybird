/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, kleines Filmröllchen <filmroellchen@serenityos.org>
 * Copyright (c) 2023-2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/BitCast.h>
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Checked.h>
#include <AK/JsonValue.h>
#include <AK/NumericLimits.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/BufferCopiedOnReceipt.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/File.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>

namespace IPC {

ErrorOr<void> Encoder::encode_size(size_t size)
{
    if (size > NumericLimits<u32>::max()) {
        m_buffer.set_too_big_to_send();
        return {};
    }
    return encode(static_cast<u32>(size));
}

template<>
ErrorOr<void> encode(Encoder& encoder, float const& value)
{
    return encoder.encode(bit_cast<u32>(value));
}

template<>
ErrorOr<void> encode(Encoder& encoder, double const& value)
{
    return encoder.encode(bit_cast<u64>(value));
}

template<>
ErrorOr<void> encode(Encoder& encoder, String const& value)
{
    return encoder.encode(value.bytes_as_string_view());
}

template<>
ErrorOr<void> encode(Encoder& encoder, StringView const& value)
{
    TRY(encoder.encode_size(value.length()));
    TRY(encoder.append(reinterpret_cast<u8 const*>(value.characters_without_null_termination()), value.length()));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, Utf16String const& value)
{
    return encoder.encode(value.utf16_view());
}

template<>
ErrorOr<void> encode(Encoder& encoder, Utf16FlyString const& value)
{
    return encoder.encode(value.view());
}

template<>
ErrorOr<void> encode(Encoder& encoder, Utf16View const& value)
{
    TRY(encoder.encode(value.has_latin1_storage()));
    TRY(encoder.encode_size(value.length_in_code_units()));

    if (value.has_latin1_storage()) {
        TRY(encoder.append(value.latin1_span().data(), value.length_in_code_units()));
    } else {
        VERIFY(!Checked<size_t>::multiplication_would_overflow(value.length_in_code_units(), sizeof(char16_t)));
        TRY(encoder.append(reinterpret_cast<u8 const*>(value.utf16_span().data()), value.length_in_code_units() * sizeof(char16_t)));
    }

    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, ByteString const& value)
{
    return encoder.encode(value.view());
}

template<>
ErrorOr<void> encode(Encoder& encoder, ByteBuffer const& value)
{
    TRY(encoder.encode_size(value.size()));
    TRY(encoder.append(value.data(), value.size()));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, JsonValue const& value)
{
    return encoder.encode(value.serialized());
}

template<>
ErrorOr<void> encode(Encoder& encoder, AK::Duration const& value)
{
    auto seconds = value.to_floored_seconds();
    auto nanoseconds = (value - AK::Duration::from_seconds(seconds)).to_nanoseconds();
    TRY(encoder.encode(seconds));
    TRY(encoder.encode(static_cast<u32>(nanoseconds)));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, UnixDateTime const& value)
{
    return encoder.encode(value.nanoseconds_since_epoch());
}

template<>
ErrorOr<void> encode(Encoder& encoder, MonotonicTime const& value)
{
    return encoder.encode(value.nanoseconds());
}

template<>
ErrorOr<void> encode(Encoder& encoder, IPv4Address const& ipv4)
{
    return encoder.encode(ipv4.to_u32());
}

template<>
ErrorOr<void> encode(Encoder& encoder, IPv6Address const& ipv6)
{
    auto const& data = ipv6.to_in6_addr_t();
    return encoder.encode(ReadonlySpan<u8>(data));
}

template<>
ErrorOr<void> encode(Encoder& encoder, URL::URL const& value)
{
    TRY(encoder.encode(value.serialize()));
    TRY(encoder.encode(value.blob_url_entry()));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, URL::BlobURLEntry const& entry)
{
    // NB: The entry's object stays in this process. Only the origin and the token are sent, and the receiver asks the
    //     user agent's blob URL store for the object by token.
    auto const* blob = entry.object.get_pointer<URL::BlobURLEntry::Blob>();
    TRY(encoder.encode(blob != nullptr));
    if (blob)
        TRY(encoder.encode(blob->token));
    TRY(encoder.encode(entry.environment.origin));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, URL::Origin const& origin)
{
    if (origin.is_opaque()) {
        TRY(encoder.encode(true));
        TRY(encoder.encode(origin.opaque_data().nonce));
        TRY(encoder.encode(origin.opaque_data().type));
        TRY(encoder.encode(origin.opaque_data().precursor));
        return {};
    }

    TRY(encoder.encode(false));
    TRY(encoder.encode(origin.tuple()));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, URL::Origin::Tuple const& tuple)
{
    TRY(encoder.encode(tuple.scheme));
    TRY(encoder.encode(tuple.host));
    TRY(encoder.encode(tuple.port));
    TRY(encoder.encode(tuple.domain));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, URL::Host const& host)
{
    TRY(encoder.encode(host.value()));
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, URL::OpaqueHost const& opaque_host)
{
    return encoder.encode(opaque_host.value);
}

template<>
ErrorOr<void> encode(Encoder& encoder, File const& file)
{
#if defined(AK_OS_WINDOWS)
    auto attachment = file.take_attachment();
    VERIFY(attachment.is_valid());
    TRY(encoder.append_attachment(move(attachment)));
#else
    int fd = file.take_fd();
    VERIFY(fd >= 0);

    TRY(encoder.append_attachment(Attachment::from_fd(fd)));
#endif
    return {};
}

template<>
ErrorOr<void> encode(Encoder&, Empty const&)
{
    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, Core::AnonymousBuffer const& buffer)
{
    TRY(encoder.encode(buffer.is_valid()));

    if (buffer.is_valid()) {
        TRY(encoder.encode(static_cast<u64>(buffer.size())));
        TRY(encoder.encode(IPC::File::adopt_handle(TRY(buffer.handle().duplicate()))));
    }

    return {};
}

template<>
ErrorOr<void> encode(Encoder& encoder, BufferCopiedOnReceipt const& buffer)
{
    return encoder.encode(buffer.buffer());
}

}
