/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <LibURL/URL.h>

namespace Web::Fetch::Infrastructure {

class FetchParams;

}

namespace Web::Fetch::Engine {

// https://fetch.spec.whatwg.org/#authentication-entry
class AuthenticationEntries : public RefCounted<AuthenticationEntries> {
public:
    virtual ~AuthenticationEntries() = default;

    virtual void look_up(Infrastructure::FetchParams const&, URL::URL const&, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer) = 0;

    // Returns steps that close the prompt, after which the given steps do not run.
    virtual Function<void()> prompt(Infrastructure::FetchParams const&, URL::URL const&, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_complete) = 0;

    virtual void store_url_credentials(Infrastructure::FetchParams const&, URL::URL const&, ByteString const& realm) = 0;
};

}
