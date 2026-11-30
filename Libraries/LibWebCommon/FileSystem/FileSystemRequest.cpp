/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/FileSystem/FileSystemRequest.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::FileSystem::Request const& request)
{
    TRY(encoder.encode(request.operation));
    TRY(encoder.encode(request.path));
    TRY(encoder.encode(request.name));
    TRY(encoder.encode(request.after));
    TRY(encoder.encode(request.kind));
    TRY(encoder.encode(request.flag));
    TRY(encoder.encode(request.handle));
    TRY(encoder.encode(request.capacity));
    TRY(encoder.encode(request.destination_path));
    TRY(encoder.encode(request.lock_mode));
    return {};
}

template<>
ErrorOr<Web::FileSystem::Request> decode(Decoder& decoder)
{
    Web::FileSystem::Request request;
    request.operation = TRY(decoder.decode<Web::FileSystem::Operation>());
    request.path = TRY(decoder.decode<Vector<String>>());
    request.name = TRY(decoder.decode<String>());
    request.after = TRY(decoder.decode<Optional<String>>());
    request.kind = TRY(decoder.decode<Web::FileSystem::EntryKind>());
    request.flag = TRY(decoder.decode<bool>());
    request.handle = TRY(decoder.decode<u64>());
    request.capacity = TRY(decoder.decode<u64>());
    request.destination_path = TRY(decoder.decode<Vector<String>>());
    request.lock_mode = TRY(decoder.decode<Web::FileSystem::LockMode>());
    if (to_underlying(request.operation) > to_underlying(Web::FileSystem::Operation::ReleaseEnvironment) || to_underlying(request.kind) > to_underlying(Web::FileSystem::EntryKind::Directory) || to_underlying(request.lock_mode) > to_underlying(Web::FileSystem::LockMode::Siloed))
        return Error::from_string_literal("Invalid file system request");
    return request;
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::FileSystem::Response const& response)
{
    TRY(encoder.encode(response.error));
    TRY(encoder.encode(response.file));
    TRY(encoder.encode(response.handle));
    TRY(encoder.encode(response.lock));
    TRY(encoder.encode(response.capacity));
    TRY(encoder.encode(response.child_name));
    TRY(encoder.encode(response.child_kind));
    return {};
}

template<>
ErrorOr<Web::FileSystem::Response> decode(Decoder& decoder)
{
    Web::FileSystem::Response response;
    response.error = TRY(decoder.decode<Web::FileSystem::Error>());
    response.file = TRY(decoder.decode<Optional<IPC::File>>());
    response.handle = TRY(decoder.decode<u64>());
    response.lock = TRY(decoder.decode<Optional<IPC::File>>());
    response.capacity = TRY(decoder.decode<u64>());
    response.child_name = TRY(decoder.decode<Optional<String>>());
    response.child_kind = TRY(decoder.decode<Web::FileSystem::EntryKind>());
    if (to_underlying(response.error) > to_underlying(Web::FileSystem::Error::Failed) || to_underlying(response.child_kind) > to_underlying(Web::FileSystem::EntryKind::Directory))
        return Error::from_string_literal("Invalid file system response");
    return response;
}

}
