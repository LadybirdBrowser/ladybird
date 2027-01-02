/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibRequests/NetworkError.h>

namespace IPC {

template<>
ErrorOr<Requests::NetworkError> decode(Decoder& decoder)
{
    auto value = TRY(decoder.decode<UnderlyingType<Requests::NetworkError>>());
    if (value < 0 || value > to_underlying(Requests::NetworkError::Unknown))
        return Error::from_string_literal("Invalid network error");
    return static_cast<Requests::NetworkError>(value);
}

}
