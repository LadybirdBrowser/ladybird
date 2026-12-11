/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibHTTP/Forward.h>

namespace HTTP {

// https://httpwg.org/specs/rfc9110.html#challenge.and.response
struct AuthenticationChallenge {
    ByteString scheme;
    Optional<ByteString> realm;
    bool takes_credentials { false };
    bool has_a_supported_scheme { false };
};

[[nodiscard]] Vector<AuthenticationChallenge> parse_authentication_challenges(HeaderList const&, StringView header_name);

[[nodiscard]] bool has_a_challenge_for_credentials(HeaderList const&);

// The first challenge of the `WWW-Authenticate` headers that credentials are sent for.
[[nodiscard]] Optional<AuthenticationChallenge> find_a_challenge_for_credentials(HeaderList const&);

[[nodiscard]] ByteString basic_authorization(ReadonlyBytes username, ReadonlyBytes password);

}
