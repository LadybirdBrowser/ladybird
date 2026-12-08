/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/ClientConnection.h>

namespace MediaClient {

void Client::set_transport_factory(TransportFactory factory)
{
    ClientConnection::set_transport_factory(move(factory));
}

ErrorOr<NonnullRefPtr<Client>, ByteString> Client::acquire()
{
    auto const* client = RustFFI::media_client_acquire(nullptr, [](void*, ReadonlyBytes) { });
    if (!client)
        return ByteString::formatted("{}", ClientConnection::last_creation_error());
    return adopt_ref(*new Client(client));
}

Client::Client(RustFFI::Client const* client)
    : m_client(client)
{
}

Client::~Client()
{
    RustFFI::media_client_release(m_client);
}

u64 Client::generation() const
{
    return RustFFI::media_client_generation(m_client);
}

void Client::shutdown()
{
    RustFFI::media_client_shutdown(m_client);
}

RustFFI::MediaSupport Client::query_file_media_support(StringView type, StringView subtype, Optional<StringView> codecs_parameter)
{
    return RustFFI::media_client_query_file_media_support(m_client, type.bytes(), subtype.bytes(), codecs_parameter.has_value(), codecs_parameter.value_or({}).bytes());
}

}
