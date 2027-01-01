/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::FileAPI::SerializedBlobURLEntry const& entry)
{
    auto const* blob = entry.object.get_pointer<Web::FileAPI::SerializedBlobURLEntry::Blob>();
    TRY(encoder.encode(blob != nullptr));
    if (blob) {
        TRY(encoder.encode(blob->token));
        TRY(encoder.encode(blob->type));
        auto const* buffer = blob->data.get_pointer<Core::AnonymousBuffer>();
        bool share = buffer && buffer->size() >= Web::FileAPI::BlobURLData::minimum_shared_size;
        TRY(encoder.encode(share));
        if (share)
            TRY(encoder.encode(*buffer));
        else
            TRY(encoder.encode(blob->data.bytes()));
    }
    TRY(encoder.encode(entry.origin));
    TRY(encoder.encode(entry.environment_policy_container));
    return {};
}

template<>
ErrorOr<Web::FileAPI::SerializedBlobURLEntry> decode(Decoder& decoder)
{
    Web::FileAPI::SerializedBlobURLEntry::Object object = Web::FileAPI::SerializedBlobURLEntry::MediaSource {};
    if (TRY(decoder.decode<bool>())) {
        auto token = TRY(decoder.decode<URL::BlobURLEntry::Token>());
        auto type = TRY(decoder.decode<String>());
        auto data = TRY(decoder.decode<bool>())
            ? Web::FileAPI::BlobURLData { TRY(decoder.decode<Core::AnonymousBuffer>()) }
            : Web::FileAPI::BlobURLData { Core::ImmutableBytes::adopt(TRY(decoder.decode<ByteBuffer>())) };
        object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = token, .type = move(type), .data = move(data) };
    }
    auto origin = TRY(decoder.decode<URL::Origin>());
    auto environment_policy_container = TRY(decoder.decode<Web::HTML::SerializedPolicyContainer>());
    return Web::FileAPI::SerializedBlobURLEntry { .object = move(object), .origin = move(origin), .environment_policy_container = move(environment_policy_container) };
}

}
