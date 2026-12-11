/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Base64.h>
#include <AK/ByteBuffer.h>
#include <LibHTTP/Authentication.h>
#include <LibHTTP/HeaderList.h>
#include <LibHTTP/RustFFI.h>

namespace HTTP {

static void append_challenge_from_ffi(void* ctx, ReadonlyBytes scheme, bool takes_credentials, bool has_a_supported_scheme, bool has_realm, ReadonlyBytes realm)
{
    auto& challenges = *static_cast<Vector<AuthenticationChallenge>*>(ctx);
    challenges.append({ ByteString { scheme }, has_realm ? Optional<ByteString> { ByteString { realm } } : OptionalNone {}, takes_credentials, has_a_supported_scheme });
}

Vector<AuthenticationChallenge> parse_authentication_challenges(HeaderList const& headers, StringView header_name)
{
    Vector<AuthenticationChallenge> challenges;
    for (auto const& header : headers) {
        if (header.name.equals_ignoring_ascii_case(header_name))
            FFI::http_parse_authentication_challenges(header.value.bytes(), &challenges, append_challenge_from_ffi);
    }
    return challenges;
}

bool has_a_challenge_for_credentials(HeaderList const& headers)
{
    return any_of(parse_authentication_challenges(headers, "WWW-Authenticate"sv), [](auto const& challenge) { return challenge.takes_credentials; });
}

Optional<AuthenticationChallenge> find_a_challenge_for_credentials(HeaderList const& headers)
{
    for (auto& challenge : parse_authentication_challenges(headers, "WWW-Authenticate"sv)) {
        if (challenge.has_a_supported_scheme)
            return move(challenge);
    }
    return {};
}

ByteString basic_authorization(ReadonlyBytes username, ReadonlyBytes password)
{
    ByteBuffer credentials;
    credentials.append(username);
    credentials.append(':');
    credentials.append(password);
    return ByteString::formatted("Basic {}", MUST(encode_base64(credentials)));
}

}
