/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/Variant.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/ImmutableBytes.h>
#include <LibIPC/Forward.h>
#include <LibURL/BlobURLEntry.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/SerializedPolicyContainer.h>

namespace Web::FileAPI {

struct BlobURLData : public Variant<Core::ImmutableBytes, Core::AnonymousBuffer> {
    using Variant::Variant;

    // At LibMain's 65,536-descriptor limit, distinct buffers total at least 4 GiB, the Buffer run region's maximum.
    static constexpr size_t minimum_shared_size = 64 * KiB;

    ReadonlyBytes bytes() const LIFETIME_BOUND
    {
        return visit([](auto const& data) { return data.bytes(); });
    }
};

// https://w3c.github.io/FileAPI/#blob-url-entry
struct SerializedBlobURLEntry {
    struct Blob {
        URL::BlobURLEntry::Token token { 0 };
        String type;
        BlobURLData data;
    };

    struct MediaSource { };

    using Object = Variant<Blob, MediaSource>;

    Object object;
    URL::Origin origin;

    // The policy container of the entry's environment.
    HTML::SerializedPolicyContainer environment_policy_container;
};

class WEBCOMMON_API BlobURLObject final : public URL::BlobURLEntry::OpaqueObject {
public:
    static NonnullRefPtr<BlobURLObject> create(String type, BlobURLData data)
    {
        return adopt_ref(*new BlobURLObject(move(type), move(data)));
    }

    String const& type() const { return m_type; }
    BlobURLData const& data() const { return m_data; }

private:
    BlobURLObject(String type, BlobURLData data)
        : m_type(move(type))
        , m_data(move(data))
    {
    }

    String m_type;
    BlobURLData m_data;
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::FileAPI::SerializedBlobURLEntry const&);

template<>
WEBCOMMON_API ErrorOr<Web::FileAPI::SerializedBlobURLEntry> decode(Decoder&);

}
